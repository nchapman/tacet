use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use futures_util::Stream;
use reqwest::{Response, StatusCode, dns, header};
use tokio::sync::Semaphore;
use tokio::time::{Instant, sleep, timeout};
use url::{Host, Url};

use super::RadioRelayKind;

mod audio;
mod hls;
mod playlist;

// Covers playlist polling and the following segment download, not just each request.
pub(super) const HLS_SEGMENT_TIMEOUT: Duration = Duration::from_secs(60);
const DNS_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const READ_TIMEOUT: Duration = Duration::from_secs(15);
const OPEN_TIMEOUT: Duration = Duration::from_secs(25);
const BITRATE_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
// Short catalog probes must not contend with live relay sessions.
static BITRATE_PROBES: Semaphore = Semaphore::const_new(8);
const MAX_REDIRECTS: usize = 4;
const MAX_DNS_ANSWERS: usize = 32;
const MAX_URL_BYTES: usize = 8192;
// Bounded mid-stream recovery for direct audio: a premature end or read error
// reopens the final resolved URL through the same guarded open path. One
// episode is capped by attempt count and wall time; a healthy run of audio
// restores the budget so occasional station restarts survive long sessions.
const MAX_REOPENS: u32 = 5;
const REOPEN_WINDOW: Duration = Duration::from_secs(60);
const AUDIO_BUDGET_RESET: Duration = Duration::from_secs(30);
const REOPEN_BACKOFF: Duration = Duration::from_millis(250);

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
    let fetch: ReopenFetch = Arc::new(|url| Box::pin(get(url)));
    timeout(
        OPEN_TIMEOUT,
        open_passthrough(url, kind, expected, get, fetch),
    )
    .await
    .map_err(|_| timed_out("radio input timed out"))?
}

async fn open_passthrough(
    url: Url,
    kind: RadioInputKind,
    expected: audio::Format,
    initial: impl AsyncFn(Url) -> io::Result<Response>,
    fetch: ReopenFetch,
) -> io::Result<RadioInput> {
    let (input, reopen) = match kind {
        RadioInputKind::Audio => {
            let response = initial(url).await?;
            let reopen = can_splice(&response, expected).then(|| response.url().clone());
            (audio::open(response, expected).await?, reopen)
        }
        RadioInputKind::Playlist => playlist::open(url, expected, initial).await?,
        RadioInputKind::Hls => unreachable!(),
    };
    // Reopen only the verified audio endpoint, never a wrapper or another
    // playlist entry. Each reconnect rechecks the URL and expected format.
    Ok(match reopen {
        Some(resolved) => recoverable(input, resolved, expected, fetch),
        None => input,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RadioInspection {
    pub kind: RadioRelayKind,
    pub mime: &'static str,
    pub bitrate_kbps: Option<u32>,
}

/// Resolve an unknown station using the relay's guarded requests and validators.
/// Playback must still revalidate the new response against this result.
pub(crate) async fn inspect_radio(url: &str) -> io::Result<RadioInspection> {
    static INSPECTIONS: Semaphore = Semaphore::const_new(4);
    let url = checked_url(None, url)?;
    let _permit = INSPECTIONS.try_acquire().map_err(|_| {
        io::Error::new(io::ErrorKind::WouldBlock, "radio inspection slots are busy")
    })?;
    timeout(OPEN_TIMEOUT, playlist::inspect(url, get))
        .await
        .map_err(|_| timed_out("radio inspection timed out"))?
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

/// The single constructor for a non-2xx upstream status. `hls::upstream_status`
/// parses this exact format to classify retries, so it must live in one place.
fn upstream_http_error(status: StatusCode) -> io::Error {
    io::Error::other(format!("radio upstream HTTP {status}"))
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

pub(super) fn checked_answers(
    answers: impl IntoIterator<Item = SocketAddr>,
) -> io::Result<Vec<SocketAddr>> {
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

pub(super) struct NoDnsFallback;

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
            status => return Err(upstream_http_error(status)),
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

// --- Bounded mid-stream recovery for direct radio audio ---------------------

// Only splice live, self-synchronizing frames. Replaying a file or appending
// a second container header can corrupt the response.
fn can_splice(response: &Response, format: audio::Format) -> bool {
    matches!(format, audio::Format::Mpeg | audio::Format::Aac)
        && !response.headers().contains_key(header::CONTENT_LENGTH)
}

/// A guarded fetch used to reopen a direct audio stream. Type-erased so the
/// recovery stream stays a plain `RadioInput`; production wires it to `get`.
type ReopenFetch =
    Arc<dyn Fn(Url) -> Pin<Box<dyn Future<Output = io::Result<Response>> + Send>> + Send + Sync>;

/// Reopen accounting for one recovery episode. `attempts` counts guarded opens
/// since the last healthy reset and `window_start` bounds the episode's wall
/// time. `healthy_since` marks the start of the current continuous-audio run;
/// it is cleared whenever recovery begins so outage and reopen time never
/// count toward the healthy-run reset.
struct ReopenBudget {
    attempts: u32,
    window_start: Option<Instant>,
    healthy_since: Option<Instant>,
}

impl ReopenBudget {
    fn new() -> Self {
        Self {
            attempts: 0,
            window_start: None,
            healthy_since: None,
        }
    }

    // A failure or premature end breaks the healthy run: the reset clock must
    // restart from the next audio actually delivered, not from now.
    fn note_interruption(&mut self) {
        self.healthy_since = None;
    }

    // ~30s of continuous audio restores a full budget so occasional station
    // restarts survive long sessions.
    fn on_audio(&mut self, now: Instant) {
        match self.healthy_since {
            None => self.healthy_since = Some(now),
            Some(start) if now.duration_since(start) >= AUDIO_BUDGET_RESET => {
                self.healthy_since = Some(now);
                self.attempts = 0;
                self.window_start = None;
            }
            Some(_) => {}
        }
    }

    // Whether another guarded reopen fits the attempt count and wall-time cap.
    fn allow(&mut self, now: Instant) -> bool {
        if self.attempts >= MAX_REOPENS {
            return false;
        }
        match self.window_start {
            None => self.window_start = Some(now),
            Some(start) if now.duration_since(start) > REOPEN_WINDOW => return false,
            Some(_) => {}
        }
        self.attempts += 1;
        true
    }
}

/// Wraps a direct audio stream so a premature end or transient read error
/// reopens the final resolved URL through the same guarded open path and
/// splices the continuation, without altering passthrough bytes. Recovery is
/// driven entirely by polling: a consumer that disconnects drops the stream,
/// cancelling any in-flight reopen, so a disconnect never triggers a retry.
struct RecoveringAudio {
    stream: RadioInput,
    url: Url,
    format: audio::Format,
    fetch: ReopenFetch,
    budget: ReopenBudget,
    reopen: Option<Pin<Box<dyn Future<Output = io::Result<RadioInput>> + Send>>>,
}

impl RecoveringAudio {
    // Starts the next guarded reopen if the episode budget still allows one.
    fn begin_recovery(&mut self) -> bool {
        self.budget.note_interruption();
        if !self.budget.allow(Instant::now()) {
            return false;
        }
        let delay = if self.budget.attempts <= 1 {
            Duration::ZERO
        } else {
            REOPEN_BACKOFF * 2u32.saturating_pow(self.budget.attempts - 2)
        };
        let fetch = Arc::clone(&self.fetch);
        let url = self.url.clone();
        let format = self.format;
        self.reopen = Some(Box::pin(async move {
            if !delay.is_zero() {
                sleep(delay).await;
            }
            let response = fetch(url).await?;
            if !can_splice(&response, format) {
                return Err(invalid(
                    "radio continuation is not a spliceable live stream",
                ));
            }
            audio::open(response, format).await
        }));
        true
    }
}

impl Stream for RecoveringAudio {
    type Item = io::Result<Bytes>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            if let Some(reopen) = this.reopen.as_mut() {
                match reopen.as_mut().poll(cx) {
                    Poll::Ready(Ok(stream)) => {
                        this.reopen = None;
                        this.stream = stream;
                    }
                    Poll::Ready(Err(err)) => {
                        this.reopen = None;
                        if !retryable(&err) {
                            return Poll::Ready(Some(Err(err)));
                        }
                        if !this.begin_recovery() {
                            tracing::warn!(error = %err, "radio recovery budget exhausted; ending stream");
                            return Poll::Ready(None);
                        }
                        continue;
                    }
                    Poll::Pending => return Poll::Pending,
                }
            }
            match this.stream.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(chunk))) => {
                    this.budget.on_audio(Instant::now());
                    return Poll::Ready(Some(Ok(chunk)));
                }
                Poll::Ready(Some(Err(err))) => {
                    if !retryable(&err) {
                        return Poll::Ready(Some(Err(err)));
                    }
                }
                Poll::Ready(None) => {}
                Poll::Pending => return Poll::Pending,
            }
            // Premature end or transient read error: splice a reopened continuation.
            if !this.begin_recovery() {
                tracing::warn!("radio recovery budget exhausted; ending stream");
                return Poll::Ready(None);
            }
        }
    }
}

// Validation failures (mime mismatch, non-public DNS, bad audio prefix, unsafe
// redirect/encoding) are permanent and never retried; transport failures may be.
// A deterministic upstream HTTP status is only transient when it says "retry":
// 408/429/5xx. Other 4xx and 5xx-free application errors are permanent, so the
// recovery budget is not burned on failures that can never succeed.
fn retryable(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::InvalidData {
        return false;
    }
    match hls::upstream_status(err) {
        Some(status) => matches!(status, 408 | 429 | 500..=599),
        None => true,
    }
}

fn recoverable(
    input: RadioInput,
    url: Url,
    format: audio::Format,
    fetch: ReopenFetch,
) -> RadioInput {
    Box::pin(RecoveringAudio {
        stream: input,
        url,
        format,
        fetch,
        budget: ReopenBudget::new(),
        reopen: None,
    })
}

#[cfg(test)]
mod tests;
