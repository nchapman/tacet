use std::collections::HashSet;
use std::io;

use reqwest::Response;
use url::Url;

use super::{RadioInput, audio, bounded_body, checked_url, content_type, invalid, mime_essence};

const MAX_WRAPPER_BYTES: usize = 64 * 1024;
const MAX_WRAPPER_DEPTH: usize = 3;
const MAX_TARGETS: usize = 16;

pub(super) async fn open(
    url: Url,
    expected: audio::Format,
    fetch: impl AsyncFn(Url) -> io::Result<Response>,
) -> io::Result<RadioInput> {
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
            if mime.and_then(audio::Format::from_mime).is_some() {
                return audio::open(response, expected).await.map(Some);
            }
            if !is_wrapper_type(mime) {
                return Err(invalid("unsupported radio playlist content type"));
            }
            if depth == MAX_WRAPPER_DEPTH {
                return Err(invalid("radio playlist nesting limit exceeded"));
            }
            let (body, base) = bounded_body(response, MAX_WRAPPER_BYTES).await?;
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

fn is_wrapper_type(mime: Option<&str>) -> bool {
    mime.is_none_or(|mime| {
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
                | "application/octet-stream"
                | "text/plain"
        )
    })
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
