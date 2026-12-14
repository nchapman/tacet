//! Discovery data is untrusted. Clients receive display metadata and an opaque
//! station ID, never playback URLs. Only a queue request can prepare a relay.
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Query, State, rejection::QueryRejection};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use super::browser::{self, Entry};
use super::stations::{Candidate, public_http_url};
use super::{ApiError, ApiResult, AppState, RadioCatalog};
use crate::library::Catalog;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::api) struct Params {
    query: Option<String>,
    lat: Option<f64>,
    lon: Option<f64>,
    radius_km: Option<u32>,
    country: Option<String>,
    region: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DisplayStation {
    id: String,
    name: String,
    country_code: String,
    region: String,
    language: String,
    tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lat: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lon: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    homepage: Option<String>,
    votes: u64,
    clicks: u64,
}

impl From<Entry> for DisplayStation {
    fn from(entry: Entry) -> Self {
        Self {
            id: format!("rb-{}", entry.uuid),
            name: entry.name,
            country_code: entry.country_code,
            region: entry.region,
            language: entry.language,
            tags: entry.tags,
            lat: entry.lat,
            lon: entry.lon,
            homepage: entry
                .homepage
                .as_deref()
                .and_then(public_http_url)
                .map(String::from),
            votes: entry.votes,
            clicks: entry.clicks,
        }
    }
}

#[derive(Serialize)]
struct Results {
    stations: Vec<DisplayStation>,
}

pub(super) fn uuid(id: &str) -> Option<&str> {
    id.strip_prefix("rb-")
        .filter(|s| browser::valid_uuid(s) && !s.bytes().any(|b| b.is_ascii_uppercase()))
}

pub(super) fn decode(id: &str, json: &str) -> Option<Entry> {
    let entry: Entry = serde_json::from_str(json).ok()?;
    (uuid(id)? == entry.uuid).then_some(entry)
}

pub(super) fn encode(entry: &Entry) -> ApiResult<String> {
    serde_json::to_string(entry)
        .map_err(|_| ApiError::internal("STORE_ERROR", "invalid directory record"))
}

fn directory_error(status: StatusCode) -> ApiError {
    if status == StatusCode::BAD_REQUEST {
        return invalid_query();
    }
    ApiError::new(
        status,
        "RADIO_DIRECTORY_UNAVAILABLE",
        "Radio Browser is unavailable. Try again shortly.",
        true,
    )
}

fn invalid_query() -> ApiError {
    ApiError::bad_request(
        "provide a search term, coordinates with radiusKm, or country and optional region",
    )
}

pub(in crate::api) async fn get(
    State(state): State<Arc<AppState>>,
    params: Result<Query<Params>, QueryRejection>,
) -> ApiResult<Response> {
    let Query(p) = params.map_err(|_| invalid_query())?;
    let radio = &state.radio_catalog;
    let rows = match (p.query, p.lat, p.lon, p.radius_km, p.country, p.region) {
        (Some(q), None, None, None, None, None)
            if (2..=120).contains(&q.trim().chars().count()) && q.len() <= 512 =>
        {
            radio.browser.search(q.trim()).await
        }
        (None, Some(lat), Some(lon), Some(radius @ 1..=250), None, None) => {
            radio.browser.nearby(lat, lon, radius).await
        }
        (None, None, None, None, Some(code), region) => {
            radio.browser.region(&code, region.as_deref()).await
        }
        _ => return Err(invalid_query()),
    }
    .map_err(directory_error)?;
    let stations = rows.into_iter().map(DisplayStation::from).collect();
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(Results { stations }),
    )
        .into_response())
}

// Search results can roll out of cache without invalidating a renderer's GET,
// a paused queue or a saved station. No locks are held during network I/O.
pub(super) struct Directory {
    catalog: Arc<Catalog>,
    prepared: Mutex<VecDeque<(String, Candidate)>>,
}

impl Directory {
    pub(super) fn new(catalog: Arc<Catalog>) -> Self {
        Self {
            catalog,
            prepared: Mutex::default(),
        }
    }

    pub(super) async fn saved(&self, uuid: &str) -> ApiResult<Option<Entry>> {
        let catalog = Arc::clone(&self.catalog);
        let id = format!("rb-{uuid}");
        tokio::task::spawn_blocking(move || {
            let raw = catalog.radio_directory_entry(&id)?;
            Ok(raw.and_then(|raw| decode(&id, &raw)))
        })
        .await
        .map_err(|_| ApiError::internal("STORE_ERROR", "radio library task failed"))?
    }

    pub(super) async fn bind(&self, id: &str, candidate: Candidate) {
        let mut prepared = self.prepared.lock().await;
        prepared.retain(|(key, value)| key != id || value.mime != candidate.mime);
        if prepared.len() >= 256 {
            prepared.pop_front();
        }
        prepared.push_back((id.to_owned(), candidate));
    }

    pub(super) async fn bound(&self, id: &str, mime: &str) -> ApiResult<Candidate> {
        self.prepared
            .lock()
            .await
            .iter()
            .rev()
            .find(|(key, value)| key == id && value.mime == mime)
            .map(|(_, value)| value.clone())
            .ok_or_else(|| {
                ApiError::not_found(
                    "RADIO_STATION_NOT_FOUND",
                    "station has not been prepared for playback",
                )
            })
    }
}

impl RadioCatalog {
    pub(super) async fn directory_entry(&self, uuid: &str) -> ApiResult<Entry> {
        if let Some(entry) = self.browser.recent(uuid).await {
            return Ok(entry);
        }
        let result = tokio::time::timeout(Duration::from_secs(4), self.browser.lookup(uuid))
            .await
            .unwrap_or(Err(StatusCode::GATEWAY_TIMEOUT));
        if let Ok(Some(entry)) = result {
            return Ok(entry);
        }
        if let Some(entry) = self.directory.saved(uuid).await? {
            return Ok(entry);
        }
        result.map_err(directory_error)?;
        Err(ApiError::not_found(
            "RADIO_STATION_NOT_FOUND",
            "radio station not found",
        ))
    }
}
