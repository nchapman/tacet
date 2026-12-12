use std::io;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{StreamExt, stream};
use tokio::time::{Instant, sleep_until, timeout};
use url::Url;

use super::{HLS_SEGMENT_TIMEOUT, RadioInput, bounded_body, checked_url, get, invalid, timed_out};

const MAX_PLAYLIST_BYTES: usize = 128 * 1024;
const MAX_SEGMENT_BYTES: usize = 4 * 1024 * 1024;
const MAX_SEGMENTS: usize = 128;
const MAX_TARGET_SECONDS: u64 = 30;
// Keep one segment of headroom without starting at the back of the window.
const LIVE_EDGE_SEGMENTS: usize = 2;
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) async fn open(url: Url) -> io::Result<RadioInput> {
    let (playlist_url, playlist, loaded_at) = load_initial(url).await?;
    if playlist.ended {
        return Err(invalid("HLS input must be live"));
    }
    let mut live = Live::new(playlist_url, playlist, loaded_at);
    let first = live
        .next_segment()
        .await?
        .ok_or_else(|| invalid("HLS playlist has no live segments"))?;
    let rest = stream::try_unfold(live, |mut live| async move {
        Ok(live.next_segment().await?.map(|bytes| (bytes, live)))
    });
    Ok(Box::pin(stream::once(async { Ok(first) }).chain(rest)))
}

async fn load_initial(url: Url) -> io::Result<(Url, Media, Instant)> {
    let (playlist, loaded_at) = load_playlist(url.clone()).await?;
    match playlist {
        Playlist::Media(media) => Ok((url, media, loaded_at)),
        Playlist::Variant(url) => {
            let (media, loaded_at) = load_media(url.clone()).await?;
            Ok((url, media, loaded_at))
        }
    }
}

async fn load_media(url: Url) -> io::Result<(Media, Instant)> {
    let (playlist, loaded_at) = load_playlist(url).await?;
    match playlist {
        Playlist::Media(media) => Ok((media, loaded_at)),
        Playlist::Variant(_) => Err(invalid("nested HLS master playlists are not supported")),
    }
}

async fn load_playlist(url: Url) -> io::Result<(Playlist, Instant)> {
    let loaded_at = Instant::now();
    let (bytes, base) = fetch_body(url, MAX_PLAYLIST_BYTES).await?;
    Ok((parse_playlist(&bytes, &base)?, loaded_at))
}

async fn fetch_body(url: Url, limit: usize) -> io::Result<(Bytes, Url)> {
    timeout(FETCH_TIMEOUT, async {
        bounded_body(get(url).await?, limit).await
    })
    .await
    .map_err(|_| timed_out("HLS fetch timed out"))?
}

struct Live {
    url: Url,
    playlist: Media,
    next_sequence: u64,
    reload_at: Instant,
    format: Option<segment::Format>,
}

impl Live {
    fn new(url: Url, playlist: Media, loaded_at: Instant) -> Self {
        Self {
            url,
            next_sequence: playlist.live_edge(),
            reload_at: loaded_at + playlist.target,
            playlist,
            format: None,
        }
    }

    async fn next_segment(&mut self) -> io::Result<Option<Bytes>> {
        let deadline = Instant::now() + HLS_SEGMENT_TIMEOUT;
        loop {
            if let Some(url) = self.playlist.segment(self.next_sequence) {
                let (body, _) =
                    tokio::time::timeout_at(deadline, fetch_body(url.clone(), MAX_SEGMENT_BYTES))
                        .await
                        .map_err(|_| timed_out("HLS segment did not arrive in time"))??;
                let (format, body) = segment::validate(body)?;
                if self.format.is_some_and(|previous| previous != format) {
                    return Err(invalid("HLS segment format changed"));
                }
                self.format = Some(format);
                self.next_sequence += 1;
                return Ok(Some(body));
            }
            if self.playlist.ended {
                return Ok(None);
            }
            let (playlist, loaded_at) = tokio::time::timeout_at(deadline, async {
                sleep_until(self.reload_at).await;
                load_media(self.url.clone()).await
            })
            .await
            .map_err(|_| timed_out("HLS playlist stopped advancing"))??;
            self.replace(playlist, loaded_at)?;
        }
    }

    fn replace(&mut self, playlist: Media, loaded_at: Instant) -> io::Result<()> {
        if playlist.target != self.playlist.target {
            return Err(invalid("HLS target duration changed"));
        }
        if playlist.discontinuity_sequence != self.playlist.discontinuity_sequence {
            return Err(invalid("HLS discontinuity sequence changed"));
        }
        if playlist.first < self.playlist.first || playlist.end() < self.playlist.end() {
            return Err(invalid("HLS media sequence went backwards"));
        }
        if self.next_sequence < playlist.first {
            self.next_sequence = playlist.live_edge();
        }
        // Wait a full target duration even when the playlist hasn't changed.
        self.reload_at = loaded_at + playlist.target;
        self.playlist = playlist;
        Ok(())
    }
}

enum Playlist {
    Variant(Url),
    Media(Media),
}

struct Media {
    discontinuity_sequence: u64,
    first: u64,
    target: Duration,
    segments: Vec<Url>,
    ended: bool,
}

impl Media {
    fn end(&self) -> u64 {
        self.first + self.segments.len() as u64
    }

    fn live_edge(&self) -> u64 {
        self.end() - self.segments.len().min(LIVE_EDGE_SEGMENTS) as u64
    }

    fn segment(&self, sequence: u64) -> Option<&Url> {
        let index = usize::try_from(sequence.checked_sub(self.first)?).ok()?;
        self.segments.get(index)
    }
}

fn parse_playlist(bytes: &[u8], base: &Url) -> io::Result<Playlist> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid("HLS playlist is not UTF-8"))?;
    let mut lines = text.lines();
    if lines.next() != Some("#EXTM3U") {
        return Err(invalid("missing HLS playlist header"));
    }
    let lines = lines
        .filter(|line| !line.is_empty() && (!line.starts_with('#') || line.starts_with("#EXT")));
    if text.lines().any(|line| line.chars().any(char::is_control)) {
        return Err(invalid("invalid HLS playlist control character"));
    }
    if text
        .lines()
        .any(|line| line.starts_with("#EXT-X-STREAM-INF:"))
    {
        parse_master(lines, base).map(Playlist::Variant)
    } else {
        parse_media(lines, base).map(Playlist::Media)
    }
}

fn common_tag(line: &str, start_seen: &mut bool) -> io::Result<bool> {
    if let Some(attributes) = line.strip_prefix("#EXT-X-START:") {
        if *start_seen || !valid_start(attributes) {
            return Err(invalid("invalid HLS start tag"));
        }
        // It's a playback preference, not a change to our live-edge policy.
        *start_seen = true;
        return Ok(true);
    }
    Ok(line
        .strip_prefix("#EXT-X-VERSION:")
        .is_some_and(|value| value.parse::<u8>().is_ok_and(|n| (1..=7).contains(&n)))
        || line == "#EXT-X-INDEPENDENT-SEGMENTS")
}

fn valid_start(attributes: &str) -> bool {
    let mut offset = false;
    let mut precise = false;
    for field in attributes.split(',') {
        match field.split_once('=') {
            Some(("TIME-OFFSET", value)) if !offset => {
                let decimal = value.strip_prefix('-').unwrap_or(value);
                if !decimal.splitn(2, '.').all(|digits| {
                    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
                }) || !value.parse::<f64>().is_ok_and(f64::is_finite)
                {
                    return false;
                }
                offset = true;
            }
            Some(("PRECISE", "YES" | "NO")) if !precise => precise = true,
            _ => return false,
        }
    }
    offset
}

fn parse_master<'a>(mut lines: impl Iterator<Item = &'a str>, base: &Url) -> io::Result<Url> {
    let mut variant = None;
    let mut start_seen = false;
    while let Some(line) = lines.next() {
        if common_tag(line, &mut start_seen)? {
            continue;
        }
        let attributes = line
            .strip_prefix("#EXT-X-STREAM-INF:")
            .filter(|_| variant.is_none())
            .ok_or_else(|| invalid("only one HLS rendition is supported"))?;
        check_variant_attributes(attributes)?;
        let uri = lines
            .next()
            .filter(|line| !line.starts_with('#') && !line.contains("{$"))
            .ok_or_else(|| invalid("missing HLS variant URI"))?;
        variant = Some(checked_url(Some(base), uri)?);
    }
    variant.ok_or_else(|| invalid("missing HLS variant"))
}

fn check_variant_attributes(attributes: &str) -> io::Result<()> {
    // Only numeric bandwidth hints and one explicitly audio codec are accepted.
    // A codec list (including video), rendition groups, or variable substitution
    // are not part of this input subset.
    let mut bandwidth = false;
    let mut average = false;
    let mut codec = false;
    let unsupported = || invalid("unsupported HLS rendition attributes");
    for field in attributes.split(',') {
        let (name, value) = field.split_once('=').ok_or_else(unsupported)?;
        let positive_bitrate = || value.parse::<u64>().is_ok_and(|n| n > 0);
        match name {
            "BANDWIDTH" if !bandwidth && positive_bitrate() => bandwidth = true,
            "AVERAGE-BANDWIDTH" if !average && positive_bitrate() => average = true,
            "CODECS"
                if !codec
                    && matches!(value, "\"mp4a.40.2\"" | "\"mp4a.40.5\"" | "\"mp4a.40.29\"") =>
            {
                codec = true
            }
            _ => return Err(unsupported()),
        }
    }
    if !bandwidth {
        return Err(invalid("HLS rendition is missing bandwidth"));
    }
    Ok(())
}

// HLS decimal-integer is one to twenty ASCII digits in the u64 range.
fn decimal_integer(value: &str) -> Option<u64> {
    if value.len() > 20 || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn valid_program_time(value: &str) -> bool {
    if chrono::DateTime::parse_from_rfc3339(value).is_ok() {
        return true;
    }
    // Some ISO 8601 timestamps use +hhmm instead of RFC 3339's +hh:mm.
    let Some((stamp, zone)) = value.split_at_checked(value.len().saturating_sub(5)) else {
        return false;
    };
    matches!(zone.as_bytes(), [b'+' | b'-', digits @ ..] if digits.len() == 4 && digits.iter().all(u8::is_ascii_digit))
        && chrono::DateTime::parse_from_rfc3339(&format!("{stamp}{}:{}", &zone[..3], &zone[3..]))
            .is_ok()
}

fn parse_media<'a>(lines: impl Iterator<Item = &'a str>, base: &Url) -> io::Result<Media> {
    let mut discontinuity_sequence = None;
    let mut cache_hint_seen = false;
    let mut first = None;
    let mut target = None;
    let mut pending_segment = false;
    let mut pending_program_time = false;
    let mut start_seen = false;
    let mut ended = false;
    let mut segments = Vec::new();
    for line in lines {
        if ended {
            return Err(invalid("data after HLS end marker"));
        }
        if common_tag(line, &mut start_seen)? {
            continue;
        }
        if let Some(value) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            if target.is_some() || !segments.is_empty() || pending_segment {
                return Err(invalid("invalid HLS target duration"));
            }
            let seconds = value
                .parse::<u64>()
                .ok()
                .filter(|n| (1..=MAX_TARGET_SECONDS).contains(n))
                .ok_or_else(|| invalid("unsupported HLS target duration"))?;
            target = Some(Duration::from_secs(seconds));
        } else if let Some(value) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            if first.is_some() || !segments.is_empty() || pending_segment {
                return Err(invalid("invalid HLS media sequence"));
            }
            first = Some(
                value
                    .parse::<u64>()
                    .map_err(|_| invalid("invalid HLS media sequence"))?,
            );
        } else if let Some(value) = line.strip_prefix("#EXT-X-DISCONTINUITY-SEQUENCE:") {
            if discontinuity_sequence.is_some() || !segments.is_empty() || pending_segment {
                return Err(invalid("invalid HLS discontinuity sequence"));
            }
            discontinuity_sequence = Some(
                decimal_integer(value)
                    .ok_or_else(|| invalid("invalid HLS discontinuity sequence"))?,
            );
        } else if matches!(line, "#EXT-X-ALLOW-CACHE:YES" | "#EXT-X-ALLOW-CACHE:NO") {
            // A legacy cache permission; we never cache segments for replay.
            if cache_hint_seen || !segments.is_empty() || pending_segment {
                return Err(invalid("invalid HLS cache hint"));
            }
            cache_hint_seen = true;
        } else if let Some(value) = line.strip_prefix("#EXTINF:") {
            let limit = target.ok_or_else(|| invalid("missing HLS target duration"))?;
            let duration = value.split_once(',').map(|(value, _)| value);
            if pending_segment
                || !duration
                    .and_then(|value| value.parse::<f64>().ok())
                    .is_some_and(|n| n > 0.0 && n.round() <= limit.as_secs_f64())
            {
                return Err(invalid("invalid HLS segment duration"));
            }
            pending_segment = true;
        } else if let Some(value) = line.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
            if pending_program_time || !valid_program_time(value) {
                return Err(invalid("invalid HLS program date/time"));
            }
            // The timestamp annotates the next segment; sequence numbers drive playback.
            pending_program_time = true;
        } else if line == "#EXT-X-ENDLIST" && !pending_segment && !pending_program_time {
            ended = true;
        } else if line.starts_with('#') {
            return Err(invalid(
                "unsupported HLS media tag (only clear, whole segments are supported)",
            ));
        } else {
            if !pending_segment || line.contains("{$") {
                return Err(invalid("invalid HLS segment URI"));
            }
            if segments.len() == MAX_SEGMENTS {
                return Err(invalid("HLS playlist has too many segments"));
            }
            segments.push(checked_url(Some(base), line)?);
            pending_segment = false;
            pending_program_time = false;
        }
    }
    let first: u64 = first.unwrap_or(0);
    if pending_segment
        || pending_program_time
        || segments.is_empty()
        || first.checked_add(segments.len() as u64).is_none()
    {
        return Err(invalid("invalid HLS segment list"));
    }
    Ok(Media {
        discontinuity_sequence: discontinuity_sequence.unwrap_or(0),
        first,
        target: target.ok_or_else(|| invalid("missing HLS target duration"))?,
        segments,
        ended,
    })
}

#[cfg(test)]
mod tests;

mod segment {
    use std::io;

    use bytes::Bytes;

    use super::super::audio::{adts_frame_len, id3_len};
    use super::invalid;

    const TS_PACKET: usize = 188;
    const NULL_PID: u16 = 0x1fff;

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) enum Format {
        Adts,
        TransportStream,
    }

    pub(super) fn validate(bytes: Bytes) -> io::Result<(Format, Bytes)> {
        if bytes.first() == Some(&0x47) {
            check_transport_stream(&bytes).ok_or_else(|| {
                invalid("unsupported HLS MPEG-TS segment (requires one clear ADTS AAC stream)")
            })?;
            return Ok((Format::TransportStream, bytes));
        }
        // Packed HLS audio can start with an ID3 timestamp. Don't forward metadata
        // into the continuous byte stream; only complete ADTS frames are sent.
        let offset =
            id3_len(&bytes).ok_or_else(|| invalid("invalid HLS packed audio timestamp"))?;
        let frames = bytes
            .get(offset..)
            .filter(|frames| complete_adts(frames).is_some())
            .ok_or_else(|| invalid("HLS segment is not clear MPEG-TS or ADTS audio"))?;
        Ok((Format::Adts, bytes.slice(offset..offset + frames.len())))
    }

    fn complete_adts(mut bytes: &[u8]) -> Option<()> {
        if bytes.is_empty() {
            return None;
        }
        while !bytes.is_empty() {
            bytes = bytes.get(adts_frame_len(bytes)?..)?;
        }
        Some(())
    }

    fn check_transport_stream(bytes: &[u8]) -> Option<()> {
        let (packets, remainder) = bytes.as_chunks::<TS_PACKET>();
        if !remainder.is_empty() {
            return None;
        }
        // Some live segments start with a complete AAC PES before the first
        // PAT/PMT. Resolve the PIDs first, then validate from packet zero.
        let pat = packets.iter().find(|packet| packet_pid(packet) == 0)?;
        let (program, pmt_pid) = read_pat(psi(packet_payload(pat)?, payload_start(pat), 0)?)?;
        let pmt = packets
            .iter()
            .find(|packet| packet_pid(packet) == pmt_pid)?;
        let streams = read_pmt(
            psi(packet_payload(pmt)?, payload_start(pmt), 2)?,
            program,
            pmt_pid,
        )?;

        let mut frames = Vec::new();
        let mut remaining_pes = 0;
        for packet in packets {
            let pid = packet_pid(packet);
            let start = payload_start(packet);
            let payload = packet_payload(packet)?;
            if pid == 0 {
                if read_pat(psi(payload, start, 0)?)? != (program, pmt_pid) {
                    return None;
                }
            } else if pid == pmt_pid {
                if read_pmt(psi(payload, start, 2)?, program, pmt_pid)? != streams {
                    return None;
                }
            } else if pid == streams.audio {
                let payload = if start {
                    if remaining_pes != 0 {
                        return None;
                    }
                    let (size, data) = aac_pes(payload)?;
                    remaining_pes = size;
                    data
                } else {
                    payload
                };
                remaining_pes = remaining_pes.checked_sub(payload.len())?;
                frames.extend_from_slice(payload);
            } else if streams.id3 != Some(pid) && !matches!(pid, 0x11 | NULL_PID) {
                return None;
            }
        }
        if remaining_pes != 0 {
            return None;
        }
        complete_adts(&frames)
    }

    fn packet_pid(packet: &[u8; TS_PACKET]) -> u16 {
        u16::from_be_bytes([packet[1] & 0x1f, packet[2]])
    }

    fn payload_start(packet: &[u8; TS_PACKET]) -> bool {
        packet[1] & 0x40 != 0
    }

    fn packet_payload(packet: &[u8; TS_PACKET]) -> Option<&[u8]> {
        if packet[0] != 0x47 || packet[1] & 0x80 != 0 || packet[3] & 0xc0 != 0 {
            return None;
        }
        match (packet[3] >> 4) & 3 {
            1 => Some(&packet[4..]),
            2 if packet[4] == 183 => Some(&[]),
            3 if packet[4] < 183 => Some(&packet[5 + usize::from(packet[4])..]),
            _ => None,
        }
    }

    fn aac_pes(payload: &[u8]) -> Option<(usize, &[u8])> {
        // Check the actual AAC payload, not just the stream type advertised in
        // the PMT. Only bounded audio PES packets with complete headers are used.
        let [0, 0, 1, 0xc0..=0xdf, hi, lo, flags, _, header_len, ..] = payload else {
            return None;
        };
        if flags & 0xf0 != 0x80 {
            return None;
        }
        let header_len = usize::from(*header_len);
        let data_len = usize::from(u16::from_be_bytes([*hi, *lo])).checked_sub(3 + header_len)?;
        (data_len > 0).then_some((data_len, payload.get(9 + header_len..)?))
    }

    fn psi(payload: &[u8], start: bool, table_id: u8) -> Option<&[u8]> {
        // The small program tables must fit into one packet in this
        // subset. Reject partial sections and extra tables rather than guessing.
        if !start || payload.first() != Some(&0) {
            return None;
        }
        let section = &payload[1..];
        if section.len() < 8 || section[0] != table_id || section[1] & 0xf0 != 0xb0 {
            return None;
        }
        let len = 3 + usize::from(u16::from_be_bytes([section[1] & 0x0f, section[2]]));
        if !(12..=section.len()).contains(&len)
            || section[5] & 1 == 0
            || section[6..8] != [0, 0]
            || section[len..].iter().any(|&byte| byte != 0xff)
            || crc32_mpeg(&section[..len]) != 0
        {
            return None;
        }
        // Exclude CRC, but keep the section header at its standard offsets.
        Some(&section[..len - 4])
    }

    fn crc32_mpeg(bytes: &[u8]) -> u32 {
        let mut crc = u32::MAX;
        for &byte in bytes {
            crc ^= u32::from(byte) << 24;
            for _ in 0..8 {
                crc = if crc & 0x8000_0000 != 0 {
                    (crc << 1) ^ 0x04c1_1db7
                } else {
                    crc << 1
                };
            }
        }
        crc
    }

    fn read_pat(section: &[u8]) -> Option<(u16, u16)> {
        // Version and current_next share byte 5; bytes 6–7 are section numbers.
        let &[a, b, c, d] = section.get(8..)? else {
            return None;
        };
        let program_number = u16::from_be_bytes([a, b]);
        let pmt_pid = u16::from_be_bytes([c & 0x1f, d]);
        (program_number != 0 && (0x20..NULL_PID).contains(&pmt_pid))
            .then_some((program_number, pmt_pid))
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct Streams {
        audio: u16,
        id3: Option<u16>,
    }

    fn read_pmt(section: &[u8], program: u16, pmt_pid: u16) -> Option<Streams> {
        if section.len() < 12 || section[3..5] != program.to_be_bytes() {
            return None;
        }
        let clock_pid = u16::from_be_bytes([section[8] & 0x1f, section[9]]);
        let descriptors = u16::from_be_bytes([section[10] & 0x0f, section[11]]);
        if descriptors != 0 {
            return None;
        }
        let mut remaining = &section[12..];
        let mut audio = None;
        let mut id3 = None;
        while !remaining.is_empty() {
            let &[kind, a, b, c, d, ref rest @ ..] = remaining else {
                return None;
            };
            let pid = u16::from_be_bytes([a & 0x1f, b]);
            if !(0x20..NULL_PID).contains(&pid) || pid == pmt_pid {
                return None;
            }
            let info_len = usize::from(u16::from_be_bytes([c & 0x0f, d]));
            let (es_info, next) = rest.split_at_checked(info_len)?;
            match kind {
                0x0f if audio.is_none() && pid == clock_pid && audio_descriptors(es_info) => {
                    audio = Some(pid);
                }
                0x15 if id3.is_none() && pid != clock_pid && id3_descriptor(es_info) => {
                    id3 = Some(pid);
                }
                _ => return None,
            }
            remaining = next;
        }
        Some(Streams { audio: audio?, id3 })
    }

    fn id3_descriptor(bytes: &[u8]) -> bool {
        // Metadata in PES (type 0x15) isn't necessarily ID3. Require a single
        // metadata_descriptor naming ID3 for both application and format,
        // without optional decoder configuration or DSM-CC data.
        matches!(bytes, [0x26, 13, identifiers @ .., _, 0x0f] if identifiers == b"\xff\xffID3 \xffID3 ")
    }

    fn audio_descriptors(mut bytes: &[u8]) -> bool {
        while let [tag, len, rest @ ..] = bytes {
            let Some((data, next)) = rest.split_at_checked(usize::from(*len)) else {
                return false;
            };
            match (tag, data) {
                (0x0a, [_, _, _, _]) | (0x52, [_]) => {} // language or stream identifier
                // BBC Radio 1 signals its maximum bitrate on the AAC stream.
                // Check the reserved bits; the bitrate is informational only.
                (0x0e, [first, _, _]) if first & 0xc0 == 0xc0 => {}
                _ => return false,
            }
            bytes = next;
        }
        bytes.is_empty()
    }

    #[cfg(test)]
    #[path = "segment_tests.rs"]
    mod tests;
}
