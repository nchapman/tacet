mod stations;

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State, rejection::QueryRejection};
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde::de::IgnoredAny;
use tokio::sync::Mutex;

use crate::library::Track;
use crate::media::{RadioRelayKind, radio_hls_available, relay_radio};
use crate::queue::{QueueError, check_radio_mime};
use crate::upnp::{DLNA_FEATURES_STREAMING, RendererInfo};

use super::AppState;
use super::errors::{ApiError, ApiResult};

const CATALOG_URL: &str =
    "https://github.com/nchapman/tacet-radio/releases/latest/download/catalog.json";
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CATALOG_BYTES: usize = 4 * 1024 * 1024;
const CATALOG_TTL: Duration = Duration::from_secs(60 * 60);
const FAILURE_TTL: Duration = Duration::from_secs(15);
const RADIO_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(3);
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

pub(super) struct RadioCatalog {
    http: reqwest::Client,
    url: String,
    cache: Mutex<Option<CachedCatalog>>,
    #[cfg(test)]
    test_relay: Option<TestRelay>,
    #[cfg(test)]
    test_hls_available: Option<bool>,
}

struct CachedCatalog {
    result: Result<Bytes, StatusCode>,
    expires_at: Instant,
}

// Validate the top-level shape without interpreting station data or reserializing it.
#[derive(Deserialize)]
struct CatalogShape {
    schema_version: u64,
    #[serde(rename = "generated_at")]
    _generated_at: String,
    #[serde(rename = "sources")]
    _sources: Vec<IgnoredAny>,
    #[serde(rename = "station_count")]
    _station_count: u64,
    #[serde(rename = "stations")]
    _stations: Vec<IgnoredAny>,
}

#[derive(Debug, thiserror::Error)]
enum FetchError {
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
    pub(super) fn new() -> Self {
        Self::with_client(
            reqwest::Client::builder()
                .https_only(true)
                .timeout(FETCH_TIMEOUT)
                .build()
                .expect("radio catalog HTTP client"),
            CATALOG_URL.to_owned(),
        )
    }

    fn with_client(http: reqwest::Client, url: String) -> Self {
        Self {
            http,
            url,
            cache: Mutex::new(None),
            #[cfg(test)]
            test_relay: None,
            #[cfg(test)]
            test_hls_available: None,
        }
    }

    fn hls_available(&self) -> bool {
        #[cfg(test)]
        if let Some(available) = self.test_hls_available {
            return available;
        }
        radio_hls_available()
    }

    pub(super) async fn queue_track(
        &self,
        station_id: &str,
        renderer: &RendererInfo,
    ) -> ApiResult<Track> {
        let mut station = self.resolve_station(station_id).await?;
        let mut needs_ffmpeg = false;
        for candidate in &station.candidates {
            if check_radio_mime(renderer, candidate.mime).is_err() {
                continue;
            }
            if matches!(candidate.kind, RadioRelayKind::Hls) && !self.hls_available() {
                needs_ffmpeg = true;
                continue;
            }
            station.track.mime = candidate.mime.into();
            return Ok(station.track);
        }
        if needs_ffmpeg {
            Err(radio_hls_unavailable())
        } else {
            Err(QueueError::CapabilityUnsupported(format!(
                "radio station {station_id:?} has no compatible stream for zone {:?}",
                renderer.name
            ))
            .into())
        }
    }

    async fn start_candidate(&self, candidate: &stations::Candidate) -> std::io::Result<Body> {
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
    ) -> ApiResult<Response> {
        let station = self.resolve_station(station_id).await?;
        let matching: Vec<_> = station
            .candidates
            .iter()
            .filter(|c| c.mime == mime)
            .collect();
        if matching.is_empty() {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "RADIO_STATION_UNSUPPORTED_STREAM",
                "radio station has no stream for the requested MIME",
                false,
            ));
        }
        // HLS is last in the ranking. Avoid probing for FFmpeg when a direct
        // candidate succeeds (including HEAD) and only require it for HLS.
        if matches!(matching[0].kind, RadioRelayKind::Hls) && !self.hls_available() {
            return Err(radio_hls_unavailable());
        }
        let stream = if method == Method::HEAD {
            // Preserve the unknown length of a live GET without opening the station.
            Body::from_stream(futures_util::stream::empty::<std::io::Result<Bytes>>())
        } else {
            let mut stream = None;
            let mut timed_out = false;
            for candidate in matching.into_iter().take(stations::MAX_CANDIDATES) {
                let attempt_timeout = if matches!(candidate.kind, RadioRelayKind::Hls) {
                    if !self.hls_available() {
                        break;
                    }
                    RADIO_HLS_ATTEMPT_TIMEOUT
                } else {
                    RADIO_ATTEMPT_TIMEOUT
                };
                match tokio::time::timeout(attempt_timeout, self.start_candidate(candidate)).await {
                    Ok(Ok(body)) => {
                        stream = Some(Body::from_stream(body.into_data_stream()));
                        break;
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
            stream.ok_or_else(|| {
                if timed_out {
                    radio_start_timeout()
                } else {
                    ApiError::new(
                        StatusCode::BAD_GATEWAY,
                        "RADIO_STREAM_UNAVAILABLE",
                        "could not start a stream for this radio station",
                        true,
                    )
                }
            })?
        };
        // Range and conditional headers are intentionally ignored: this is a fresh live stream.
        Ok((
            [
                (header::CONTENT_TYPE, mime),
                (header::ACCEPT_RANGES, "none"),
                (
                    header::HeaderName::from_static("transfermode.dlna.org"),
                    "Streaming",
                ),
                (
                    header::HeaderName::from_static("contentfeatures.dlna.org"),
                    DLNA_FEATURES_STREAMING,
                ),
            ],
            stream,
        )
            .into_response())
    }

    async fn load(&self) -> Result<Bytes, StatusCode> {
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

    async fn fetch(&self) -> Result<Bytes, FetchError> {
        let mut response = self.http.get(&self.url).send().await?;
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
        if body.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
            return Err(FetchError::NotObject);
        }
        let shape: CatalogShape = serde_json::from_slice(&body)?;
        if !matches!(shape.schema_version, 1 | 2) {
            return Err(FetchError::Version(shape.schema_version));
        }
        Ok(Bytes::from(body))
    }
}

pub(super) async fn get_catalog(State(state): State<Arc<AppState>>) -> ApiResult<Response> {
    let body = state.radio_catalog.load().await.map_err(catalog_error)?;
    Ok(([(header::CONTENT_TYPE, "application/json")], body).into_response())
}

#[derive(Deserialize)]
pub(super) struct RadioQuery {
    mime: String,
}

pub(super) async fn media_radio(
    State(state): State<Arc<AppState>>,
    method: Method,
    Path(station_id): Path<String>,
    query: Result<Query<RadioQuery>, QueryRejection>,
) -> Response {
    let mime = query
        .ok()
        .and_then(|Query(q)| stations::allowed_mime(&q.mime));
    let result = if let Some(mime) = mime {
        tokio::time::timeout(
            RADIO_START_TIMEOUT,
            state.radio_catalog.serve_station(&station_id, method, mime),
        )
        .await
        .unwrap_or_else(|_| Err(radio_start_timeout()))
    } else {
        Err(ApiError::bad_request("a supported radio mime is required"))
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
