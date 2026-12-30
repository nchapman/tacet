use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};

use super::{
    ApiError, ApiResult, AppState, catalog_error, directory,
    index::{Record, Station},
    stations,
};
use crate::library::store::radio::{FavoriteChange, RadioLibrary, StationIndex};

pub(in crate::api) async fn get(State(state): State<Arc<AppState>>) -> ApiResult<Response> {
    Ok(response(snapshot(state, None).await?))
}

pub(in crate::api) async fn remove(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let library = snapshot(Arc::clone(&state), Some(FavoriteChange::Remove(id))).await?;
    state
        .manager
        .broadcast("radio.library.updated", &serde_json::json!({}));
    Ok(response(library))
}

pub(in crate::api) async fn save(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let not_found = || ApiError::not_found("RADIO_STATION_NOT_FOUND", "radio station not found");
    if !valid_id(&id) {
        return Err(not_found());
    }
    if let Some(uuid) = directory::uuid(&id) {
        let record = state.radio_catalog.directory_entry(uuid).await?;
        if !record
            .urls
            .iter()
            .any(|url| stations::public_http_url(url).is_some())
        {
            return Err(not_found());
        }
        let change = FavoriteChange::SaveDirectory {
            uuid: uuid.to_owned(),
            id,
            entry: directory::encode(&record)?,
        };
        let library = snapshot(Arc::clone(&state), Some(change)).await?;
        state
            .manager
            .broadcast("radio.library.updated", &serde_json::json!({}));
        return Ok(response(library));
    }
    // Even during an outage a repeat save is a successful no-op. Only new
    // favorites require a catalog match; never probe the station's streams.
    let loaded = state.radio_catalog.load().await;
    let change = loaded.is_ok().then(|| FavoriteChange::Save(id.clone()));
    let library = snapshot(Arc::clone(&state), change).await?;
    if !library.library.favorites.contains(&id) {
        loaded.map_err(catalog_error)?;
        return Err(not_found());
    }
    state
        .manager
        .broadcast("radio.library.updated", &serde_json::json!({}));
    Ok(response(library))
}

fn valid_id(id: &str) -> bool {
    !matches!(id, "" | "." | "..") && id.trim() == id && !id.contains(['/', '\\'])
}

#[derive(serde::Serialize)]
struct LibraryResponse {
    #[serde(flatten)]
    library: RadioLibrary,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    stations: Vec<Station>,
}

fn response(data: LibraryResponse) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response()
}

async fn snapshot(
    state: Arc<AppState>,
    change: Option<FavoriteChange>,
) -> ApiResult<LibraryResponse> {
    // Reads and removals stay local even while the catalog is refreshing.
    let cache = &state.radio_catalog.cache;
    let cached = if matches!(change, Some(FavoriteChange::Save(_))) {
        Some(cache.lock().await)
    } else {
        cache.try_lock().ok()
    }
    .and_then(|cache| cache.as_ref()?.result.as_ref().ok().cloned());
    tokio::task::spawn_blocking(move || {
        let empty = StationIndex::default();
        let identities = cached.as_ref().map_or(&empty, |index| &index.identities);
        let library = state.catalog.radio_library(identities, change)?;
        let mut seen = std::collections::HashSet::new();
        let stations = library
            .favorites
            .iter()
            .chain(&library.recent)
            .filter_map(|id| {
                if let Some(station) = cached.as_ref().and_then(|index| index.station(id)) {
                    return seen.insert(station.id.clone()).then(|| station.clone());
                }
                let entry = directory::decode(id, library.directory_entries.get(id)?)?;
                seen.insert(id.clone())
                    .then(|| Record::directory(entry).station)
            })
            .collect();
        Ok(LibraryResponse { library, stations })
    })
    .await
    .map_err(|_| ApiError::internal("STORE_ERROR", "radio library task failed"))?
}
