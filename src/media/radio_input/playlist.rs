use std::collections::HashSet;
use std::io;

use reqwest::Response;
use url::Url;

use super::{
    RadioInput, RadioInspection, RadioRelayKind, audio, bounded_body, checked_url, content_type,
    hls, invalid, mime_essence, response_bitrate,
};

const MAX_WRAPPER_BYTES: usize = 64 * 1024;
const MAX_WRAPPER_DEPTH: usize = 3;
const MAX_TARGETS: usize = 16;

pub(super) async fn open(
    url: Url,
    expected: audio::Format,
    fetch: impl AsyncFn(Url) -> io::Result<Response>,
) -> io::Result<(RadioInput, Option<Url>)> {
    match resolve(url, Some(expected), fetch).await? {
        Resolved::Audio { input, reopen, .. } => Ok((input, reopen)),
        Resolved::Hls => Err(invalid("HLS is not supported in a plain radio playlist")),
    }
}

enum Resolved {
    Audio {
        input: RadioInput,
        reopen: Option<Url>,
        inspection: RadioInspection,
    },
    Hls,
}

pub(super) async fn inspect(
    url: Url,
    fetch: impl AsyncFn(Url) -> io::Result<Response>,
) -> io::Result<RadioInspection> {
    match resolve(url, None, fetch).await? {
        Resolved::Audio { inspection, .. } => Ok(inspection),
        Resolved::Hls => Ok(RadioInspection {
            kind: RadioRelayKind::Hls,
            mime: "audio/aac",
            bitrate_kbps: None,
        }),
    }
}

// Both inspection and playback must follow the same target order and limits.
async fn resolve(
    url: Url,
    expected: Option<audio::Format>,
    fetch: impl AsyncFn(Url) -> io::Result<Response>,
) -> io::Result<Resolved> {
    let mut pending = vec![(url, 0)];
    let mut visited = HashSet::new();
    let mut targets = 0;
    let mut last_error = invalid("radio playlist has no matching audio target");
    while let Some((url, depth)) = pending.pop() {
        if !visited.insert(url.clone()) {
            continue;
        }
        let result = async {
            let response = fetch(url).await?;
            let mime = content_type(&response)?;
            if mime.is_some_and(|value| value.parse::<mime_guess::Mime>().is_err()) {
                return Err(invalid("invalid radio content type"));
            }
            // Only splice live, self-synchronizing frames. Replaying a file or
            // appending a second container header can corrupt the response.
            let reopen = (matches!(expected, Some(audio::Format::Mpeg | audio::Format::Aac))
                && !response
                    .headers()
                    .contains_key(reqwest::header::CONTENT_LENGTH))
            .then(|| response.url().clone());
            let audio_target = |format: audio::Format, input, bitrate_kbps| {
                if expected.is_some_and(|wanted| wanted != format) {
                    return Err(invalid("radio playlist target format mismatch"));
                }
                let inspection = RadioInspection {
                    kind: if depth == 0 {
                        RadioRelayKind::Audio
                    } else {
                        RadioRelayKind::Playlist
                    },
                    mime: format.mime(),
                    bitrate_kbps,
                };
                Ok(Some(Resolved::Audio {
                    input,
                    reopen,
                    inspection,
                }))
            };
            if let Some(format) = mime.and_then(audio::Format::from_mime) {
                let rate = if depth == 0 {
                    response_bitrate(&response, format)
                } else {
                    None
                };
                let input = audio::open(response, expected.unwrap_or(format)).await?;
                return audio_target(format, input, rate);
            }
            let allow_hls = depth == 0 && expected.is_none();
            let limit = if allow_hls {
                hls::MAX_PLAYLIST_BYTES
            } else {
                MAX_WRAPPER_BYTES
            };
            let (body, base) = if audio::is_generic(mime) {
                let base = response.url().clone();
                match audio::generic(response, limit).await? {
                    audio::Generic::Audio(format, input) => {
                        return audio_target(format, input, None);
                    }
                    audio::Generic::Document(body) => (body, base),
                }
            } else if mime.is_some_and(is_wrapper_type) {
                bounded_body(response, limit).await?
            } else {
                return Err(invalid("unsupported radio playlist content type"));
            };
            if allow_hls
                && body
                    .split(|&b| b == b'\n')
                    .any(|line| line.starts_with(b"#EXT-X-"))
            {
                hls::inspect(&body, &base, &fetch).await?;
                return Ok(Some(Resolved::Hls));
            }
            if depth == MAX_WRAPPER_DEPTH || body.len() > MAX_WRAPPER_BYTES {
                return Err(invalid("radio playlist nesting or size limit exceeded"));
            }
            let urls = parse(&body, &base)?;
            targets += urls.len();
            pending.extend(urls.into_iter().rev().map(|url| (url, depth + 1)));
            Ok(None)
        }
        .await;
        if targets > MAX_TARGETS {
            return Err(invalid("radio playlist target limit exceeded"));
        }
        match result {
            Ok(Some(input)) => return Ok(input),
            Ok(None) => {}
            Err(err) => last_error = err,
        }
    }
    Err(last_error)
}

fn is_wrapper_type(mime: &str) -> bool {
    matches!(
        mime_essence(mime).to_ascii_lowercase().as_str(),
        "audio/x-scpls"
            | "audio/scpls"
            | "application/x-scpls"
            | "audio/mpegurl"
            | "audio/x-mpegurl"
            | "audio/vnd.apple.mpegurl"
            | "application/mpegurl"
            | "application/x-mpegurl"
            | "application/vnd.apple.mpegurl"
            | "text/plain"
    )
}

fn parse(body: &[u8], base: &Url) -> io::Result<Vec<Url>> {
    let text = std::str::from_utf8(body).map_err(|_| invalid("radio playlist is not UTF-8"))?;
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text
        .lines()
        .map(|line| line.trim_matches([' ', '\t']))
        .filter(|line| !line.is_empty())
        .peekable();
    if lines
        .peek()
        .is_some_and(|line| line.eq_ignore_ascii_case("[playlist]"))
    {
        lines.next();
        return parse_pls(lines, base);
    }
    let mut urls = Vec::new();
    for line in lines {
        if line.starts_with('#') {
            if line
                .get(..7)
                .is_some_and(|tag| tag.eq_ignore_ascii_case("#EXT-X-"))
            {
                return Err(invalid("HLS is not supported in a plain radio playlist"));
            }
            continue;
        }
        if urls.len() == MAX_TARGETS {
            return Err(invalid("radio playlist target limit exceeded"));
        }
        urls.push(target(base, line)?);
    }
    if urls.is_empty() {
        return Err(invalid("radio playlist is empty"));
    }
    Ok(urls)
}

fn parse_pls<'a>(lines: impl Iterator<Item = &'a str>, base: &Url) -> io::Result<Vec<Url>> {
    let mut files = [const { None }; MAX_TARGETS];
    let mut declared_count = None;
    let malformed = || invalid("invalid PLS radio playlist");
    for line in lines {
        if line.starts_with([';', '#']) {
            continue;
        }
        let (key, value) = line.split_once('=').ok_or_else(malformed)?;
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim_matches([' ', '\t']);
        if let Some(index) = key.strip_prefix("file") {
            let index = index
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=MAX_TARGETS).contains(n))
                .ok_or_else(malformed)?;
            if files[index - 1].replace(target(base, value)?).is_some() {
                return Err(malformed());
            }
        } else if key == "numberofentries" {
            let count = value.parse::<usize>().map_err(|_| malformed())?;
            if declared_count.replace(count).is_some() {
                return Err(malformed());
            }
        } else if key != "version" && !key.starts_with("title") && !key.starts_with("length") {
            return Err(malformed());
        }
    }
    let urls: Vec<_> = files.into_iter().flatten().collect();
    if urls.is_empty() || declared_count.is_some_and(|count| count != urls.len()) {
        return Err(malformed());
    }
    Ok(urls)
}

fn target(base: &Url, value: &str) -> io::Result<Url> {
    if value
        .chars()
        .any(|ch| ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '{' | '}'))
    {
        return Err(invalid("invalid radio playlist target"));
    }
    checked_url(Some(base), value)
}
