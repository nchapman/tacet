use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;

use crate::library::{
    LibraryError, PlaylistDetail, PlaylistTrackInput, SOURCE_QOBUZ, SyncedRemotePlaylist,
    SyncedRemotePlaylistItem, validate_playlist_description, validate_playlist_name,
};
use crate::qobuz::{Client as QobuzClient, QobuzError, QobuzSyncedPlaylistTrack};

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

fn broadcast_playlist_deleted(st: &AppState, playlist_id: &str) {
    st.manager.broadcast(
        "playlists.updated",
        &serde_json::json!({ "playlistId": playlist_id, "deleted": true }),
    );
}

fn parse_qobuz_playlist_id(playlist_id: &str) -> Option<i64> {
    playlist_id
        .strip_prefix("qobuz:")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&n| n > 0)
}

fn require_qobuz_connected(st: &AppState) -> ApiResult<&Arc<QobuzClient>> {
    let qb = st.qobuz.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "QOBUZ_UNAVAILABLE",
            "qobuz not configured",
            false,
        )
    })?;
    if !qb.is_connected() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "QOBUZ_OFFLINE",
            "qobuz is not connected",
            false,
        ));
    }
    Ok(qb)
}

fn check_editable(st: &AppState, playlist_id: &str) -> ApiResult<PlaylistDetail> {
    let detail = st
        .catalog
        .get_playlist(playlist_id)
        .map_err(map_playlist_err)?
        .ok_or_else(|| {
            ApiError::not_found(
                "PLAYLIST_NOT_FOUND",
                format!("playlist {playlist_id:?} not found"),
            )
        })?;
    if detail.summary.is_read_only {
        return Err(ApiError::bad_request("playlist is read-only"));
    }
    Ok(detail)
}

fn convert_qobuz_tracks(tracks: Vec<QobuzSyncedPlaylistTrack>) -> Vec<SyncedRemotePlaylistItem> {
    tracks
        .into_iter()
        .map(|t| SyncedRemotePlaylistItem {
            external_item_id: if t.playlist_track_id > 0 {
                t.playlist_track_id.to_string()
            } else {
                String::new()
            },
            track: t.track,
        })
        .collect()
}

pub async fn sync_qobuz_playlists_inner(st: &AppState) -> ApiResult<usize> {
    let _guard = st.qobuz_playlist_lock.lock().await;
    let qb = require_qobuz_connected(st)?;
    let start_gen = qb.auth_gen();
    let remote = qb.sync_user_playlists().await?;
    // Bail out without writing if user logged out or switched accounts mid-sync.
    if !qb.is_connected() || qb.auth_gen() != start_gen {
        return Ok(0);
    }
    let synced: Vec<SyncedRemotePlaylist> = remote
        .into_iter()
        .map(|pl| SyncedRemotePlaylist {
            external_id: pl.id.to_string(),
            name: pl.name,
            description: pl.description,
            artwork_url: pl.artwork_url,
            is_read_only: pl.is_read_only,
            created_at: pl.created_at,
            updated_at: pl.updated_at,
            items: convert_qobuz_tracks(pl.tracks),
        })
        .collect();
    let count = st
        .catalog
        .replace_remote_playlists(SOURCE_QOBUZ, &synced)
        .map_err(map_playlist_err)?;
    broadcast_playlists_updated(st, "");
    Ok(count)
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

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CopyPlaylistReq {
    name: Option<String>,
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

fn apply_provider_availability(st: &AppState, detail: &mut PlaylistDetail) {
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

pub async fn sync_playlists(State(st): State<Arc<AppState>>) -> ApiResult<Json<serde_json::Value>> {
    let synced = sync_qobuz_playlists_inner(&st).await?;
    let items = st.catalog.list_playlists().map_err(map_playlist_err)?;
    Ok(Json(serde_json::json!({
        "synced": synced,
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

pub async fn copy_playlist(
    State(st): State<Arc<AppState>>,
    Path(playlist_id): Path<String>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let req: CopyPlaylistReq = if body.is_empty() {
        CopyPlaylistReq::default()
    } else {
        parse_strict_json(&body)?
    };
    let mut detail = st
        .catalog
        .copy_playlist_to_local(&playlist_id, req.name.as_deref())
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
    let clean_name = req
        .name
        .as_deref()
        .map(validate_playlist_name)
        .transpose()
        .map_err(map_playlist_err)?;
    let clean_desc = req
        .description
        .as_deref()
        .map(validate_playlist_description)
        .transpose()
        .map_err(map_playlist_err)?;

    if let Some(qobuz_id) = parse_qobuz_playlist_id(&playlist_id) {
        let _guard = st.qobuz_playlist_lock.lock().await;
        let existing = check_editable(&st, &playlist_id)?;
        let qb = require_qobuz_connected(&st)?;
        let effective_name = clean_name
            .as_deref()
            .unwrap_or(existing.summary.name.as_str());
        qb.update_qobuz_playlist(qobuz_id, Some(effective_name), clean_desc.as_deref())
            .await?;
        let mut detail = st
            .catalog
            .update_playlist(&playlist_id, clean_name.as_deref(), clean_desc.as_deref())
            .map_err(map_playlist_err)?;
        apply_provider_availability(&st, &mut detail);
        broadcast_playlists_updated(&st, &playlist_id);
        return Ok(Json(serde_json::to_value(detail).unwrap_or_default()));
    }

    let mut detail = st
        .catalog
        .update_playlist(&playlist_id, clean_name.as_deref(), clean_desc.as_deref())
        .map_err(map_playlist_err)?;
    apply_provider_availability(&st, &mut detail);
    broadcast_playlists_updated(&st, &playlist_id);
    Ok(Json(serde_json::to_value(detail).unwrap_or_default()))
}

pub async fn delete_playlist(
    State(st): State<Arc<AppState>>,
    Path(playlist_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    if let Some(qobuz_id) = parse_qobuz_playlist_id(&playlist_id) {
        let _guard = st.qobuz_playlist_lock.lock().await;
        check_editable(&st, &playlist_id)?;
        let qb = require_qobuz_connected(&st)?;
        qb.delete_qobuz_playlist(qobuz_id).await?;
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
        broadcast_playlist_deleted(&st, &playlist_id);
        return Ok(Json(serde_json::json!({
            "removed": true,
            "id": playlist_id,
        })));
    }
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
    broadcast_playlist_deleted(&st, &playlist_id);
    Ok(Json(serde_json::json!({
        "removed": true,
        "id": playlist_id,
    })))
}

async fn resolve_qobuz_track_ids(
    st: &AppState,
    qb: &QobuzClient,
    inputs: &[PlaylistTrackInput],
) -> ApiResult<(Vec<i64>, usize)> {
    let mut ids = Vec::with_capacity(inputs.len());
    let mut unmatched = 0usize;
    for inp in inputs {
        let tid = inp.track_id.trim();
        if let Some(num) = tid
            .strip_prefix("qobuz:")
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|&n| n > 0)
        {
            ids.push(num);
            continue;
        }
        let live = st.catalog.track(tid);
        if let Some(ref tr) = live
            && tr.qobuz_track_id > 0
        {
            ids.push(tr.qobuz_track_id);
            continue;
        }
        let isrc = live
            .as_ref()
            .map(|t| t.isrc.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(inp.isrc.as_str());
        if let Some(qobuz_id) = st.catalog.find_qobuz_track_id_by_isrc(isrc) {
            ids.push(qobuz_id);
            continue;
        }
        let artist = live
            .as_ref()
            .map(|t| t.artist.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(inp.artist.as_str());
        let title = live
            .as_ref()
            .map(|t| t.title.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(inp.title.as_str());
        let album = live
            .as_ref()
            .map(|t| t.album.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(inp.album.as_str());
        let duration_sec = live
            .as_ref()
            .map(|t| t.duration_sec)
            .filter(|&d| d > 0)
            .unwrap_or(inp.duration_sec);
        match qb
            .match_track_id(artist, title, isrc, album, duration_sec)
            .await
        {
            Ok(Some(matched)) => ids.push(matched),
            Err(e @ QobuzError::Unauthenticated) | Err(e @ QobuzError::RateLimited) => {
                return Err(e.into());
            }
            Ok(None) | Err(_) => unmatched += 1,
        }
    }
    Ok((ids, unmatched))
}

pub async fn add_playlist_tracks(
    State(st): State<Arc<AppState>>,
    Path(playlist_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: AddPlaylistTracksReq = parse_strict_json(&body)?;
    let inputs = collect_track_inputs(req.track_ids, req.tracks)?;
    if inputs.is_empty() {
        return Err(ApiError::bad_request("tracks must not be empty"));
    }

    if let Some(qobuz_id) = parse_qobuz_playlist_id(&playlist_id) {
        let _guard = st.qobuz_playlist_lock.lock().await;
        let before = check_editable(&st, &playlist_id)?;
        let before_ids: HashSet<String> = before.items.iter().map(|i| i.id.clone()).collect();
        let qb = require_qobuz_connected(&st)?;
        let (qobuz_track_ids, unmatched) = resolve_qobuz_track_ids(&st, qb, &inputs).await?;
        if qobuz_track_ids.is_empty() {
            return Err(ApiError::bad_request(
                "none of the selected tracks could be matched on Qobuz",
            ));
        }
        let add_res = qb
            .add_qobuz_playlist_tracks(qobuz_id, &qobuz_track_ids, !req.allow_duplicates)
            .await;
        if let Err(err) = add_res {
            // Best-effort refresh in case an earlier chunk succeeded before a later chunk failed.
            if qobuz_track_ids.len() > 100
                && let Ok(fresh) = qb.get_qobuz_playlist_tracks(qobuz_id).await
            {
                let _ = st
                    .catalog
                    .replace_remote_playlist_items(&playlist_id, &convert_qobuz_tracks(fresh));
                broadcast_playlists_updated(&st, &playlist_id);
            }
            return Err(err.into());
        }
        let fresh = qb.get_qobuz_playlist_tracks(qobuz_id).await?;
        let mut detail = st
            .catalog
            .replace_remote_playlist_items(&playlist_id, &convert_qobuz_tracks(fresh))
            .map_err(map_playlist_err)?;
        apply_provider_availability(&st, &mut detail);
        let requested_tids: HashSet<String> = qobuz_track_ids
            .iter()
            .map(|n| format!("qobuz:{n}"))
            .collect();
        let added = detail
            .items
            .iter()
            .filter(|i| !before_ids.contains(&i.id) && requested_tids.contains(&i.track_id))
            .count();
        let skipped = qobuz_track_ids.len().saturating_sub(added);
        broadcast_playlists_updated(&st, &playlist_id);
        return Ok(Json(serde_json::json!({
            "playlist": detail,
            "added": added,
            "skipped": skipped,
            "unmatched": unmatched,
        })));
    }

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
    if let Some(qobuz_id) = parse_qobuz_playlist_id(&playlist_id) {
        let _guard = st.qobuz_playlist_lock.lock().await;
        check_editable(&st, &playlist_id)?;
        let qb = require_qobuz_connected(&st)?;
        let (ext_id, _) = st
            .catalog
            .get_playlist_item_external_id(&playlist_id, &item_id)
            .map_err(map_playlist_err)?
            .ok_or_else(|| ApiError::not_found("PLAYLIST_NOT_FOUND", "playlist item not found"))?;
        let ptid: i64 = ext_id.parse().map_err(|_| {
            ApiError::bad_request("missing Qobuz playlist track id; sync playlists first")
        })?;
        qb.delete_qobuz_playlist_tracks(qobuz_id, &[ptid]).await?;
        let mut detail = st
            .catalog
            .remove_playlist_item(&playlist_id, &item_id)
            .map_err(map_playlist_err)?;
        apply_provider_availability(&st, &mut detail);
        broadcast_playlists_updated(&st, &playlist_id);
        return Ok(Json(serde_json::to_value(detail).unwrap_or_default()));
    }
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
    if let Some(qobuz_id) = parse_qobuz_playlist_id(&playlist_id) {
        let _guard = st.qobuz_playlist_lock.lock().await;
        let existing = check_editable(&st, &playlist_id)?;
        let qb = require_qobuz_connected(&st)?;
        let (ext_id, from_pos_raw) = st
            .catalog
            .get_playlist_item_external_id(&playlist_id, &item_id)
            .map_err(map_playlist_err)?
            .ok_or_else(|| ApiError::not_found("PLAYLIST_NOT_FOUND", "playlist item not found"))?;
        let from_pos = from_pos_raw.max(0) as usize;
        let target = req.to_position.min(existing.items.len().saturating_sub(1));
        if target == from_pos {
            let mut detail = existing;
            apply_provider_availability(&st, &mut detail);
            return Ok(Json(serde_json::to_value(detail).unwrap_or_default()));
        }
        let ptid: i64 = ext_id.parse().map_err(|_| {
            ApiError::bad_request("missing Qobuz playlist track id; sync playlists first")
        })?;
        // Qobuz `insert_before` indexes the pre-removal list, so moving downward shifts by +1.
        let insert_before = if target > from_pos {
            target + 1
        } else {
            target
        };
        qb.move_qobuz_playlist_track(qobuz_id, ptid, insert_before)
            .await?;
        let mut detail = st
            .catalog
            .reorder_playlist_item(&playlist_id, &item_id, target)
            .map_err(map_playlist_err)?;
        apply_provider_availability(&st, &mut detail);
        broadcast_playlists_updated(&st, &playlist_id);
        return Ok(Json(serde_json::to_value(detail).unwrap_or_default()));
    }
    let mut detail = st
        .catalog
        .reorder_playlist_item(&playlist_id, &item_id, req.to_position)
        .map_err(map_playlist_err)?;
    apply_provider_availability(&st, &mut detail);
    broadcast_playlists_updated(&st, &playlist_id);
    Ok(Json(serde_json::to_value(detail).unwrap_or_default()))
}
