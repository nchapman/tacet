use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};

use super::{ApiError, ApiResult, AppState, catalog_error, directory, stations};
use crate::library::store::radio::{FavoriteChange, RadioLibrary, StationIndex};

pub(in crate::api) async fn get(State(state): State<Arc<AppState>>) -> ApiResult<Response> {
    Ok(response(snapshot(state, None).await?))
}

pub(in crate::api) async fn remove(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let library = snapshot(Arc::clone(&state), Some(FavoriteChange::Remove(id))).await?;
    state.manager.broadcast("radio.library.updated", &());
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
        state.manager.broadcast("radio.library.updated", &());
        return Ok(response(library));
    }
    // Even during an outage a repeat save is a successful no-op. Only new
    // favorites require a catalog match; never probe the station's streams.
    let loaded = state.radio_catalog.load().await;
    let change = loaded.is_ok().then(|| FavoriteChange::Save(id.clone()));
    let library = snapshot(Arc::clone(&state), change).await?;
    if !library.favorites.contains(&id) {
        loaded.map_err(catalog_error)?;
        return Err(not_found());
    }
    state.manager.broadcast("radio.library.updated", &());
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
    stations: Vec<directory::DisplayStation>,
}

fn response(mut library: RadioLibrary) -> Response {
    let stations = library
        .favorites
        .iter()
        .chain(&library.recent)
        .filter_map(|id| directory::decode(id, &library.directory_entries.remove(id)?))
        .map(Into::into)
        .collect();
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(LibraryResponse { library, stations }),
    )
        .into_response()
}

async fn snapshot(state: Arc<AppState>, change: Option<FavoriteChange>) -> ApiResult<RadioLibrary> {
    // Reads and removals are local even during a slow catalog refresh. Build the
    // identity index once per cached release, off the audio/request threads.
    let cache = &state.radio_catalog.cache;
    let cached = if matches!(change, Some(FavoriteChange::Save(_))) {
        Some(cache.lock().await)
    } else {
        cache.try_lock().ok()
    }
    .and_then(|cache| {
        let entry = cache.as_ref()?;
        Some((
            entry.result.as_ref().ok()?.clone(),
            Arc::clone(&entry.index),
        ))
    });
    tokio::task::spawn_blocking(move || {
        let empty = StationIndex::default();
        let index = cached.as_ref().map_or(&empty, |(body, index)| {
            index.get_or_init(|| station_index(body))
        });
        state.catalog.radio_library(index, change)
    })
    .await
    .map_err(|_| ApiError::internal("STORE_ERROR", "radio library task failed"))?
    .map_err(Into::into)
}

fn station_index(body: &[u8]) -> StationIndex {
    let mut index = StationIndex::default();
    if let Ok(catalog) = serde_json::from_slice::<serde_json::Value>(body) {
        for station in catalog["stations"].as_array().into_iter().flatten() {
            if let Some(id) = station["id"].as_str().filter(|id| valid_id(id)) {
                index.insert(id, stations::station_uuid(station));
                for uuid in stations::station_uuids(station) {
                    index.alias(id, uuid);
                }
            }
        }
    }
    index
}
