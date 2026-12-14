use std::future::Future;
use std::io;
use std::pin::Pin;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{StreamExt, stream};
use tokio::time::{Instant, sleep, sleep_until, timeout};
use url::Url;

use super::{HLS_SEGMENT_TIMEOUT, RadioInput, bounded_body, checked_url, get, invalid, timed_out};

pub(super) const MAX_PLAYLIST_BYTES: usize = 128 * 1024;
const MAX_SEGMENT_BYTES: usize = 4 * 1024 * 1024;
const MAX_SEGMENTS: usize = 128;
const MAX_TARGET_SECONDS: u64 = 30;
// Keep one segment of headroom without starting at the back of the window.
const LIVE_EDGE_SEGMENTS: usize = 2;
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
// Short backoff between transient fetch retries, always bounded by the segment
// deadline so a failing upstream cannot stall the relay indefinitely.
const RETRY_BACKOFF: Duration = Duration::from_millis(250);
const RETRY_BACKOFF_CAP: Duration = Duration::from_secs(5);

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

// Inspect the same live playlist subset as open(), without fetching segments
// or starting FFmpeg. The relay verifies the actual payload at startup.
pub(super) async fn inspect(
    bytes: &[u8],
    base: &Url,
    fetch: &impl AsyncFn(Url) -> io::Result<reqwest::Response>,
) -> io::Result<()> {
    let media = match parse_playlist(bytes, base)? {
        Playlist::Media(media) => media,
        Playlist::Variant(url) => {
            let (bytes, base) = bounded_body(fetch(url).await?, MAX_PLAYLIST_BYTES).await?;
            let Playlist::Media(media) = parse_playlist(&bytes, &base)? else {
                return Err(invalid("nested HLS master playlists are not supported"));
            };
            media
        }
    };
    if media.ended {
        return Err(invalid("HLS input must be live"));
    }
    Ok(())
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

/// How the live loop should respond to a failed fetch.
#[derive(Debug, PartialEq, Eq)]
enum FetchClass {
    /// Timeout, 5xx, 429, or a transport error: retry with backoff.
    Transient,
    /// 404/410: the resource expired; reload the playlist and rebase.
    Gone,
    /// Anything else (bad request, forbidden, validation failure): fatal.
    Permanent,
}

// A single fetch attempt, boxed so the retry loop stays `Send` and the fetcher
// can be swapped out in tests without touching the network guards.
type BoxFetch = Pin<Box<dyn Future<Output = io::Result<(Bytes, Url)>> + Send>>;
type Fetcher = dyn Fn(Url, usize) -> BoxFetch + Send + Sync;

fn fetch_boxed(url: Url, limit: usize) -> BoxFetch {
    Box::pin(fetch_body(url, limit))
}

fn classify_fetch_error(err: &io::Error) -> FetchClass {
    match err.kind() {
        io::ErrorKind::TimedOut => FetchClass::Transient,
        io::ErrorKind::Other => match upstream_status(err) {
            Some(status) => match status {
                404 | 410 => FetchClass::Gone,
                408 | 429 | 500..=599 => FetchClass::Transient,
                _ => FetchClass::Permanent,
            },
            // Connection resets, DNS/read failures, and other transport errors.
            None => FetchClass::Transient,
        },
        _ => FetchClass::Permanent,
    }
}

// radio_input::get reports a non-2xx upstream as "radio upstream HTTP <code> …";
// recover the status so 404/410 can rebase while 5xx/429 retry. Shared with the
// direct-audio recovery policy so both paths classify statuses identically.
pub(super) fn upstream_status(err: &io::Error) -> Option<u16> {
    let message = err.to_string();
    let rest = message.strip_prefix("radio upstream HTTP ")?;
    rest.split_whitespace().next()?.parse().ok()
}

/// Fetch with short-backoff retries for transient errors, inside `deadline`.
/// Returns `Ok(None)` when the resource is gone (404/410) so the caller can
/// reload the playlist and rebase; `Err` on permanent errors or deadline expiry.
async fn fetch_with_retry(
    deadline: Instant,
    backoff: Duration,
    mut fetch: impl FnMut() -> BoxFetch + Send,
) -> io::Result<Option<(Bytes, Url)>> {
    let mut delay = backoff;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(timed_out("HLS fetch did not complete in time"));
        }
        match timeout(remaining, fetch()).await {
            Ok(Ok(ok)) => return Ok(Some(ok)),
            Ok(Err(err)) => match classify_fetch_error(&err) {
                FetchClass::Gone => return Ok(None),
                FetchClass::Permanent => return Err(err),
                FetchClass::Transient => {}
            },
            // The attempt used up the rest of the segment deadline.
            Err(_) => return Err(timed_out("HLS fetch did not complete in time")),
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(timed_out("HLS fetch did not complete in time"));
        }
        sleep(delay.min(remaining)).await;
        delay = (delay * 2).min(RETRY_BACKOFF_CAP);
    }
}

/// Reload and parse the media playlist, retrying transient fetch errors.
async fn reload_media(
    url: &Url,
    deadline: Instant,
    backoff: Duration,
    fetch: &Fetcher,
) -> io::Result<(Media, Instant)> {
    let (bytes, base) =
        fetch_with_retry(deadline, backoff, || fetch(url.clone(), MAX_PLAYLIST_BYTES))
            .await?
            .ok_or_else(|| invalid("HLS playlist is gone"))?;
    let loaded_at = Instant::now();
    match parse_playlist(&bytes, &base)? {
        Playlist::Media(media) => Ok((media, loaded_at)),
        Playlist::Variant(_) => Err(invalid("nested HLS master playlists are not supported")),
    }
}

struct Live {
    url: Url,
    playlist: Media,
    next_sequence: u64,
    reload_at: Instant,
}

impl Live {
    fn new(url: Url, playlist: Media, loaded_at: Instant) -> Self {
        Self {
            url,
            next_sequence: playlist.live_edge(),
            reload_at: loaded_at + playlist.target,
            playlist,
        }
    }

    async fn next_segment(&mut self) -> io::Result<Option<Bytes>> {
        self.next_segment_with(HLS_SEGMENT_TIMEOUT, RETRY_BACKOFF, &fetch_boxed)
            .await
    }

    async fn next_segment_with(
        &mut self,
        window: Duration,
        backoff: Duration,
        fetch: &Fetcher,
    ) -> io::Result<Option<Bytes>> {
        let deadline = Instant::now() + window;
        loop {
            if let Some(url) = self.playlist.segment(self.next_sequence) {
                let url = url.clone();
                let fetched =
                    fetch_with_retry(deadline, backoff, || fetch(url.clone(), MAX_SEGMENT_BYTES))
                        .await?;
                if let Some((body, _)) = fetched {
                    return self.accept_segment(body).map(Some);
                }
                // The segment expired (404/410). Reload the playlist and rebase
                // to the live edge; never replay the missing segment. When the
                // playlist has not slid yet the cursor stays on the same gone
                // sequence, so throttle before refetching instead of bursting
                // the same URL against a CDN with eviction lag.
                let advanced_before = self.next_sequence;
                let (playlist, loaded_at) =
                    reload_media(&self.url, deadline, backoff, fetch).await?;
                self.replace(playlist, loaded_at)?;
                self.next_sequence = self.next_sequence.max(self.playlist.live_edge());
                if self.next_sequence == advanced_before {
                    let delay = RETRY_BACKOFF_CAP;
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(timed_out("HLS fetch did not complete in time"));
                    }
                    sleep(delay.min(remaining)).await;
                }
                continue;
            }
            if self.playlist.ended {
                return Ok(None);
            }
            tokio::time::timeout_at(deadline, sleep_until(self.reload_at))
                .await
                .map_err(|_| timed_out("HLS playlist stopped advancing"))?;
            let (playlist, loaded_at) = reload_media(&self.url, deadline, backoff, fetch).await?;
            self.replace(playlist, loaded_at)?;
        }
    }

    fn accept_segment(&mut self, body: Bytes) -> io::Result<Bytes> {
        // FFmpeg probes and demuxes the continuous pipe, including timed ID3.
        if body.is_empty() {
            return Err(invalid("empty HLS media segment"));
        }
        self.next_sequence += 1;
        Ok(body)
    }

    fn replace(&mut self, playlist: Media, loaded_at: Instant) -> io::Result<()> {
        // The media window only slides forward; a shrinking window is fatal.
        if playlist.first < self.playlist.first || playlist.end() < self.playlist.end() {
            return Err(invalid("HLS media sequence went backwards"));
        }
        // A changed target duration or discontinuity baseline means the source
        // re-synced. FFmpeg's pipe stays continuous ADTS across the rejoin, so
        // rebase to the live edge and adopt the new cadence instead of failing.
        let resynced = playlist.target != self.playlist.target
            || playlist.discontinuity_sequence != self.playlist.discontinuity_sequence;
        if resynced {
            self.next_sequence = self.next_sequence.max(playlist.live_edge());
        } else if self.next_sequence < playlist.first {
            self.next_sequence = playlist.live_edge();
        }
        // A CDN may still be serving the previous window. Poll after half a
        // target when no new segment appeared (RFC 8216 §6.3.4), not a full
        // segment later when the player's headroom could already be gone.
        let stale = !resynced && playlist.end() == self.playlist.end();
        self.reload_at = loaded_at
            + if stale {
                playlist.target / 2
            } else {
                playlist.target
            };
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
    let mut best_bandwidth = 0;
    let mut all_aac = true;
    let mut count = 0;
    let mut start_seen = false;
    while let Some(line) = lines.next() {
        if common_tag(line, &mut start_seen)? {
            continue;
        }
        let attributes = line
            .strip_prefix("#EXT-X-STREAM-INF:")
            .ok_or_else(|| invalid("unsupported HLS master tag"))?;
        let (bandwidth, aac) = variant_attributes(attributes)?;
        all_aac &= aac;
        count += 1;
        if count > 16 || (count > 1 && !all_aac) {
            return Err(invalid("unsupported HLS rendition set"));
        }
        let uri = lines
            .next()
            .filter(|line| !line.starts_with('#') && !line.contains("{$"))
            .ok_or_else(|| invalid("missing HLS variant URI"))?;
        // Validate the entire master, but request only one audio rendition.
        // Bandwidth ranks variants; it never authorizes transcoding.
        let url = checked_url(Some(base), uri)?;
        if bandwidth > best_bandwidth {
            variant = Some(url);
            best_bandwidth = bandwidth;
        }
    }
    variant.ok_or_else(|| invalid("missing HLS variant"))
}

fn variant_attributes(attributes: &str) -> io::Result<(u64, bool)> {
    // Only numeric bandwidth hints and one explicitly audio codec are accepted.
    // A codec list (including video), rendition groups, or variable substitution
    // are not part of this input subset.
    let mut bandwidth = None;
    let mut average = false;
    let mut codec = false;
    let unsupported = || invalid("unsupported HLS rendition attributes");
    for field in attributes.split(',') {
        let (name, value) = field.split_once('=').ok_or_else(unsupported)?;
        let positive_bitrate = || decimal_integer(value).filter(|&n| n > 0);
        match name {
            "BANDWIDTH" if bandwidth.is_none() => {
                bandwidth = Some(positive_bitrate().ok_or_else(unsupported)?)
            }
            "AVERAGE-BANDWIDTH" if !average && positive_bitrate().is_some() => average = true,
            "CODECS"
                if !codec
                    && matches!(value, "\"mp4a.40.2\"" | "\"mp4a.40.5\"" | "\"mp4a.40.29\"") =>
            {
                codec = true
            }
            _ => return Err(unsupported()),
        }
    }
    Ok((
        bandwidth.ok_or_else(|| invalid("HLS rendition is missing bandwidth"))?,
        codec,
    ))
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
