use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;

use crate::library::{LibraryError, PlaylistTrackInput};

use super::AppState;
use super::errors::{ApiError, ApiResult, parse_strict_json};

fn map_playlist_err(err: LibraryError) -> ApiError {
    match err {
        LibraryError::NotFound => {
            ApiError::not_found("PLAYLIST_NOT_FOUND", "playlist or item not found")
        }
        LibraryError::InvalidArgument(msg) => ApiError::bad_request(msg),
        other => other.into(),
    }
}

fn broadcast_playlists_updated(st: &AppState, playlist_id: &str) {
    st.manager.broadcast(
        "playlists.updated",
        &serde_json::json!({ "playlistId": playlist_id }),
    );
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreatePlaylistReq {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    track_ids: Vec<String>,
    #[serde(default)]
    tracks: Vec<PlaylistTrackInput>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdatePlaylistReq {
    name: Option<String>,
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AddPlaylistTracksReq {
    #[serde(default)]
    track_ids: Vec<String>,
    #[serde(default)]
    tracks: Vec<PlaylistTrackInput>,
    #[serde(default)]
    allow_duplicates: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MovePlaylistTrackReq {
    to_position: usize,
}

fn collect_track_inputs(
    track_ids: Vec<String>,
    tracks: Vec<PlaylistTrackInput>,
) -> ApiResult<Vec<PlaylistTrackInput>> {
    if !tracks.is_empty() && !track_ids.is_empty() {
        return Err(ApiError::bad_request(
            "provide either tracks or trackIds, not both",
        ));
    }
    if !tracks.is_empty() {
        return Ok(tracks);
    }
    Ok(track_ids
        .into_iter()
        .map(|track_id| PlaylistTrackInput {
            track_id,
            ..Default::default()
        })
        .collect())
}

fn apply_provider_availability(st: &AppState, detail: &mut crate::library::PlaylistDetail) {
    let qobuz_connected = st.qobuz.as_ref().is_some_and(|q| q.is_connected());
    if !qobuz_connected {
        for item in &mut detail.items {
            if item.track_id.starts_with("qobuz:") {
                item.available = false;
            }
        }
    }
}

pub async fn list_playlists(State(st): State<Arc<AppState>>) -> ApiResult<Json<serde_json::Value>> {
    let items = st.catalog.list_playlists().map_err(map_playlist_err)?;
    Ok(Json(serde_json::json!({
        "playlists": items,
        "total": items.len(),
    })))
}

pub async fn get_playlist(
    State(st): State<Arc<AppState>>,
    Path(playlist_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut detail = st
        .catalog
        .get_playlist(&playlist_id)
        .map_err(map_playlist_err)?
        .ok_or_else(|| {
            ApiError::not_found(
                "PLAYLIST_NOT_FOUND",
                format!("playlist {playlist_id:?} not found"),
            )
        })?;
    apply_provider_availability(&st, &mut detail);
    Ok(Json(serde_json::to_value(detail).unwrap_or_default()))
}

pub async fn create_playlist(
    State(st): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let req: CreatePlaylistReq = parse_strict_json(&body)?;
    let inputs = collect_track_inputs(req.track_ids, req.tracks)?;
    let mut detail = st
        .catalog
        .create_playlist(&req.name, &req.description, &inputs)
        .map_err(map_playlist_err)?;
    apply_provider_availability(&st, &mut detail);
    broadcast_playlists_updated(&st, &detail.summary.id);
    Ok((
        StatusCode::CREATED,
        Json(serde_json::to_value(detail).unwrap_or_default()),
    ))
}

pub async fn update_playlist(
    State(st): State<Arc<AppState>>,
    Path(playlist_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: UpdatePlaylistReq = parse_strict_json(&body)?;
    if req.name.is_none() && req.description.is_none() {
        return Err(ApiError::bad_request(
            "name or description must be provided",
        ));
    }
    let mut detail = st
        .catalog
        .update_playlist(
            &playlist_id,
            req.name.as_deref(),
            req.description.as_deref(),
        )
        .map_err(map_playlist_err)?;
    apply_provider_availability(&st, &mut detail);
    broadcast_playlists_updated(&st, &playlist_id);
    Ok(Json(serde_json::to_value(detail).unwrap_or_default()))
}

pub async fn delete_playlist(
    State(st): State<Arc<AppState>>,
    Path(playlist_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let removed = st
        .catalog
        .delete_playlist(&playlist_id)
        .map_err(map_playlist_err)?;
    if !removed {
        return Err(ApiError::not_found(
            "PLAYLIST_NOT_FOUND",
            format!("playlist {playlist_id:?} not found"),
        ));
    }
    broadcast_playlists_updated(&st, &playlist_id);
    Ok(Json(serde_json::json!({
        "removed": true,
        "id": playlist_id,
    })))
}

pub async fn add_playlist_tracks(
    State(st): State<Arc<AppState>>,
    Path(playlist_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: AddPlaylistTracksReq = parse_strict_json(&body)?;
    let inputs = collect_track_inputs(req.track_ids, req.tracks)?;
    let (mut detail, added) = st
        .catalog
        .add_playlist_items(&playlist_id, &inputs, req.allow_duplicates)
        .map_err(map_playlist_err)?;
    apply_provider_availability(&st, &mut detail);
    if added > 0 {
        broadcast_playlists_updated(&st, &playlist_id);
    }
    Ok(Json(serde_json::json!({
        "playlist": detail,
        "added": added,
        "skipped": inputs.len().saturating_sub(added),
    })))
}

pub async fn remove_playlist_track(
    State(st): State<Arc<AppState>>,
    Path((playlist_id, item_id)): Path<(String, String)>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut detail = st
        .catalog
        .remove_playlist_item(&playlist_id, &item_id)
        .map_err(map_playlist_err)?;
    apply_provider_availability(&st, &mut detail);
    broadcast_playlists_updated(&st, &playlist_id);
    Ok(Json(serde_json::to_value(detail).unwrap_or_default()))
}

pub async fn move_playlist_track(
    State(st): State<Arc<AppState>>,
    Path((playlist_id, item_id)): Path<(String, String)>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: MovePlaylistTrackReq = parse_strict_json(&body)?;
    let mut detail = st
        .catalog
        .reorder_playlist_item(&playlist_id, &item_id, req.to_position)
        .map_err(map_playlist_err)?;
    apply_provider_availability(&st, &mut detail);
    broadcast_playlists_updated(&st, &playlist_id);
    Ok(Json(serde_json::to_value(detail).unwrap_or_default()))
}
