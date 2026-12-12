use std::io;

use bytes::BytesMut;
use futures_util::{StreamExt, stream};
use reqwest::Response;

use super::{RadioInput, content_type, http_error, invalid, mime_essence};

const MAX_AUDIO_PREFIX: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Format {
    Mpeg,
    Aac,
    Mp4,
    Flac,
    Ogg,
    Wav,
}

impl Format {
    pub(super) fn from_mime(value: &str) -> Option<Self> {
        Some(match mime_essence(value).to_ascii_lowercase().as_str() {
            "audio/mpeg" | "audio/mp3" | "audio/x-mp3" | "audio/mpeg3" | "audio/x-mpeg"
            | "audio/x-mpeg3" => Self::Mpeg,
            "audio/aac" | "audio/aacp" | "audio/aac+" | "audio/x-aac" | "audio/x-aacp"
            | "audio/adts" | "audio/x-adts" => Self::Aac,
            "audio/mp4" | "audio/m4a" | "audio/x-m4a" => Self::Mp4,
            "audio/flac" | "audio/x-flac" => Self::Flac,
            "audio/ogg" | "audio/x-ogg" | "application/ogg" => Self::Ogg,
            "audio/wav" | "audio/wave" | "audio/x-wav" | "audio/vnd.wave" => Self::Wav,
            _ => return None,
        })
    }

    pub(super) fn ffmpeg_demuxer(self) -> &'static str {
        match self {
            Self::Mpeg => "mp3",
            Self::Aac => "aac",
            Self::Mp4 => "mov",
            Self::Flac => "flac",
            Self::Ogg => "ogg",
            Self::Wav => "wav",
        }
    }

    // This is a startup guard, not a decoder. Check the declared container before
    // releasing any bytes, even if an upstream incorrectly labels an error page.
    fn matches_prefix(self, bytes: &[u8]) -> Option<bool> {
        let bytes =
            if matches!(self, Self::Mpeg | Self::Aac | Self::Flac) && bytes.starts_with(b"ID3") {
                let tag = bytes.get(..10)?;
                let Some(len) = id3_len(tag) else {
                    return Some(false);
                };
                bytes.get(len..)?
            } else {
                bytes
            };
        Some(match self {
            Self::Mpeg => {
                let &[a, b, c, ..] = bytes.get(..4)? else {
                    unreachable!()
                };
                a == 0xff
                    && b & 0xe0 == 0xe0
                    && b & 0x18 != 0x08
                    && b & 0x06 != 0
                    && !matches!(c >> 4, 0 | 15)
                    && c & 0x0c != 0x0c
            }
            Self::Aac => adts_frame_len(bytes.get(..7)?).is_some(),
            Self::Mp4 => {
                let size = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?);
                bytes.get(4..16)?[..4] == *b"ftyp" && size >= 16 && size.is_multiple_of(4)
            }
            Self::Flac => {
                bytes.get(..8)?[..4] == *b"fLaC"
                    && bytes[4] & 0x7f == 0
                    && bytes[5..8] == [0, 0, 34]
            }
            Self::Ogg => {
                if bytes.get(..27)?[..6] != *b"OggS\0\x02" || bytes[26] == 0 {
                    return Some(false);
                }
                let start = 27 + usize::from(bytes[26]);
                let id = bytes.get(start..start + 8)?;
                bytes[27] >= 8
                    && (id.starts_with(b"\x01vorbis")
                        || id == b"OpusHead"
                        || id == b"Speex   "
                        || id.starts_with(b"\x7fFLAC"))
            }
            Self::Wav => {
                let header = bytes.get(..12)?;
                matches!(&header[..4], b"RIFF" | b"RF64") && &header[8..] == b"WAVE"
            }
        })
    }
}

// An Icecast listener can join inside an ADTS frame. Only discard bytes when
// three matching headers occur at the boundaries declared by the frame sizes.
// A partial first frame cannot be longer than the 13-bit ADTS length field.
fn find_adts_boundary(bytes: &[u8], cursor: &mut usize) -> io::Result<Option<usize>> {
    while *cursor < 8191 {
        let start = *cursor;
        let mut pos = start;
        for index in 0..3 {
            let Some(header) = bytes.get(pos..pos + 7) else {
                return Ok(None);
            };
            let Some(len) = adts_frame_len(header) else {
                break;
            };
            // MPEG version, profile, sampling frequency and channel configuration.
            if header[1] & 8 != bytes[start + 1] & 8
                || header[2] & 0xfd != bytes[start + 2] & 0xfd
                || header[3] & 0xc0 != bytes[start + 3] & 0xc0
            {
                break;
            }
            if index == 2 {
                return Ok(Some(start));
            }
            pos += len;
        }
        *cursor += 1;
    }
    Err(invalid("no ADTS frame boundary in upstream radio audio"))
}

pub(super) async fn open(mut response: Response, expected: Format) -> io::Result<RadioInput> {
    // Generic and missing headers are deliberately not enough for passthrough.
    if content_type(&response)?.and_then(Format::from_mime) != Some(expected) {
        return Err(invalid(
            "upstream radio content type does not match the expected audio type",
        ));
    }
    let mut prefix = BytesMut::new();
    let mut sync_cursor = 1;
    let (start, tail) = loop {
        let chunk = response
            .chunk()
            .await
            .map_err(|err| http_error(&err, "radio stream read failed"))?
            .ok_or_else(|| invalid("radio stream ended before its audio header"))?;
        let take = chunk.len().min(MAX_AUDIO_PREFIX - prefix.len());
        prefix.extend_from_slice(&chunk[..take]);
        match expected.matches_prefix(&prefix) {
            Some(true) => break (0, chunk.slice(take..)),
            Some(false) if expected == Format::Aac && !prefix.starts_with(b"ID3") => {
                if let Some(offset) = find_adts_boundary(&prefix, &mut sync_cursor)? {
                    break (offset, chunk.slice(take..));
                }
            }
            Some(false) => return Err(invalid("radio body does not match its audio content type")),
            None if prefix.len() == MAX_AUDIO_PREFIX => {
                return Err(invalid("radio audio header exceeds its size limit"));
            }
            None => {}
        }
    };
    let buffered = [prefix.freeze().slice(start..), tail]
        .into_iter()
        .filter(|chunk| !chunk.is_empty())
        .map(Ok);
    let rest = response
        .bytes_stream()
        .map(|chunk| chunk.map_err(|err| http_error(&err, "radio stream read failed")));
    Ok(Box::pin(stream::iter(buffered).chain(rest)))
}

pub(super) fn id3_len(bytes: &[u8]) -> Option<usize> {
    if !bytes.starts_with(b"ID3") {
        return Some(0);
    }
    let &[version, revision, flags, a, b, c, d] = bytes.get(3..10)? else {
        return None;
    };
    // Leading ID3v2.3/v2.4 without a footer.
    if !matches!(version, 3 | 4) || revision == 0xff || flags & 0x1f != 0 || (a | b | c | d) >= 128
    {
        return None;
    }
    let size = [a, b, c, d]
        .into_iter()
        .fold(0, |size, byte| (size << 7) | usize::from(byte));
    Some(10 + size)
}

pub(super) fn adts_frame_len(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 7 || bytes[0] != 0xff || bytes[1] & 0xf6 != 0xf0 || (bytes[2] >> 2) & 0xf > 12
    {
        return None;
    }
    let length = (usize::from(bytes[3] & 3) << 11)
        | (usize::from(bytes[4]) << 3)
        | usize::from(bytes[5] >> 5);
    let header = if bytes[1] & 1 == 1 { 7 } else { 9 };
    (length > header).then_some(length)
}

#[cfg(test)]
mod tests {
    use super::Format;

    #[test]
    fn passthrough_formats_require_matching_audio_headers() {
        let mut ogg = [0; 36];
        ogg[..6].copy_from_slice(b"OggS\0\x02");
        ogg[26..].copy_from_slice(b"\x01\x08OpusHead");
        let cases: &[(&str, Format, &[u8], usize)] = &[
            ("audio/mp3", Format::Mpeg, &[0xff, 0xfb, 0x90, 0x64], 0),
            ("audio/x-m4a", Format::Mp4, b"\0\0\0\x10ftypM4A \0\0\0\0", 4),
            ("audio/x-flac", Format::Flac, b"fLaC\0\0\0\x22", 4),
            ("application/ogg", Format::Ogg, &ogg, 28),
            ("audio/vnd.wave", Format::Wav, b"RIFF\0\0\0\0WAVE", 8),
        ];
        for &(mime, format, header, corrupt) in cases {
            assert_eq!(Format::from_mime(mime), Some(format));
            assert_eq!(format.matches_prefix(header), Some(true), "{mime}");
            let mut invalid = header.to_vec();
            invalid[corrupt] ^= 0xff;
            assert_eq!(format.matches_prefix(&invalid), Some(false), "{mime}");
        }
    }
}
