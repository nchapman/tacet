mod stations;

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde::de::IgnoredAny;
use tokio::sync::Mutex;

use super::AppState;
use super::errors::{ApiError, ApiResult};

const CATALOG_URL: &str =
    "https://github.com/nchapman/tacet-radio/releases/latest/download/catalog.json";
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CATALOG_BYTES: usize = 4 * 1024 * 1024;
const CATALOG_TTL: Duration = Duration::from_secs(60 * 60);
const FAILURE_TTL: Duration = Duration::from_secs(15);

pub(super) struct RadioCatalog {
    http: reqwest::Client,
    url: String,
    cache: Mutex<Option<CachedCatalog>>,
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
        }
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
