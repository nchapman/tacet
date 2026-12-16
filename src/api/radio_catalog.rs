mod browser;
pub(super) mod directory;
pub(super) mod discovery;
mod index;
mod inspect;
pub(super) mod library;
pub(super) mod nearby;
mod release;
mod stations;
mod streams;

use streams::{OpenStreams, Trace};

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State, rejection::QueryRejection};
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use tokio::sync::Mutex;

use crate::library::Track;
use crate::media::{
    RadioRelayKind, probe_radio_bitrate, radio_hls_available, radio_transcode_available,
    relay_radio, relay_radio_transcoded,
};
use crate::queue::{
    AudioQuality, QueueError, check_radio_mime, radio_lossy_container, transcoded_mime,
};
use crate::upnp::{DLNA_FEATURES_STREAMING, DLNA_FEATURES_TRANSCODED, RendererInfo};

use super::AppState;
use super::errors::{ApiError, ApiResult};

const CATALOG_URL: &str =
    "https://github.com/nchapman/tacet-radio/releases/latest/download/catalog.json";
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CATALOG_BYTES: usize = 16 * 1024 * 1024;
const CATALOG_TTL: Duration = Duration::from_secs(60 * 60);
const FAILURE_TTL: Duration = Duration::from_secs(15);
const RADIO_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(3);
const RADIO_TRANSCODE_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);
const RADIO_HLS_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(9);
const RADIO_START_TIMEOUT: Duration = Duration::from_secs(15);

#[cfg(test)]
type TestRelay = Box<
    dyn Fn(
            &str,
            RadioRelayKind,
            &str,
        ) -> futures_util::future::BoxFuture<'static, std::io::Result<Body>>
        + Send
        + Sync,
>;

#[cfg(test)]
type TestProbe = Box<dyn Fn(&str, &str) -> Option<u32> + Send + Sync>;
#[cfg(test)]
type TestTranscode =
    Box<dyn Fn(&str, &str, AudioQuality, &str) -> std::io::Result<Body> + Send + Sync>;

#[derive(Clone, Copy)]
struct RadioTranscode {
    quality: AudioQuality,
    container: &'static str,
}

pub(super) struct RadioCatalog {
    directory: directory::Directory,
    browser: browser::RadioBrowser,
    #[cfg(test)]
    test_inspect: Option<fn(&str) -> std::io::Result<crate::media::RadioInspection>>,
    http: reqwest::Client,
    url: String,
    local: Option<std::path::PathBuf>,
    cache: Mutex<Option<CachedCatalog>>,
    streams: Arc<OpenStreams>,
    #[cfg(test)]
    test_relay: Option<TestRelay>,
    #[cfg(test)]
    test_hls_available: Option<bool>,
    #[cfg(test)]
    test_probe: Option<TestProbe>,
    #[cfg(test)]
    test_transcode: Option<TestTranscode>,
    #[cfg(test)]
    test_transcode_available: Option<bool>,
}

struct CachedCatalog {
    result: Result<Arc<index::Index>, StatusCode>,
    expires_at: Instant,
}

#[derive(Debug, thiserror::Error)]
enum FetchError {
    #[error("invalid radio release")]
    Invalid,
    #[error("local radio release: {0}")]
    Local(#[from] std::io::Error),
    #[error("upstream request failed: {0}")]
    Http(reqwest::Error),
    #[error("upstream returned HTTP {0}")]
    Status(StatusCode),
    #[error("catalog exceeds {MAX_CATALOG_BYTES} bytes")]
    TooLarge,
    #[error("catalog must be a JSON object")]
    NotObject,
    #[error("invalid catalog JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported catalog schema version: {0}")]
    Version(u64),
}

impl From<reqwest::Error> for FetchError {
    fn from(error: reqwest::Error) -> Self {
        // GitHub release asset redirects can contain signed URLs.
        Self::Http(error.without_url())
    }
}

impl RadioCatalog {
    pub(super) fn new(catalog: Arc<crate::library::Catalog>) -> Self {
        let mut source = Self::with_client(
            catalog,
            reqwest::Client::builder()
                .https_only(true)
                .timeout(FETCH_TIMEOUT)
                .build()
                .expect("radio catalog HTTP client"),
            CATALOG_URL.to_owned(),
        );
        source.local = std::env::var_os("TACET_RADIO_CATALOG")
            .filter(|path| !path.is_empty())
            .map(Into::into);
        source
    }

    fn with_client(
        catalog: Arc<crate::library::Catalog>,
        http: reqwest::Client,
        url: String,
    ) -> Self {
        Self {
            directory: directory::Directory::new(catalog),
            #[cfg(test)]
            test_inspect: None,
            browser: browser::RadioBrowser::new(),
            http,
            url,
            local: None,
            cache: Mutex::new(None),
            streams: Arc::default(),
            #[cfg(test)]
            test_relay: None,
            #[cfg(test)]
            test_hls_available: None,
            #[cfg(test)]
            test_probe: None,
            #[cfg(test)]
            test_transcode: None,
            #[cfg(test)]
            test_transcode_available: None,
        }
    }

    fn hls_available(&self) -> bool {
        #[cfg(test)]
        if let Some(available) = self.test_hls_available {
            return available;
        }
        radio_hls_available()
    }

    fn transcode_available(&self, container: &str) -> bool {
        #[cfg(test)]
        if let Some(available) = self.test_transcode_available {
            return available;
        }
        radio_transcode_available(container)
    }

    async fn probe(&self, candidate: &stations::Candidate) -> Option<u32> {
        #[cfg(test)]
        if let Some(probe) = &self.test_probe {
            return probe(candidate.url.as_str(), candidate.mime);
        }
        probe_radio_bitrate(candidate.url.as_str(), candidate.mime).await
    }

    async fn relay_candidates(&self, id: &str, mime: &str) -> ApiResult<Vec<stations::Candidate>> {
        if directory::uuid(id).is_some() {
            Ok(vec![self.directory.bound(id, mime).await?])
        } else {
            Ok(self.resolve_station(id).await?.candidates)
        }
    }

    // A transfer keeps the queue's bound input format. Never use a published
    // bitrate or probe a different format just to make the destination work.
    pub(super) async fn transfer_bitrate(&self, id: String, mime: String) -> Option<u32> {
        let candidate = self
            .relay_candidates(&id, &mime)
            .await
            .ok()?
            .into_iter()
            .find(|candidate| candidate.mime == mime && candidate.can_encode())?;
        self.probe(&candidate).await
    }

    pub(super) async fn queue_track(
        &self,
        station_id: &str,
        renderer: &RendererInfo,
        quality: AudioQuality,
    ) -> ApiResult<Track> {
        if let Some(uuid) = directory::uuid(station_id) {
            return self
                .queue_directory(station_id, uuid, renderer, quality)
                .await;
        }
        let station = self.resolve_station(station_id).await?;
        self.select_track(station.track, &station.candidates, renderer, quality)
            .await
    }

    async fn select_track(
        &self,
        mut track: Track,
        candidates: &[stations::Candidate],
        renderer: &RendererInfo,
        quality: AudioQuality,
    ) -> ApiResult<Track> {
        let mut needs_ffmpeg = false;
        let passthrough = candidates.iter().find(|candidate| {
            if check_radio_mime(renderer, candidate.mime).is_err() {
                return false;
            }
            if candidate.kind == RadioRelayKind::Hls && !self.hls_available() {
                needs_ffmpeg = true;
                return false;
            }
            true
        });
        let can_encode =
            radio_lossy_container(renderer, quality).is_some_and(|c| self.transcode_available(c));
        // Probe only the already preferred passthrough, or one direct source when
        // encoding is the only way to make the station playable on this zone.
        if can_encode
            && let Some(candidate) = passthrough
                .or_else(|| candidates.iter().find(|c| c.can_encode()))
                .filter(|c| c.can_encode())
        {
            // A directory source has already been opened and inspected. Never
            // use a listed bitrate to trigger transcoding, even if ICY is absent.
            if track.radio_directory_entry.is_none() {
                track.radio_bitrate_kbps = self.probe(candidate).await;
            }
            if quality.lossy_bitrate_kbps().is_some_and(|target| {
                track
                    .radio_bitrate_kbps
                    .is_some_and(|source| source > target)
            }) {
                track.mime = candidate.mime.into();
                return Ok(track);
            }
        }
        if let Some(candidate) = passthrough {
            track.mime = candidate.mime.into();
            Ok(track)
        } else if needs_ffmpeg {
            Err(radio_hls_unavailable())
        } else {
            Err(QueueError::CapabilityUnsupported(format!(
                "radio station {:?} has no compatible stream for zone {:?}",
                track.external_id, renderer.name
            ))
            .into())
        }
    }

    async fn start_candidate(
        &self,
        candidate: &stations::Candidate,
        transcode: Option<RadioTranscode>,
    ) -> std::io::Result<Body> {
        if let Some(spec) = transcode {
            // The relay verifies ICY evidence on the actual connection before
            // encoding. Failover candidates must also pass that check themselves.
            #[cfg(test)]
            if let Some(relay) = &self.test_transcode {
                return relay(
                    candidate.url.as_str(),
                    candidate.mime,
                    spec.quality,
                    spec.container,
                );
            }
            return relay_radio_transcoded(
                candidate.url.as_str(),
                candidate.mime,
                spec.quality,
                spec.container,
            )
            .await;
        }
        #[cfg(test)]
        if let Some(relay) = &self.test_relay {
            return relay(candidate.url.as_str(), candidate.kind, candidate.mime).await;
        }
        relay_radio(candidate.url.as_str(), candidate.kind, candidate.mime).await
    }

    async fn serve_station(
        &self,
        station_id: &str,
        method: Method,
        mime: &'static str,
        transcode: Option<RadioTranscode>,
        trace: Option<Trace>,
    ) -> ApiResult<Response> {
        let candidates = self.relay_candidates(station_id, mime).await?;
        let mut matching = candidates
            .into_iter()
            .filter(|c| c.mime == mime && (transcode.is_none() || c.can_encode()))
            .peekable();
        if matching.peek().is_none() {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "RADIO_STATION_UNSUPPORTED_STREAM",
                "radio station has no stream for the requested MIME",
                false,
            ));
        }
        if let Some(spec) = transcode
            && !self.transcode_available(spec.container)
        {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "RADIO_RELAY_UNAVAILABLE",
                "the requested radio encoder is unavailable",
                false,
            ));
        }
        // Count startup attempts, not unavailable deliveries. Keep this lazy so a
        // successful direct candidate never needs to check for an HLS remuxer.
        let mut matching = matching
            .filter(|c| c.kind != RadioRelayKind::Hls || self.hls_available())
            .take(stations::MAX_CANDIDATES)
            .peekable();
        if matching.peek().is_none() {
            return Err(radio_hls_unavailable());
        }
        let stream = if method == Method::HEAD {
            // Preserve the unknown length of a live GET without opening the station.
            Body::from_stream(futures_util::stream::empty::<std::io::Result<Bytes>>())
        } else {
            self.start_matching(station_id, matching, transcode, trace)
                .await?
        };
        let (output_mime, features) = transcode.map_or((mime, DLNA_FEATURES_STREAMING), |spec| {
            (
                transcoded_mime(spec.quality, spec.container),
                DLNA_FEATURES_TRANSCODED,
            )
        });
        // Range and conditional headers are intentionally ignored: this is a fresh live stream.
        Ok((
            [
                (header::CONTENT_TYPE, output_mime),
                (header::ACCEPT_RANGES, "none"),
                (
                    header::HeaderName::from_static("transfermode.dlna.org"),
                    "Streaming",
                ),
                (
                    header::HeaderName::from_static("contentfeatures.dlna.org"),
                    features,
                ),
            ],
            stream,
        )
            .into_response())
    }

    async fn start_matching(
        &self,
        station_id: &str,
        matching: impl Iterator<Item = stations::Candidate>,
        transcode: Option<RadioTranscode>,
        trace: Option<Trace>,
    ) -> ApiResult<Body> {
        let mut timed_out = false;
        for candidate in matching {
            let attempt_timeout = if transcode.is_some() {
                RADIO_TRANSCODE_ATTEMPT_TIMEOUT
            } else if candidate.kind == RadioRelayKind::Hls {
                RADIO_HLS_ATTEMPT_TIMEOUT
            } else {
                RADIO_ATTEMPT_TIMEOUT
            };
            match tokio::time::timeout(attempt_timeout, self.start_candidate(&candidate, transcode))
                .await
            {
                Ok(Ok(body)) => {
                    return Ok(match trace {
                        Some(trace) => self.streams.register(trace, candidate.facts, body),
                        None => Body::from_stream(body.into_data_stream()),
                    });
                }
                Ok(Err(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    return Err(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "RADIO_RELAY_BUSY",
                        "radio relay is at capacity; try again shortly",
                        true,
                    ));
                }
                Ok(Err(error)) => {
                    timed_out |= error.kind() == std::io::ErrorKind::TimedOut;
                    tracing::debug!(station_id, kind = ?error.kind(), %error, "radio relay candidate failed");
                }
                Err(_) => timed_out = true,
            }
        }
        Err(if timed_out {
            radio_start_timeout()
        } else {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "RADIO_STREAM_UNAVAILABLE",
                "could not start a stream for this radio station",
                true,
            )
        })
    }

    async fn load(&self) -> Result<Arc<index::Index>, StatusCode> {
        // One refresh at a time. Other requests await the async mutex without
        // blocking a runtime thread; briefly caching errors also prevents retry storms.
        let mut cache = self.cache.lock().await;
        if let Some(entry) = cache.as_ref().filter(|e| e.expires_at > Instant::now()) {
            return entry.result.clone();
        }

        let result = self.fetch().await.map_err(|error| {
            tracing::warn!(%error, "could not refresh radio catalog");
            match error {
                FetchError::Http(ref error) if error.is_timeout() => StatusCode::GATEWAY_TIMEOUT,
                _ => StatusCode::BAD_GATEWAY,
            }
        });
        let ttl = if result.is_ok() {
            CATALOG_TTL
        } else {
            FAILURE_TTL
        };
        *cache = Some(CachedCatalog {
            result: result.clone(),
            expires_at: Instant::now() + ttl,
        });
        result
    }

    async fn fetch(&self) -> Result<Arc<index::Index>, FetchError> {
        if let Some(root) = self.local.clone() {
            return tokio::task::spawn_blocking(move || {
                release::local(&root).map(index::Index::build).map(Arc::new)
            })
            .await
            .map_err(std::io::Error::other)?;
        }
        let collections_url = format!(
            "{}/collections.json",
            self.url.trim_end_matches("/catalog.json")
        );
        let (catalog, collections) = tokio::join!(
            self.fetch_asset(&self.url),
            self.fetch_asset(&collections_url)
        );
        let catalog = catalog?;
        tokio::task::spawn_blocking(move || {
            release::hosted(catalog, collections)
                .map(index::Index::build)
                .map(Arc::new)
        })
        .await
        .map_err(std::io::Error::other)?
    }

    async fn fetch_asset(&self, url: &str) -> Result<Vec<u8>, FetchError> {
        let mut response = self.http.get(url).send().await?;
        if !response.status().is_success() {
            return Err(FetchError::Status(response.status()));
        }
        if response
            .content_length()
            .is_some_and(|len| len > MAX_CATALOG_BYTES as u64)
        {
            return Err(FetchError::TooLarge);
        }

        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if chunk.len() > MAX_CATALOG_BYTES - body.len() {
                return Err(FetchError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }
}

pub(super) async fn get_artwork(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> ApiResult<Response> {
    let missing = || ApiError::not_found("RADIO_ARTWORK_NOT_FOUND", "radio artwork not found");
    let root = state.radio_catalog.local.clone().ok_or_else(missing)?;
    let data = tokio::task::spawn_blocking(move || release::artwork(&root, &name))
        .await
        .ok()
        .flatten()
        .ok_or_else(missing)?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        data,
    )
        .into_response())
}

pub(super) async fn get_stream(
    State(state): State<Arc<AppState>>,
    Path(trace): Path<String>,
) -> Response {
    let response = match Trace::parse(&trace).and_then(|key| state.radio_catalog.streams.facts(key))
    {
        Some(facts) => axum::Json(facts).into_response(),
        None => ApiError::not_found("RADIO_STREAM_NOT_FOUND", "radio stream is not active")
            .into_response(),
    };
    ([(header::CACHE_CONTROL, "no-store")], response).into_response()
}

#[derive(Deserialize)]
pub(super) struct RadioQuery {
    mime: String,
    q: Option<String>,
    c: Option<String>,
    trace: Option<String>,
}

impl RadioQuery {
    fn parse(self) -> ApiResult<(&'static str, Option<RadioTranscode>, Option<Trace>)> {
        let mime = stations::allowed_mime(&self.mime)
            .ok_or_else(|| ApiError::bad_request("a supported radio mime is required"))?;
        let transcode = match (self.q.as_deref(), self.c.as_deref()) {
            (None, None) => None,
            (Some(raw), Some(container)) if mime != "audio/wav" => {
                let quality = AudioQuality::parse(raw)
                    .filter(|q| q.as_str() == raw && q.is_opus())
                    .ok_or_else(|| {
                        ApiError::bad_request("radio q must be a lossy quality preset")
                    })?;
                let container = match container {
                    "ogg" => "ogg",
                    "webm" => "webm",
                    "mp4" => "mp4",
                    "adts" => "adts",
                    _ => return Err(ApiError::bad_request("invalid radio transcode container")),
                };
                Some(RadioTranscode { quality, container })
            }
            _ => {
                return Err(ApiError::bad_request(
                    "radio transcodes require both q and c and a non-WAV source mime",
                ));
            }
        };
        let trace = self
            .trace
            .as_deref()
            .map(|raw| {
                Trace::parse(raw).ok_or_else(|| ApiError::bad_request("trace must be a UUID"))
            })
            .transpose()?;
        Ok((mime, transcode, trace))
    }
}

pub(super) async fn media_radio(
    State(state): State<Arc<AppState>>,
    method: Method,
    Path(station_id): Path<String>,
    query: Result<Query<RadioQuery>, QueryRejection>,
) -> Response {
    let params = query
        .map_err(|_| ApiError::bad_request("a supported radio mime is required"))
        .and_then(|Query(q)| q.parse());
    let result = match params {
        Ok((mime, transcode, trace)) => tokio::time::timeout(
            RADIO_START_TIMEOUT,
            state
                .radio_catalog
                .serve_station(&station_id, method, mime, transcode, trace),
        )
        .await
        .unwrap_or_else(|_| Err(radio_start_timeout())),
        Err(e) => Err(e),
    };
    let mut response = result.unwrap_or_else(IntoResponse::into_response);
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn radio_hls_unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "RADIO_RELAY_UNAVAILABLE",
        "relaying HLS radio as AAC requires FFmpeg on the server",
        false,
    )
}

fn radio_start_timeout() -> ApiError {
    ApiError::new(
        StatusCode::GATEWAY_TIMEOUT,
        "RADIO_STREAM_TIMEOUT",
        "radio station startup timed out",
        true,
    )
}

fn catalog_error(status: StatusCode) -> ApiError {
    let (code, message) = if status == StatusCode::GATEWAY_TIMEOUT {
        ("RADIO_CATALOG_TIMEOUT", "radio catalog request timed out")
    } else {
        ("RADIO_CATALOG_UNAVAILABLE", "radio catalog is unavailable")
    };
    ApiError::new(status, code, message, true)
}

#[cfg(test)]
mod tests;
