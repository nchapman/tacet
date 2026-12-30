use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;

use crate::library::{
    LibraryError, PlaylistDetail, PlaylistTrackInput, SOURCE_QOBUZ, SyncedRemotePlaylist,
    SyncedRemotePlaylistItem, Track, validate_playlist_description, validate_playlist_name,
};
use crate::qobuz::{Client as QobuzClient, QobuzError, QobuzSyncedPlaylistTrack};
use crate::radio::PlaylistSuggestScope;
use crate::radio::playlist::{PLAYLIST_SUGGEST_DEFAULT_LIMIT, PLAYLIST_SUGGEST_MAX_LIMIT};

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

fn playlist_changed() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "PLAYLIST_CHANGED",
        "playlist changed; reload and select again",
        false,
    )
}

/// Fetch outside the login/write lock, then hold it through the caller's commit.
pub(super) async fn confirmed_public_playlist<'a>(
    st: &'a AppState,
    playlist_id: i64,
    revision: &str,
) -> ApiResult<(
    crate::qobuz::QobuzPlaylistSummary,
    Vec<Track>,
    tokio::sync::MutexGuard<'a, ()>,
)> {
    if playlist_id <= 0 || revision.trim().is_empty() {
        return Err(ApiError::bad_request(
            "positive playlistId and snapshotRevision are required",
        ));
    }
    let qb = require_qobuz_connected(st)?;
    let generation = qb.auth_gen();
    let snapshot = qb.public_playlist(playlist_id, false).await?;
    let guard = st.qobuz_playlist_lock.lock().await;
    check_qobuz_auth_gen(qb, generation)?;
    if !qb.snapshot_current(&snapshot, generation) || revision != snapshot.revision {
        return Err(playlist_changed());
    }
    Ok((snapshot.meta.clone(), snapshot.tracks.clone(), guard))
}

fn track_to_input(t: &Track) -> PlaylistTrackInput {
    PlaylistTrackInput {
        track_id: t.id.clone(),
        title: t.title.clone(),
        artist: t.artist.clone(),
        album: t.album.clone(),
        album_id: t.album_id.clone(),
        duration_sec: t.duration_sec,
        artwork_url: t.artwork_url.clone(),
        isrc: t.isrc.clone(),
    }
}

/// GET /api/v2/qobuz/playlists/{id} — read-only view of a public Qobuz playlist.
pub async fn qobuz_playlist_detail(
    State(st): State<Arc<AppState>>,
    Path(raw_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let playlist_id = raw_id
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or_else(|| ApiError::bad_request("invalid playlist id"))?;
    let qb = require_qobuz_connected(&st)?;
    let generation = qb.auth_gen();
    let snapshot = qb.public_playlist(playlist_id, true).await?;
    let meta = &snapshot.meta;
    #[derive(serde::Serialize)]
    struct PublicPlaylistItem {
        #[serde(flatten)]
        track: PlaylistTrackInput,
        available: bool,
    }
    let items: Vec<_> = snapshot
        .tracks
        .iter()
        .map(|track| PublicPlaylistItem {
            track: track_to_input(track),
            available: track.available,
        })
        .collect();
    let response = serde_json::json!({
        "playlistId": meta.playlist_id,
        "snapshotRevision": snapshot.revision,
        "name": meta.name,
        "description": meta.description,
        "artworkUrl": meta.artwork_url,
        "trackCount": items.len(),
        "remote": true,
        "items": items,
    });
    check_qobuz_auth_gen(qb, generation)?;
    Ok(Json(response))
}

/// POST /api/v2/playlists/import-qobuz — save a public Qobuz playlist locally.
pub async fn import_qobuz_playlist(
    State(st): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<Json<PlaylistDetail>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        playlist_id: i64,
        snapshot_revision: String,
    }
    let body = parse_strict_json::<Body>(&body)?;
    let (meta, tracks, _guard) =
        confirmed_public_playlist(&st, body.playlist_id, &body.snapshot_revision).await?;
    if tracks.iter().any(|t| !t.available || t.qobuz_track_id <= 0) {
        return Err(ApiError::bad_request(
            "playlist contains unavailable tracks that cannot be imported",
        ));
    }
    let items: Vec<PlaylistTrackInput> = tracks.iter().map(track_to_input).collect();
    let external_id = body.playlist_id.to_string();
    let detail = st
        .catalog
        .import_remote_playlist(
            &external_id,
            &meta.name,
            &meta.description,
            &meta.artwork_url,
            &items,
        )
        .map_err(map_playlist_err)?;
    // The store returns an existing import or mirror without modifying it.
    // Never acknowledge a different order as the requested snapshot.
    if !detail
        .items
        .iter()
        .map(|i| &i.track_id)
        .eq(items.iter().map(|i| &i.track_id))
    {
        return Err(playlist_changed());
    }
    broadcast_playlists_updated(&st, &detail.summary.id);
    Ok(Json(detail))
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

fn check_qobuz_auth_gen(qb: &QobuzClient, start_gen: u64) -> ApiResult<()> {
    if !qb.is_connected() || qb.auth_gen() != start_gen {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "QOBUZ_OFFLINE",
            "qobuz session changed during playlist operation",
            false,
        ));
    }
    Ok(())
}

fn convert_qobuz_tracks(tracks: Vec<QobuzSyncedPlaylistTrack>) -> Vec<SyncedRemotePlaylistItem> {
    tracks
        .into_iter()
        .enumerate()
        .map(|(idx, t)| SyncedRemotePlaylistItem {
            external_item_id: if t.playlist_track_id > 0 {
                t.playlist_track_id.to_string()
            } else {
                // Non-empty synthetic key prevents repeated syncs from duplicating rows
                // if Qobuz ever omits `playlist_track_id`.
                format!("remote:{idx}:{}", t.track.id)
            },
            track: t.track,
        })
        .collect()
}

/// Minimum gap between remote playlist fetches triggered by the on-demand
/// endpoint. Library syncs always fetch; this only dampens screen visits.
const ON_DEMAND_SYNC_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_secs(300);

pub(super) async fn sync_qobuz_playlists_inner(st: &AppState, generation: u64) -> ApiResult<usize> {
    let _guard = st.qobuz_playlist_lock.lock().await;
    if require_qobuz_connected(st)?.auth_gen() != generation {
        return Err(crate::qobuz::QobuzError::Unauthenticated.into());
    }
    sync_qobuz_playlists_locked(st).await
}

/// Fetches and stores Qobuz playlists. The caller must hold `qobuz_playlist_lock`.
async fn sync_qobuz_playlists_locked(st: &AppState) -> ApiResult<usize> {
    // Record the attempt up front: on-demand visits stay dampened even when the
    // remote endpoint fails, so a flapping Qobuz can't turn every visit into a fetch.
    *st.last_playlist_sync
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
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
    #[serde(default)]
    sync_to_qobuz: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdatePlaylistReq {
    name: Option<String>,
    description: Option<String>,
    sync_to_qobuz: Option<bool>,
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
    #[serde(default)]
    sync_to_qobuz: bool,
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

struct TrackMatchHint<'a> {
    track_id: &'a str,
    artist: &'a str,
    title: &'a str,
    isrc: &'a str,
    album: &'a str,
    duration_sec: i32,
}

async fn resolve_one_qobuz_track_id(
    st: &AppState,
    qb: &QobuzClient,
    hint: TrackMatchHint<'_>,
) -> ApiResult<Option<i64>> {
    let tid = hint.track_id.trim();
    if let Some(num) = tid
        .strip_prefix("qobuz:")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&n| n > 0)
    {
        return Ok(Some(num));
    }
    let live = st.catalog.track(tid);
    if let Some(ref tr) = live
        && tr.qobuz_track_id > 0
    {
        return Ok(Some(tr.qobuz_track_id));
    }
    let isrc = live
        .as_ref()
        .map(|t| t.isrc.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(hint.isrc);
    if let Some(qobuz_id) = st.catalog.find_qobuz_track_id_by_isrc(isrc) {
        return Ok(Some(qobuz_id));
    }
    let artist = live
        .as_ref()
        .map(|t| t.artist.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(hint.artist);
    let title = live
        .as_ref()
        .map(|t| t.title.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(hint.title);
    let album = live
        .as_ref()
        .map(|t| t.album.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(hint.album);
    let duration_sec = live
        .as_ref()
        .map(|t| t.duration_sec)
        .filter(|&d| d > 0)
        .unwrap_or(hint.duration_sec);
    match qb
        .match_track_id(artist, title, isrc, album, duration_sec)
        .await
    {
        Ok(matched) => Ok(matched),
        Err(e @ QobuzError::Unauthenticated) | Err(e @ QobuzError::RateLimited) => Err(e.into()),
        Err(_) => Ok(None),
    }
}

/// Publish a local playlist to Qobuz in place: creates the Qobuz playlist, uploads all matched
/// tracks, and attaches Qobuz `playlist_track_id`s to matched items while keeping unmatched
/// local-only items intact (they surface with `notSynced: true`).
async fn publish_local_playlist_to_qobuz(
    st: &AppState,
    qb: &QobuzClient,
    playlist_id: &str,
    name_override: Option<&str>,
    desc_override: Option<&str>,
) -> ApiResult<PlaylistDetail> {
    let start_gen = qb.auth_gen();
    let detail = check_editable(st, playlist_id)?;
    let mut matched_pairs: Vec<(String, i64)> = Vec::new();
    for item in &detail.items {
        let resolved = resolve_one_qobuz_track_id(
            st,
            qb,
            TrackMatchHint {
                track_id: &item.track_id,
                artist: &item.track.artist,
                title: &item.track.title,
                isrc: &item.track.isrc,
                album: &item.track.album,
                duration_sec: item.track.duration_sec,
            },
        )
        .await?;
        if let Some(qtid) = resolved {
            matched_pairs.push((item.id.clone(), qtid));
        }
    }

    check_qobuz_auth_gen(qb, start_gen)?;
    let effective_name = name_override.unwrap_or(detail.summary.name.as_str());
    let effective_desc = desc_override.unwrap_or(detail.summary.description.as_str());
    let qobuz_id = qb
        .create_qobuz_playlist(effective_name, effective_desc)
        .await?;

    let publish_res: ApiResult<PlaylistDetail> = async {
        let mut links: Vec<(String, String)> = Vec::new();
        if !matched_pairs.is_empty() {
            let qtids: Vec<i64> = matched_pairs.iter().map(|(_, id)| *id).collect();
            qb.add_qobuz_playlist_tracks(qobuz_id, &qtids, false)
                .await?;
            let fresh = qb.get_qobuz_playlist_tracks(qobuz_id).await?;
            let mut by_qtid: HashMap<i64, VecDeque<String>> = HashMap::new();
            for t in fresh {
                if t.track.qobuz_track_id > 0 && t.playlist_track_id > 0 {
                    by_qtid
                        .entry(t.track.qobuz_track_id)
                        .or_default()
                        .push_back(t.playlist_track_id.to_string());
                }
            }
            for (item_id, qtid) in matched_pairs {
                if let Some(ext_id) = by_qtid.get_mut(&qtid).and_then(VecDeque::pop_front) {
                    links.push((item_id, ext_id));
                }
            }
        }
        check_qobuz_auth_gen(qb, start_gen)?;
        let mut linked = st
            .catalog
            .link_playlist_to_qobuz(playlist_id, qobuz_id, &links, name_override, desc_override)
            .map_err(map_playlist_err)?;
        apply_provider_availability(st, &mut linked);
        Ok(linked)
    }
    .await;

    if publish_res.is_err() {
        let _ = qb.delete_qobuz_playlist(qobuz_id).await;
    }
    publish_res
}

pub async fn list_playlists(State(st): State<Arc<AppState>>) -> ApiResult<Json<serde_json::Value>> {
    let items = st.catalog.list_playlists().map_err(map_playlist_err)?;
    Ok(Json(serde_json::json!({
        "playlists": items,
        "total": items.len(),
    })))
}

/// On-demand playlist sync for the playlist screen: fetches from Qobuz when the
/// last fetch is older than [`ON_DEMAND_SYNC_MIN_INTERVAL`], otherwise returns the
/// locally stored playlists. Remote failures degrade to local data with an
/// `error` field instead of failing the request.
pub async fn sync_playlists(State(st): State<Arc<AppState>>) -> ApiResult<Json<serde_json::Value>> {
    let _guard = st.qobuz_playlist_lock.lock().await;
    let fresh = st
        .last_playlist_sync
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some_and(|t| t.elapsed() < ON_DEMAND_SYNC_MIN_INTERVAL);
    // Re-check after acquiring the lock is implicit: concurrent callers queue here,
    // so the first syncer records the timestamp before later ones evaluate it.
    let result = if fresh {
        Ok(0)
    } else {
        sync_qobuz_playlists_locked(&st).await
    };
    let items = st.catalog.list_playlists().map_err(map_playlist_err)?;
    let (synced, error) = match result {
        Ok(n) => (n, serde_json::Value::Null),
        Err(e) => (0, serde_json::Value::String(e.message)),
    };
    Ok(Json(serde_json::json!({
        "synced": synced,
        "playlists": items,
        "total": items.len(),
        "error": error,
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
    if req.sync_to_qobuz {
        let _guard = st.qobuz_playlist_lock.lock().await;
        let qb = require_qobuz_connected(&st)?;
        let created = st
            .catalog
            .create_playlist(&req.name, &req.description, &inputs)
            .map_err(map_playlist_err)?;
        let detail =
            match publish_local_playlist_to_qobuz(&st, qb, &created.summary.id, None, None).await {
                Ok(d) => d,
                Err(e) => {
                    let _ = st.catalog.delete_playlist(&created.summary.id);
                    return Err(e);
                }
            };
        broadcast_playlists_updated(&st, &detail.summary.id);
        return Ok((
            StatusCode::CREATED,
            Json(serde_json::to_value(detail).unwrap_or_default()),
        ));
    }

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
    if req.sync_to_qobuz {
        let _guard = st.qobuz_playlist_lock.lock().await;
        let qb = require_qobuz_connected(&st)?;
        let copied = st
            .catalog
            .copy_playlist_to_local(&playlist_id, req.name.as_deref())
            .map_err(map_playlist_err)?;
        let detail =
            match publish_local_playlist_to_qobuz(&st, qb, &copied.summary.id, None, None).await {
                Ok(d) => d,
                Err(e) => {
                    let _ = st.catalog.delete_playlist(&copied.summary.id);
                    return Err(e);
                }
            };
        broadcast_playlists_updated(&st, &detail.summary.id);
        return Ok((
            StatusCode::CREATED,
            Json(serde_json::to_value(detail).unwrap_or_default()),
        ));
    }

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

async fn toggle_playlist_qobuz_sync(
    st: &AppState,
    playlist_id: &str,
    qobuz_info: Option<(i64, bool)>,
    want_sync: bool,
    clean_name: Option<&str>,
    clean_desc: Option<&str>,
) -> ApiResult<Option<PlaylistDetail>> {
    match (qobuz_info, want_sync) {
        (None, true) => {
            let qb = require_qobuz_connected(st)?;
            let detail =
                publish_local_playlist_to_qobuz(st, qb, playlist_id, clean_name, clean_desc)
                    .await?;
            broadcast_playlists_updated(st, playlist_id);
            Ok(Some(detail))
        }
        (Some((qobuz_id, is_ro)), false) => {
            if is_ro {
                return Err(ApiError::bad_request(
                    "playlist is read-only; duplicate it to make a local copy",
                ));
            }
            let qb = require_qobuz_connected(st)?;
            let start_gen = qb.auth_gen();
            qb.delete_qobuz_playlist(qobuz_id).await?;
            check_qobuz_auth_gen(qb, start_gen)?;
            let mut detail = st
                .catalog
                .unlink_playlist_from_qobuz(playlist_id, clean_name, clean_desc)
                .map_err(map_playlist_err)?;
            apply_provider_availability(st, &mut detail);
            broadcast_playlists_updated(st, playlist_id);
            Ok(Some(detail))
        }
        _ => Ok(None),
    }
}

pub async fn update_playlist(
    State(st): State<Arc<AppState>>,
    Path(playlist_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: UpdatePlaylistReq = parse_strict_json(&body)?;
    if req.name.is_none() && req.description.is_none() && req.sync_to_qobuz.is_none() {
        return Err(ApiError::bad_request(
            "name, description, or syncToQobuz must be provided",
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

    let _guard = st.qobuz_playlist_lock.lock().await;
    let qobuz_info = st
        .catalog
        .get_playlist_qobuz_id(&playlist_id)
        .map_err(map_playlist_err)?;

    if let Some(want_sync) = req.sync_to_qobuz
        && let Some(detail) = toggle_playlist_qobuz_sync(
            &st,
            &playlist_id,
            qobuz_info,
            want_sync,
            clean_name.as_deref(),
            clean_desc.as_deref(),
        )
        .await?
    {
        return Ok(Json(serde_json::to_value(detail).unwrap_or_default()));
    }

    if clean_name.is_none() && clean_desc.is_none() {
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
        return Ok(Json(serde_json::to_value(detail).unwrap_or_default()));
    }

    if let Some((qobuz_id, _)) = qobuz_info {
        let existing = check_editable(&st, &playlist_id)?;
        let qb = require_qobuz_connected(&st)?;
        let start_gen = qb.auth_gen();
        let effective_name = clean_name
            .as_deref()
            .unwrap_or(existing.summary.name.as_str());
        qb.update_qobuz_playlist(qobuz_id, Some(effective_name), clean_desc.as_deref())
            .await?;
        check_qobuz_auth_gen(qb, start_gen)?;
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
    let _guard = st.qobuz_playlist_lock.lock().await;
    let qobuz_info = st
        .catalog
        .get_playlist_qobuz_id(&playlist_id)
        .map_err(map_playlist_err)?;
    if let Some((qobuz_id, _)) = qobuz_info {
        check_editable(&st, &playlist_id)?;
        let qb = require_qobuz_connected(&st)?;
        let start_gen = qb.auth_gen();
        qb.delete_qobuz_playlist(qobuz_id).await?;
        check_qobuz_auth_gen(qb, start_gen)?;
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

#[expect(clippy::too_many_lines)]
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
    if inputs.iter().any(|inp| inp.track_id.trim().is_empty()) {
        return Err(ApiError::bad_request("trackId must not be empty"));
    }

    let _guard = st.qobuz_playlist_lock.lock().await;
    let qobuz_info = st
        .catalog
        .get_playlist_qobuz_id(&playlist_id)
        .map_err(map_playlist_err)?;

    if let Some((qobuz_id, _)) = qobuz_info {
        let before = check_editable(&st, &playlist_id)?;
        let before_ext_ids = st
            .catalog
            .get_playlist_synced_external_ids(&playlist_id)
            .map_err(map_playlist_err)?;
        let qb = require_qobuz_connected(&st)?;
        let start_gen = qb.auth_gen();

        let mut qobuz_track_ids = Vec::new();
        let mut local_only_inputs = Vec::new();
        for inp in &inputs {
            let resolved = resolve_one_qobuz_track_id(
                &st,
                qb,
                TrackMatchHint {
                    track_id: &inp.track_id,
                    artist: &inp.artist,
                    title: &inp.title,
                    isrc: &inp.isrc,
                    album: &inp.album,
                    duration_sec: inp.duration_sec,
                },
            )
            .await?;
            if let Some(qtid) = resolved {
                qobuz_track_ids.push(qtid);
            } else {
                local_only_inputs.push(inp.clone());
            }
        }

        let mut detail = before;
        let mut synced_added = 0usize;
        if !qobuz_track_ids.is_empty() {
            check_qobuz_auth_gen(qb, start_gen)?;
            let add_res = qb
                .add_qobuz_playlist_tracks(qobuz_id, &qobuz_track_ids, !req.allow_duplicates)
                .await;
            if let Err(err) = add_res {
                if qobuz_track_ids.len() > 100
                    && check_qobuz_auth_gen(qb, start_gen).is_ok()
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
            check_qobuz_auth_gen(qb, start_gen)?;
            detail = st
                .catalog
                .replace_remote_playlist_items(&playlist_id, &convert_qobuz_tracks(fresh))
                .map_err(map_playlist_err)?;
            let after_ext_ids = st
                .catalog
                .get_playlist_synced_external_ids(&playlist_id)
                .map_err(map_playlist_err)?;
            synced_added = after_ext_ids.difference(&before_ext_ids).count();
        }

        // Unmatched local-only tracks are kept cleanly in Tacet with `notSynced: true`.
        let mut local_only_added = 0usize;
        if !local_only_inputs.is_empty() {
            let (updated, added_n) = st
                .catalog
                .add_playlist_items(&playlist_id, &local_only_inputs, req.allow_duplicates)
                .map_err(map_playlist_err)?;
            detail = updated;
            local_only_added = added_n;
        }

        apply_provider_availability(&st, &mut detail);
        let added = synced_added + local_only_added;
        let skipped = inputs.len().saturating_sub(added);
        if added > 0 {
            broadcast_playlists_updated(&st, &playlist_id);
        }
        return Ok(Json(serde_json::json!({
            "playlist": detail,
            "added": added,
            "skipped": skipped,
            "localOnly": local_only_added,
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
    let _guard = st.qobuz_playlist_lock.lock().await;
    let qobuz_info = st
        .catalog
        .get_playlist_qobuz_id(&playlist_id)
        .map_err(map_playlist_err)?;
    if let Some((qobuz_id, _)) = qobuz_info {
        check_editable(&st, &playlist_id)?;
        let (ext_id, _) = st
            .catalog
            .get_playlist_item_external_id(&playlist_id, &item_id)
            .map_err(map_playlist_err)?
            .ok_or_else(|| ApiError::not_found("PLAYLIST_NOT_FOUND", "playlist item not found"))?;
        if let Ok(ptid) = ext_id.parse::<i64>()
            && ptid > 0
        {
            let qb = require_qobuz_connected(&st)?;
            let start_gen = qb.auth_gen();
            qb.delete_qobuz_playlist_tracks(qobuz_id, &[ptid]).await?;
            check_qobuz_auth_gen(qb, start_gen)?;
        }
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
    let _guard = st.qobuz_playlist_lock.lock().await;
    let qobuz_info = st
        .catalog
        .get_playlist_qobuz_id(&playlist_id)
        .map_err(map_playlist_err)?;
    if let Some((qobuz_id, _)) = qobuz_info {
        check_editable(&st, &playlist_id)?;
        if let Some((ptid, insert_before)) = st
            .catalog
            .compute_qobuz_move(&playlist_id, &item_id, req.to_position)
            .map_err(map_playlist_err)?
        {
            let qb = require_qobuz_connected(&st)?;
            let start_gen = qb.auth_gen();
            qb.move_qobuz_playlist_track(qobuz_id, ptid, insert_before)
                .await?;
            check_qobuz_auth_gen(qb, start_gen)?;
        }
    }
    let mut detail = st
        .catalog
        .reorder_playlist_item(&playlist_id, &item_id, req.to_position)
        .map_err(map_playlist_err)?;
    apply_provider_availability(&st, &mut detail);
    broadcast_playlists_updated(&st, &playlist_id);
    Ok(Json(serde_json::to_value(detail).unwrap_or_default()))
}

fn resolve_item_tracks(catalog: &crate::library::Catalog, detail: &PlaylistDetail) -> Vec<Track> {
    detail
        .items
        .iter()
        .map(|item| {
            if let Some(live) = catalog.track(&item.track_id) {
                return live;
            }
            let mut tr = item.track.clone();
            if tr.qobuz_track_id == 0
                && let Some(num) = tr
                    .id
                    .strip_prefix("qobuz:")
                    .and_then(|s| s.parse::<i64>().ok())
                    .filter(|&n| n > 0)
            {
                tr.qobuz_track_id = num;
            }
            tr
        })
        .collect()
}

pub async fn playlist_suggestions(
    State(st): State<Arc<AppState>>,
    Path(playlist_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    let (limit, _) = super::handlers_library::parse_page(
        &q,
        PLAYLIST_SUGGEST_DEFAULT_LIMIT as i32,
        PLAYLIST_SUGGEST_MAX_LIMIT as i32,
    )?;
    let scope = match q.get("scope").map(|s| s.trim()).filter(|s| !s.is_empty()) {
        None | Some("all") => PlaylistSuggestScope::All,
        Some("local") => PlaylistSuggestScope::Local,
        Some("qobuz") => PlaylistSuggestScope::Qobuz,
        Some(_) => {
            return Err(ApiError::bad_request(
                "scope must be 'all', 'local', or 'qobuz'",
            ));
        }
    };
    let extra_exclude_ids: Vec<String> = q
        .get("exclude")
        .map(String::as_str)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(200)
        .map(ToString::to_string)
        .collect();
    let session =
        super::handlers_radio::RadioSession::capture(&st, scope == PlaylistSuggestScope::Local);
    let cat = Arc::clone(&st.catalog);
    let pid = playlist_id.clone();
    let tracks =
        tokio::task::spawn_blocking(move || -> Result<Option<Vec<Track>>, LibraryError> {
            let Some(detail) = cat.get_playlist(&pid)? else {
                return Ok(None);
            };
            Ok(Some(resolve_item_tracks(&cat, &detail)))
        })
        .await
        .map_err(|e| {
            ApiError::internal(
                "INTERNAL_ERROR",
                format!("playlist suggestions task failed: {e}"),
            )
        })?
        .map_err(map_playlist_err)?
        .ok_or_else(|| {
            ApiError::not_found(
                "PLAYLIST_NOT_FOUND",
                format!("playlist {playlist_id:?} not found"),
            )
        })?;
    let radio = st.radio.read().unwrap_or_else(|e| e.into_inner()).clone();
    let suggestions = radio
        .suggest_for_playlist(&tracks, limit as usize, scope, &extra_exclude_ids)
        .await;
    session.check(&st, &suggestions.tracks)?;
    Ok(Json(serde_json::to_value(suggestions).unwrap_or_default()))
}
