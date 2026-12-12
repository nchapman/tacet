use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use futures_util::Stream;
use reqwest::{Response, StatusCode, dns, header};
use tokio::sync::Semaphore;
use tokio::time::timeout;
use url::{Host, Url};

mod audio;
mod hls;
mod playlist;

// Covers playlist polling and the following segment download, not just each request.
pub(super) const HLS_SEGMENT_TIMEOUT: Duration = Duration::from_secs(60);
const DNS_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const READ_TIMEOUT: Duration = Duration::from_secs(15);
const OPEN_TIMEOUT: Duration = Duration::from_secs(25);
const BITRATE_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
// Short catalog probes must not contend with live relay sessions.
static BITRATE_PROBES: Semaphore = Semaphore::const_new(8);
const MAX_REDIRECTS: usize = 4;
const MAX_DNS_ANSWERS: usize = 32;
const MAX_URL_BYTES: usize = 8192;

pub(super) type RadioInput = Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RadioInputKind {
    Audio,
    Hls,
    Playlist,
}

pub(super) async fn open(
    url: &str,
    kind: RadioInputKind,
    expected_mime: &str,
) -> io::Result<RadioInput> {
    let url = checked_url(None, url)?;
    let expected = audio::Format::from_mime(expected_mime)
        .ok_or_else(|| invalid("unsupported expected radio audio content type"))?;
    if kind == RadioInputKind::Hls {
        if expected != audio::Format::Aac {
            return Err(invalid(
                "HLS radio input requires an AAC relay content type",
            ));
        }
        return hls::open(url).await;
    }
    timeout(OPEN_TIMEOUT, async {
        match kind {
            RadioInputKind::Audio => audio::open(get(url).await?, expected).await,
            RadioInputKind::Playlist => playlist::open(url, expected, get).await,
            RadioInputKind::Hls => unreachable!(),
        }
    })
    .await
    .map_err(|_| timed_out("radio input timed out"))?
}

/// Reads a direct audio response's declared ICY bitrate, without reading audio.
pub(crate) async fn probe_radio_bitrate(url: &str, mime: &str) -> Option<u32> {
    probe_bitrate(url, mime, &BITRATE_PROBES, get).await
}

async fn probe_bitrate(
    url: &str,
    mime: &str,
    slots: &Semaphore,
    get: impl AsyncFnOnce(Url) -> io::Result<Response>,
) -> Option<u32> {
    let expected = audio::Format::from_mime(mime)?;
    let url = checked_url(None, url).ok()?;
    let _permit = slots.try_acquire().ok()?;
    let response = timeout(BITRATE_PROBE_TIMEOUT, get(url)).await.ok()?.ok()?;
    // Do not read the (potentially infinite) body, even to confirm its prefix.
    response_bitrate(&response, expected)
}

pub(super) async fn open_above_bitrate(
    url: &str,
    mime: &str,
    target_kbps: u32,
) -> io::Result<(RadioInput, &'static str)> {
    let expected = audio::Format::from_mime(mime)
        .ok_or_else(|| invalid("unsupported expected radio audio content type"))?;
    let response = get(checked_url(None, url)?).await?;
    let input = audio_above_bitrate(response, expected, target_kbps).await?;
    Ok((input, expected.ffmpeg_demuxer()))
}

async fn audio_above_bitrate(
    response: Response,
    expected: audio::Format,
    target_kbps: u32,
) -> io::Result<RadioInput> {
    // A catalog probe is just a hint: a new session or redirect can differ.
    if !response_bitrate(&response, expected).is_some_and(|kbps| kbps > target_kbps) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "radio response has no verified bitrate above the target",
        ));
    }
    audio::open(response, expected).await
}

fn response_bitrate(response: &Response, expected: audio::Format) -> Option<u32> {
    let mime: mime_guess::Mime = content_type(response).ok()??.parse().ok()?;
    // For example, application/ogg is valid passthrough with a verified audio
    // prefix, but its header alone does not declare that the stream is audio.
    if mime.type_() != "audio" || audio::Format::from_mime(mime.essence_str()) != Some(expected) {
        return None;
    }
    let mut headers = response.headers().get_all("icy-br").iter();
    let value = headers.next()?.to_str().ok()?;
    if headers.next().is_some() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok().filter(|kbps| *kbps > 0)
}

fn content_type(response: &Response) -> io::Result<Option<&str>> {
    let mut values = response.headers().get_all(header::CONTENT_TYPE).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    Ok(Some(
        value
            .to_str()
            .ok()
            .filter(|_| values.next().is_none())
            .ok_or_else(|| invalid("invalid or duplicate radio content type"))?,
    ))
}

fn mime_essence(value: &str) -> &str {
    value.split(';').next().unwrap_or_default().trim()
}

async fn bounded_body(mut response: Response, limit: usize) -> io::Result<(Bytes, Url)> {
    const TOO_LARGE: &str = "radio response exceeds its size limit";
    if response
        .content_length()
        .is_some_and(|len| len > limit as u64)
    {
        return Err(invalid(TOO_LARGE));
    }
    let mut bytes = BytesMut::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| http_error(&err, "radio response read failed"))?
    {
        if chunk.len() > limit - bytes.len() {
            return Err(invalid(TOO_LARGE));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok((bytes.freeze(), response.url().clone()))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn timed_out(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, message)
}

fn http_error(err: &reqwest::Error, message: &'static str) -> io::Error {
    // reqwest errors can include the full (possibly signed) upstream URL.
    if err.is_timeout() {
        timed_out(message)
    } else {
        io::Error::other(message)
    }
}

fn checked_url(base: Option<&Url>, input: &str) -> io::Result<Url> {
    let invalid_url = || invalid("invalid radio URL");
    if input.is_empty()
        || input.len() > MAX_URL_BYTES
        || input.trim() != input
        || input.chars().any(|ch| ch.is_control() || ch == '\\')
    {
        return Err(invalid_url());
    }
    // Check raw authority, too: URL parsing can normalize empty userinfo away.
    let authority = input
        .strip_prefix("//")
        .map(|rest| rest.trim_start_matches('/'))
        .or_else(|| {
            let (scheme, rest) = input.split_once(':')?;
            (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
                .then_some(rest.trim_start_matches('/'))
        });
    if authority.is_some_and(|part| {
        part.split(['/', '?', '#'])
            .next()
            .unwrap_or("")
            .contains('@')
    }) {
        return Err(invalid("radio URL credentials are not allowed"));
    }
    let mut url = match base {
        Some(base) => base.join(input),
        None => Url::parse(input),
    }
    .map_err(|_| invalid_url())?;
    if !matches!(url.scheme(), "http" | "https") || url.port_or_known_default() == Some(0) {
        return Err(invalid("radio URL must use HTTP or HTTPS"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("radio URL credentials are not allowed"));
    }
    match url.host().ok_or_else(invalid_url)? {
        Host::Domain(host) => {
            let host = host.trim_end_matches('.');
            if !host.contains('.')
                || matches!(
                    host.rsplit('.').next(),
                    Some(
                        "localhost"
                            | "local"
                            | "internal"
                            | "test"
                            | "invalid"
                            | "example"
                            | "onion"
                    )
                )
                || host == "home.arpa"
                || host.ends_with(".home.arpa")
            {
                return Err(invalid("radio URL requires a public host"));
            }
        }
        Host::Ipv4(ip) => require_public(ip.into())?,
        Host::Ipv6(ip) => require_public(ip.into())?,
    }
    url.set_fragment(None);
    if url.as_str().len() > MAX_URL_BYTES {
        return Err(invalid_url());
    }
    Ok(url)
}

fn require_public(ip: IpAddr) -> io::Result<()> {
    let public = match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    };
    if !public {
        return Err(invalid("radio destination is not a public address"));
    }
    Ok(())
}

fn public_v4(ip: Ipv4Addr) -> bool {
    // Include shared, link-local, special-purpose, documentation, benchmarking,
    // multicast and reserved space, not just RFC 1918 and loopback.
    !matches!(
        ip.octets(),
        [0 | 10 | 127 | 224..=255, ..]
            | [100, 64..=127, ..]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 0, 0 | 2, _]
            | [192, 88, 99, _]
            | [192, 168, ..]
            | [198, 18 | 19, ..]
            | [198, 51, 100, _]
            | [203, 0, 113, _]
    )
}

fn public_v6(ip: Ipv6Addr) -> bool {
    // Only globally routed unicast space; conservatively exclude special-purpose,
    // transition (including 6to4), and documentation networks within it.
    matches!(ip.segments()[0], 0x2000..=0x3fff)
        && !matches!(
            ip.segments(),
            [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..]
        )
}

fn checked_answers(answers: impl IntoIterator<Item = SocketAddr>) -> io::Result<Vec<SocketAddr>> {
    let mut checked = Vec::new();
    for (index, addr) in answers.into_iter().enumerate() {
        if index == MAX_DNS_ANSWERS {
            return Err(invalid("too many radio DNS answers"));
        }
        require_public(addr.ip())?;
        if matches!(addr, SocketAddr::V6(addr) if addr.scope_id() != 0) {
            return Err(invalid("scoped radio DNS address is not allowed"));
        }
        if !checked.contains(&addr) {
            checked.push(addr);
        }
    }
    if checked.is_empty() {
        return Err(invalid("radio host has no DNS answers"));
    }
    Ok(checked)
}

struct NoDnsFallback;

impl dns::Resolve for NoDnsFallback {
    fn resolve(&self, _: dns::Name) -> dns::Resolving {
        Box::pin(async { Err(invalid("radio DNS answer was not pinned").into()) })
    }
}

async fn get(url: Url) -> io::Result<Response> {
    timeout(OPEN_TIMEOUT, get_with_redirects(url))
        .await
        .map_err(|_| timed_out("radio request timed out"))?
}

async fn get_with_redirects(mut url: Url) -> io::Result<Response> {
    for hop in 0..=MAX_REDIRECTS {
        let response = get_hop(&url).await?;
        match response.status() {
            StatusCode::OK => {
                if response.headers().contains_key(header::CONTENT_RANGE)
                    || response
                        .headers()
                        .get_all(header::CONTENT_ENCODING)
                        .iter()
                        .any(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"))
                {
                    return Err(invalid("unsupported radio response encoding or range"));
                }
                return Ok(response);
            }
            StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
                if hop < MAX_REDIRECTS =>
            {
                let mut locations = response.headers().get_all(header::LOCATION).iter();
                let location = locations
                    .next()
                    .and_then(|value| value.to_str().ok())
                    .filter(|_| locations.next().is_none())
                    .ok_or_else(|| invalid("invalid radio redirect location"))?;
                url = checked_url(Some(&url), location)?;
            }
            status if status.is_redirection() => {
                return Err(invalid("unsupported or excessive radio redirects"));
            }
            status => return Err(io::Error::other(format!("radio upstream HTTP {status}"))),
        }
    }
    unreachable!("the final hop cannot redirect")
}

fn station_request(client: &reqwest::Client, url: &Url) -> reqwest::RequestBuilder {
    client
        .get(url.clone())
        .header(
            header::USER_AGENT,
            concat!("tacet/", env!("CARGO_PKG_VERSION")),
        )
        .header(header::ACCEPT_ENCODING, "identity")
}

async fn get_hop(url: &Url) -> io::Result<Response> {
    let port = url
        .port_or_known_default()
        .ok_or_else(|| invalid("missing radio port"))?;
    let host = url.host().ok_or_else(|| invalid("missing radio host"))?;
    let mut client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .http1_only()
        .retry(reqwest::retry::never())
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .no_gzip()
        .no_deflate()
        .no_brotli()
        .no_zstd()
        .dns_resolver(NoDnsFallback);
    let answers = match host {
        Host::Domain(host) => {
            // An absolute DNS name avoids OS search suffix expansion. The URL's
            // original hostname is retained for the Host header and TLS verification.
            let absolute = format!("{}.", host.trim_end_matches('.'));
            let answers = timeout(
                DNS_TIMEOUT,
                tokio::net::lookup_host((absolute.as_str(), port)),
            )
            .await
            .map_err(|_| timed_out("radio DNS lookup timed out"))?
            .map_err(|_| io::Error::other("radio DNS lookup failed"))?;
            let answers = checked_answers(answers)?;
            client = client.resolve_to_addrs(host, &answers);
            answers
        }
        Host::Ipv4(ip) => checked_answers([SocketAddr::new(ip.into(), port)])?,
        Host::Ipv6(ip) => checked_answers([SocketAddr::new(ip.into(), port)])?,
    };
    let client = client
        .build()
        .map_err(|_| io::Error::other("radio HTTP client initialization failed"))?;
    let response = station_request(&client, url)
        .send()
        .await
        .map_err(|err| http_error(&err, "radio HTTP request failed"))?;
    if !response
        .remote_addr()
        .is_some_and(|addr| answers.contains(&addr))
    {
        return Err(invalid(
            "radio server address did not match the validated destination",
        ));
    }
    Ok(response)
}

#[cfg(test)]
mod tests;
