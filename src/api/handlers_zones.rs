use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path, Query, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Deserializer, Serialize};
use tokio::sync::broadcast::error::RecvError;

use crate::library::{DeviceSettings, PREF_MANUAL_RENDERERS, PlayContext, Track};
use crate::linkplay;
use crate::player::{RegisterRequest, StateReport, UpdateRequest};
use crate::queue::{AudioQuality, Manager as QueueManager, PlaybackState, RepeatMode};
use crate::upnp::{self, Controller};

use super::AppState;
use super::errors::{ApiError, ApiResult, parse_strict_json};

// --- Zones & Discovery ---

pub async fn list_zones(State(st): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "zones": st.manager.list_zones() }))
}

pub async fn get_zone(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let snap = st.manager.zone_snapshot(&zone_id)?;
    Ok(Json(serde_json::to_value(snap).unwrap_or_default()))
}

pub async fn discover_zones(State(st): State<Arc<AppState>>) -> ApiResult<Json<serde_json::Value>> {
    let (upnp_res, cast_found, oh_found) = tokio::join!(
        upnp::discover(),
        crate::cast::discover_cast(Duration::from_secs(2)),
        crate::openhome::discover_openhome(Duration::from_secs(2)),
    );
    let found = upnp_res?;
    let total = found.len() + cast_found.len() + oh_found.len();

    // Register OpenHome before UPnP so dual-protocol devices resolve directly to OpenHome.
    for dev in oh_found {
        st.manager.register_renderer(dev);
    }
    for dev in found {
        st.manager.register_renderer(linkplay::wrap(dev));
    }
    let claimed_hosts: std::collections::HashSet<String> = st
        .manager
        .list_renderers_by_kind("upnp")
        .into_iter()
        .chain(st.manager.list_renderers_by_kind("openhome"))
        .filter(|r| !r.host.is_empty())
        .map(|r| r.host)
        .collect();
    for dev in cast_found {
        let host = dev.info().host;
        if host.is_empty() || !claimed_hosts.contains(&host) {
            st.manager.register_renderer(dev);
        }
    }
    Ok(Json(serde_json::json!({
        "discovered": total,
        "zones": st.manager.list_zones(),
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConnectZoneReq {
    url: String,
}

pub async fn connect_zone(
    State(st): State<Arc<AppState>>,
    connect: ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: ConnectZoneReq = parse_strict_json(&body)?;
    if req.url.trim().is_empty() {
        return Err(ApiError::bad_request("url is required"));
    }
    let ctrl: Arc<dyn upnp::Controller> =
        match crate::openhome::try_connect_by_url(&req.url).await? {
            Some(oh) => oh,
            None => linkplay::wrap(upnp::connect_by_url(&req.url).await?),
        };
    let info = ctrl.info();
    let loc = if info.location.is_empty() {
        req.url.trim().to_string()
    } else {
        info.location.clone()
    };
    // The saved-renderers list is host-only (see `list_saved_renderers`); this
    // route is reachable by any peer, so include it only for the host.
    let local = super::peer_is_local(connect.0.ip(), &headers);
    // POST /zones/connect sits outside the zone guard (the device id only exists
    // after the connection attempt), so apply the hidden rule here: a remote peer
    // connecting a hidden device gets 404 — no snapshot leak of name, queue, or
    // flags. Check BEFORE any mutation, so a denied connection neither re-registers
    // the renderer nor persists the URL into the host's manual-renderers list.
    // Resolving the identity directly (not via a live zone) also catches devices
    // hidden before a restart, whose settings row outlives the zone.
    connect_hidden_gate(&st.manager, &QueueManager::device_identity(&info), local)?;
    st.manager.register_renderer(ctrl);
    remember_manual_renderer(&st, &loc)?;
    let zone = st.manager.zone_snapshot(&info.id)?;
    let mut body = serde_json::json!({
        "zone": zone,
        "zones": st.manager.list_zones(),
    });
    if local {
        body["savedRenderers"] = serde_json::to_value(saved_renderers(&st)).unwrap_or_default();
    }
    Ok(Json(body))
}

/// A renderer the user added by URL. Always listed, whether or not it is currently
/// reachable, so a saved connection can be seen and removed even when the device
/// is offline (a dead URL never becomes a zone, so it has no row to delete).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedRenderer {
    url: String,
    /// Zone id when the renderer is connected right now, else None.
    zone_id: Option<String>,
}

fn saved_manual_urls(st: &AppState) -> Vec<String> {
    st.catalog
        .get_pref(PREF_MANUAL_RENDERERS)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
        .collect()
}

fn saved_renderers(st: &AppState) -> Vec<SavedRenderer> {
    // Match a saved URL to a live renderer by description location; the connect
    // handler normalises to `info.location` when the device advertises one.
    let live: Vec<(String, String)> = st
        .manager
        .list_renderers()
        .into_iter()
        .map(|i| (i.location, i.id))
        .collect();
    saved_manual_urls(st)
        .into_iter()
        .map(|url| {
            let zone_id = live
                .iter()
                .find(|(loc, _)| *loc == url)
                .map(|(_, id)| id.clone());
            SavedRenderer { url, zone_id }
        })
        .collect()
}

/// Host-only list of manually added renderers (see [`SavedRenderer`]).
pub async fn list_saved_renderers(
    State(st): State<Arc<AppState>>,
    connect: ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    if !super::peer_is_local(connect.0.ip(), &headers) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "DEVICE_FLAGS_LOCAL_ONLY",
            "saved renderers are listed only to the host machine".to_string(),
            false,
        ));
    }
    Ok(Json(
        serde_json::json!({ "savedRenderers": saved_renderers(&st) }),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForgetRendererReq {
    url: String,
}

/// Forget a manually added renderer by URL. Works whether or not the device is
/// currently reachable: the saved entry is dropped and, if it is connected, its
/// zone is removed too (which also unregisters the controller).
pub async fn forget_saved_renderer(
    State(st): State<Arc<AppState>>,
    connect: ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    if !super::peer_is_local(connect.0.ip(), &headers) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "DEVICE_FLAGS_LOCAL_ONLY",
            "saved renderers are managed only by the host machine".to_string(),
            false,
        ));
    }
    let req: ForgetRendererReq = parse_strict_json(&body)?;
    let url = req.url.trim().to_string();
    if url.is_empty() {
        return Err(ApiError::bad_request("url is required"));
    }
    // Resolve the live zone (if connected) before forgetting, so the zone can be
    // dropped too — otherwise it lingers until the next reconnect cycle.
    let live_zone = st
        .manager
        .list_renderers()
        .into_iter()
        .find(|i| i.location == url)
        .map(|i| i.id);
    if !forget_manual_renderer(&st, &url)? {
        return Err(ApiError::not_found(
            "RENDERER_NOT_FOUND",
            format!("no saved renderer with url {url:?}"),
        ));
    }
    // Drop the live zone so it disappears from every listing immediately; if the
    // device is still discoverable by SSDP it will come back on its own.
    if let Some(zone_id) = live_zone
        && st.manager.zone_snapshot(&zone_id).is_ok()
    {
        st.manager.remove_renderer(&zone_id);
    }
    Ok(Json(serde_json::json!({
        "forgot": url,
        "savedRenderers": saved_renderers(&st),
        "zones": st.manager.list_zones(),
    })))
}

pub async fn delete_zone(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let snap = st.manager.zone_snapshot(&zone_id)?;
    if snap.renderer.kind == "player" {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "PLAYER_MANAGED_ZONE",
            "remote player zones must be unregistered via DELETE /api/v2/players/{zoneId}",
            false,
        ));
    }
    if !snap.renderer.location.is_empty() {
        // Best-effort: a discovered (not manually added) zone simply has no entry.
        let _ = forget_manual_renderer(&st, &snap.renderer.location);
    }
    st.manager.remove_renderer(&zone_id);
    Ok(Json(serde_json::json!({
        "removed": true,
        "zoneId": zone_id,
    })))
}

/// Fixed icon picker set (server-valid keys). The web renders these via its icon lib.
pub const DEVICE_ICONS: &[&str] = &[
    "speaker", "tv", "desktop", "laptop", "phone", "cast", "home", "wifi", "group",
];

const MAX_DEVICE_NAME_LEN: usize = 64;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateDeviceRequest {
    pub hidden: Option<bool>,
    pub private: Option<bool>,
    /// `Some(Some(s))` set, `Some(None)` clear (fall back to derived), `None` leave.
    #[serde(default, deserialize_with = "null_clears")]
    pub name: Option<Option<String>>,
    #[serde(default, deserialize_with = "null_clears")]
    pub icon: Option<Option<String>>,
    #[serde(default, deserialize_with = "null_clears")]
    pub audio_quality: Option<Option<String>>,
}

// Serde otherwise treats both explicit null and a missing field as outer None,
// making the documented "null = clear" unreachable. Wrapping the inner Option
// in Some distinguishes an explicit null (clear) from an absent field (leave).
fn null_clears<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

/// Host-only gates for device-settings writes, evaluated before any mutation:
/// - `private` changes are host-only (the access-control boundary); a patch
///   bundling private with anything else is rejected whole (fail closed) rather
///   than half-applied — a remote peer that could flip it would defeat private
///   by simply un-privating a device first.
/// - visibility toggles on a PRIVATE device are host-only too: private devices
///   are host-managed end to end, and hiding one would deny control even to the
///   host, undermining what `private` protects.
fn device_flag_gates(
    req: &UpdateDeviceRequest,
    settings: &DeviceSettings,
    local: bool,
) -> Result<(), ApiError> {
    if req.private.is_some() && !local {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "DEVICE_FLAGS_LOCAL_ONLY",
            "private can only be changed from the host machine".to_string(),
            false,
        ));
    }
    if req.hidden.is_some() && settings.private && !local {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "DEVICE_FLAGS_LOCAL_ONLY",
            "this device is private; only the host machine can change its visibility".to_string(),
            false,
        ));
    }
    Ok(())
}

/// Update a device's management settings by stable device identity. All fields are
/// optional (partial update). Persists to `device_settings` and refreshes zone lists.
pub async fn update_device(
    State(st): State<Arc<AppState>>,
    connect: axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    Path(device_id): Path<String>,
    raw: Bytes,
) -> ApiResult<Json<DeviceSettings>> {
    if device_id.trim().is_empty() || device_id.len() > 128 {
        return Err(ApiError::bad_request("invalid device id"));
    }
    let req: UpdateDeviceRequest = parse_strict_json(&raw)?;
    let quality_changed = req.audio_quality.is_some();
    let local = super::peer_is_local(connect.0.ip(), &headers);

    // Settings writes are read-modify-write full-row upserts: serialize them so a
    // concurrent writer (a LAN name/quality PATCH, browser privacy seeding) can't
    // upsert a stale row and silently revert fields like `private` or `hidden`.
    // The lock spans read→gates→mutate→upsert and is released BEFORE the live
    // quality loop below, which takes per-zone locks (never nest the other way).
    let saved = {
        let _settings_guard = st.manager.settings_write_lock();

        // Current settings first: the gates below need to know whether the device is
        // already private/hidden, and the patch below needs the row to modify.
        let mut settings = st
            .manager
            .get_device_settings(&device_id)
            .unwrap_or_else(|| DeviceSettings::new(device_id.clone()));

        // `hidden` is NOT a control boundary for ordinary devices — it is a shared,
        // recoverable visibility toggle: hidden devices reject control for everyone
        // until unhidden, but hiding never changes who may command a non-private
        // device once visible — so it is LAN-writable list hygiene (hide from any
        // viewer, unhide from the recovery list).
        device_flag_gates(&req, &settings, local)?;

        // Hidden devices are unreachable to non-local peers everywhere else (the zone
        // guard 404s them); this endpoint sits outside that guard, so mirror it — with
        // one exception: the hide toggle itself is LAN-writable (for non-private
        // devices), so a remote peer may PATCH a hidden device only when `hidden` is
        // the SOLE field (the recovery list's Unhide action). Everything else about a
        // hidden device stays host-only, so remote peers still cannot mutate or probe
        // its settings by identity. The rule covers the transition too: any remote
        // request that sets `hidden` must carry nothing else, so hiding is always a
        // pure visibility toggle and can never bundle a mutation onto a row that is
        // becoming hidden.
        if !local && (settings.hidden || req.hidden.is_some()) {
            let hidden_only = req.hidden.is_some()
                && req.private.is_none()
                && req.name.is_none()
                && req.icon.is_none()
                && req.audio_quality.is_none();
            if !hidden_only {
                return Err(ApiError::not_found(
                    "DEVICE_NOT_FOUND",
                    format!("device {device_id:?} not found"),
                ));
            }
        }

        if let Some(hidden) = req.hidden {
            if hidden && let Some(name) = st.manager.live_device_names().remove(&device_id) {
                settings.last_known_name = Some(name);
            }
            settings.hidden = hidden;
        }
        if let Some(private) = req.private {
            settings.private = private;
        }
        if let Some(name) = req.name {
            settings.name = name.and_then(|n| {
                let t = n.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.chars().take(MAX_DEVICE_NAME_LEN).collect())
                }
            });
        }
        if let Some(icon) = req.icon {
            settings.icon = match icon {
                Some(key) => {
                    if DEVICE_ICONS.contains(&key.as_str()) {
                        Some(key)
                    } else {
                        return Err(ApiError::bad_request(format!(
                            "invalid icon; expected one of {DEVICE_ICONS:?}"
                        )));
                    }
                }
                None => None,
            };
        }
        if let Some(quality) = req.audio_quality {
            settings.audio_quality = match quality {
                Some(q) => {
                    if AudioQuality::parse(&q).is_some() {
                        Some(q)
                    } else {
                        return Err(ApiError::bad_request(format!("invalid quality {q:?}")));
                    }
                }
                None => None,
            };
        }

        st.manager.upsert_device_settings(&settings)?
    };
    // Apply a changed preferred quality to every live projection of this identity so
    // the panel behaves like the picker's PUT /zones/{id}/quality instead of only
    // taking effect on the device's next registration. Null clears the override,
    // reverting live zones to the default (Original), matching startup restore.
    // The direct zone routes are gated by hide/private, so the device endpoint must
    // apply the SAME rules here — otherwise a remote peer could drive a private or
    // hidden device's live state through the (LAN-writable) quality field.
    if quality_changed {
        let live_q = saved
            .audio_quality
            .as_deref()
            .and_then(AudioQuality::parse)
            .unwrap_or(AudioQuality::Original);
        for zone_id in st.manager.zones_for_identity(&device_id) {
            // Same hide/private rules as the router guard, but applied per-zone: a remote
            // peer must not drive a hidden/private device's live quality via this field.
            let owner = super::is_owner(&st, &zone_id, &headers, local);
            let controlled =
                super::access_for_zone(&st.manager, &zone_id, true, owner) == super::Access::Allow;
            if !controlled {
                continue;
            }
            if let Err(e) = st.manager.set_audio_quality(&zone_id, live_q).await {
                tracing::debug!(zone = %zone_id, error = %e, "live quality update skipped");
            }
        }
    }
    // Always re-emit the (visibility-filtered) zone list so open sessions pick up any
    // name/icon/private/hidden change, even when quality was also updated in the PATCH.
    st.manager.refresh_zones();
    if req.hidden.is_some() {
        st.groups.emit_updated();
    }
    Ok(Json(saved))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HiddenDevice {
    #[serde(flatten)]
    settings: DeviceSettings,
    display_name: String,
}

/// Hidden-device gate for `POST /zones/connect`: mirrors the zone guard's
/// "hidden means unreachable" rule for the one zone route the guard cannot cover
/// (the device id is only known after the connection attempt). Keyed by stable
/// device identity — not the zone id — so a device hidden before a restart
/// (settings row persisted, zone not yet re-registered) is still caught.
/// Non-local peers get 404 for a hidden device; the host is unaffected — it
/// manages hidden devices end to end and unhides via the recovery list.
pub(crate) fn connect_hidden_gate(
    mgr: &QueueManager,
    identity: &str,
    local: bool,
) -> Result<(), ApiError> {
    if !local && mgr.get_device_settings(identity).is_some_and(|s| s.hidden) {
        return Err(ApiError::not_found(
            "DEVICE_NOT_FOUND",
            format!("device {identity:?} not found"),
        ));
    }
    Ok(())
}

/// Recovery list of hidden devices so they can be un-hidden from the UI. Hidden
/// devices are deliberately absent from every zone listing, so without this the
/// only escape is a raw API call. LAN-readable like the rest of list hygiene:
/// hiding is LAN-writable (any peer can hide a device), so the set of hidden
/// devices is no longer a secret, and every viewer must be able to unhide what
/// they see here. Hidden PRIVATE devices are the exception — private devices are
/// host-managed end to end (their visibility toggle is host-only too), so those
/// rows are withheld from non-local peers: hiding a private device fully removes
/// it from every remote view, zone listings included.
pub async fn list_hidden_devices(
    State(st): State<Arc<AppState>>,
    connect: axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<HiddenDevice>>> {
    let local = super::peer_is_local(connect.0.ip(), &headers);
    let live = st.manager.live_device_names();
    Ok(Json(
        st.manager
            .list_hidden_device_settings()
            .into_iter()
            .filter(|s| local || !s.private)
            .map(|settings| {
                let derived = live.get(&settings.id).or(settings.last_known_name.as_ref());
                let display_name = crate::device_naming::effective_name(
                    settings.name.as_deref(),
                    derived.map_or("", String::as_str),
                    &settings.id,
                );
                HiddenDevice {
                    settings,
                    display_name,
                }
            })
            .collect(),
    ))
}

fn save_manual_urls(st: &AppState, urls: Vec<String>) -> ApiResult<()> {
    let enc = serde_json::to_string(&urls).map_err(|e| {
        ApiError::internal(
            "SERIALIZE_FAILED",
            format!("serialize saved renderers: {e}"),
        )
    })?;
    st.catalog
        .set_pref(PREF_MANUAL_RENDERERS, &enc)
        .map_err(|e| {
            ApiError::internal("PREF_WRITE_FAILED", format!("persist saved renderers: {e}"))
        })
}

fn remember_manual_renderer(st: &AppState, raw_url: &str) -> ApiResult<()> {
    let mut urls = saved_manual_urls(st);
    if urls.iter().any(|u| u == raw_url) {
        return Ok(());
    }
    urls.push(raw_url.to_string());
    if urls.len() > 16 {
        urls = urls[urls.len() - 16..].to_vec();
    }
    save_manual_urls(st, urls)
}

/// Remove `loc` from the saved list. Returns false (and persists nothing) when
/// it was not saved, so callers can report not-found instead of a hollow success.
fn forget_manual_renderer(st: &AppState, loc: &str) -> ApiResult<bool> {
    let mut urls = saved_manual_urls(st);
    let before = urls.len();
    urls.retain(|u| u != loc);
    if urls.len() == before {
        return Ok(false);
    }
    save_manual_urls(st, urls)?;
    Ok(true)
}

// --- Queue Management ---

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum QueueSource {
    Album {
        album_id: String,
    },
    Playlist {
        playlist_id: String,
    },
    QobuzPlaylist {
        playlist_id: i64,
        snapshot_revision: String,
    },
    Mix {
        mix_id: String,
    },
    Tracks {
        track_ids: Vec<String>,
    },
    Radio {
        station_id: String,
    },
}

impl QueueSource {
    fn context(&self, replacing: bool) -> Option<PlayContext> {
        match self {
            Self::Playlist { .. } | Self::QobuzPlaylist { .. } if replacing => {
                Some(PlayContext::Playlist)
            }
            // Mixes are seeded radio stations, not user-curated playlists.
            Self::Mix { .. } => Some(PlayContext::Radio),
            _ => None,
        }
    }

    fn playlist_id(&self) -> Option<String> {
        match self {
            Self::Playlist { playlist_id } => Some(playlist_id.trim().to_owned()),
            _ => None,
        }
    }
}

fn resolve_playlist_source(
    st: &AppState,
    playlist_id: &str,
    default_start: i32,
) -> ApiResult<(Vec<Track>, i32)> {
    let id = playlist_id.trim();
    if id.is_empty() {
        return Err(ApiError::bad_request("source.playlistId is required"));
    }
    let detail = st.catalog.get_playlist(id)?.ok_or_else(|| {
        ApiError::not_found("PLAYLIST_NOT_FOUND", format!("playlist {id:?} not found"))
    })?;
    let qobuz_connected = st.qobuz.as_ref().is_some_and(|q| q.is_connected());
    let tracks = detail.items.into_iter().map(|item| {
        if !item.available || (item.track_id.starts_with("qobuz:") && !qobuz_connected) {
            return None;
        }
        let track = if item.track.qobuz_track_id > 0
            && item.track.sample_rate == 0
            && let Some(cached) = st
                .qobuz
                .as_ref()
                .and_then(|q| q.cached_track(item.track.qobuz_track_id))
        {
            cached
        } else {
            item.track
        };
        Some(track)
    });
    playable_playlist_tracks(tracks, default_start)
}

// Keep a slot for every source row until the requested index has been translated.
fn playable_playlist_tracks(
    rows: impl ExactSizeIterator<Item = Option<Track>>,
    start_index: i32,
) -> ApiResult<(Vec<Track>, i32)> {
    let want_start = start_index.max(0) as usize;
    let mut out = Vec::with_capacity(rows.len());
    let mut adjusted_start = 0;
    for (idx, row) in rows.enumerate() {
        if let Some(track) = row {
            if idx < want_start {
                adjusted_start += 1;
            }
            out.push(track);
        }
    }
    if out.is_empty() {
        return Err(ApiError::bad_request("playlist has no playable tracks"));
    }
    let final_start = adjusted_start.min(out.len().saturating_sub(1)) as i32;
    Ok((out, final_start))
}

async fn resolve_mix_source(
    st: &AppState,
    mix_id: &str,
    start_index: i32,
) -> ApiResult<(Vec<Track>, i32)> {
    use crate::mixes::MixError;
    let id = mix_id.trim();
    if id.is_empty() {
        return Err(ApiError::bad_request("source.mixId is required"));
    }
    let unavailable = |msg| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "MIX_UNAVAILABLE",
            msg,
            true,
        )
    };
    let svc = st
        .mixes()
        .ok_or_else(|| unavailable("mixes unavailable".to_owned()))?;
    let detail = svc.detail(id, &st.radio()).await.map_err(|err| match err {
        MixError::NotFound(_) => {
            ApiError::not_found("MIX_NOT_FOUND", format!("mix {id:?} not found or expired"))
        }
        MixError::Empty => ApiError::bad_request(err.to_string()),
        MixError::Unavailable(_) => unavailable(err.to_string()),
    })?;
    playable_mix_tracks(
        &detail.tracks,
        start_index,
        st.qobuz.as_ref().is_some_and(|q| q.is_connected()),
    )
}

fn playable_mix_tracks(
    tracks: &[Track],
    start_index: i32,
    qobuz_connected: bool,
) -> ApiResult<(Vec<Track>, i32)> {
    // A preview can outlive the Qobuz session. Keep the index relative to the
    // original preview, moving forward over unavailable rows when possible.
    let mut start = 0;
    let mut playable = Vec::with_capacity(tracks.len());
    for (idx, track) in tracks.iter().enumerate() {
        if !track.available || (!qobuz_connected && track.id.starts_with("qobuz:")) {
            continue;
        }
        if idx < start_index.max(0) as usize {
            start += 1;
        }
        playable.push(track.clone());
    }
    if playable.is_empty() {
        return Err(ApiError::bad_request("mix has no playable tracks"));
    }
    let start = start.min(playable.len() - 1) as i32;
    Ok((playable, start))
}

async fn resolve_tracks(st: &AppState, track_ids: Vec<String>) -> ApiResult<Vec<Track>> {
    if track_ids.is_empty() {
        return Err(ApiError::bad_request("source.trackIds must not be empty"));
    }
    if track_ids.len() > 500 {
        return Err(ApiError::bad_request(
            "source.trackIds exceeds maximum of 500 tracks",
        ));
    }
    let mut out = Vec::with_capacity(track_ids.len());
    for raw in track_ids {
        let id = raw.trim();
        if let Some(tr) = st.catalog.track(id) {
            out.push(tr);
            continue;
        }
        if let Some(rest) = id.strip_prefix("qobuz:") {
            let qb = st.qobuz.as_ref().ok_or_else(|| {
                ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "QOBUZ_UNAVAILABLE",
                    "qobuz not configured",
                    false,
                )
            })?;
            let num: i64 = rest
                .parse()
                .map_err(|_| ApiError::bad_request(format!("invalid qobuz trackId {id:?}")))?;
            let tr = qb.resolve_track(num).await?;
            out.push(tr);
            continue;
        }
        return Err(ApiError::not_found(
            "TRACK_NOT_FOUND",
            format!("track {id:?} not found"),
        ));
    }
    Ok(out)
}

async fn resolve_source<'a>(
    st: &'a AppState,
    zone_id: &str,
    src: QueueSource,
    start_index: Option<i32>,
) -> ApiResult<(Vec<Track>, i32, Option<tokio::sync::MutexGuard<'a, ()>>)> {
    let generation = st.qobuz.as_ref().map(|q| q.auth_gen());
    let (tracks, start, mut guard) = resolve_source_inner(st, zone_id, src, start_index).await?;
    // Don't hold the account-transition lock while resolving potentially
    // large metadata reads. Fence only the final queue publication.
    if guard.is_none()
        && tracks
            .iter()
            .any(|t| t.source == crate::library::SOURCE_QOBUZ)
        && let Some(qb) = &st.qobuz
    {
        guard = Some(st.qobuz_playlist_lock.lock().await);
        if Some(qb.auth_gen()) != generation || !qb.is_connected() {
            return Err(crate::qobuz::types::QobuzError::Unauthenticated.into());
        }
    }
    Ok((tracks, start, guard))
}

async fn resolve_source_inner<'a>(
    st: &'a AppState,
    zone_id: &str,
    src: QueueSource,
    start_index: Option<i32>,
) -> ApiResult<(Vec<Track>, i32, Option<tokio::sync::MutexGuard<'a, ()>>)> {
    let default_start = start_index.unwrap_or(0);
    let (tracks, start) = match src {
        QueueSource::Album { album_id } => {
            let id = album_id.trim();
            if id.is_empty() {
                return Err(ApiError::bad_request("source.albumId is required"));
            }
            if let Some(alb) = st.catalog.album(id)
                && !alb.tracks.is_empty()
                && !alb.is_partial
            {
                return Ok((alb.tracks, default_start, None));
            }
            if id.starts_with("qobuz:") {
                let qb = st.qobuz.as_ref().ok_or_else(|| {
                    ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "QOBUZ_UNAVAILABLE",
                        "qobuz not configured",
                        false,
                    )
                })?;
                let alb = qb.read_album(id, true).await?;
                return Ok((alb.tracks, default_start, None));
            }
            let alb = st.catalog.album(id).ok_or_else(|| {
                ApiError::not_found("ALBUM_NOT_FOUND", format!("album {id:?} not found"))
            })?;
            Ok((alb.tracks, default_start))
        }
        QueueSource::Playlist { playlist_id } => {
            resolve_playlist_source(st, &playlist_id, default_start)
        }
        QueueSource::QobuzPlaylist {
            playlist_id,
            snapshot_revision,
        } => {
            let (_, tracks, guard) = super::handlers_playlists::confirmed_public_playlist(
                st,
                playlist_id,
                &snapshot_revision,
            )
            .await?;
            let (tracks, start) = playable_playlist_tracks(
                tracks.into_iter().map(|t| t.available.then_some(t)),
                default_start,
            )?;
            return Ok((tracks, start, Some(guard)));
        }
        QueueSource::Mix { mix_id } => resolve_mix_source(st, &mix_id, default_start).await,
        QueueSource::Radio { station_id } => {
            let (renderer, quality) = st.manager.zone_media_preferences(zone_id)?;
            let track = st
                .radio_catalog
                .queue_track(&station_id, &renderer, quality)
                .await?;
            Ok((vec![track], 0))
        }
        QueueSource::Tracks { track_ids } => {
            Ok((resolve_tracks(st, track_ids).await?, default_start))
        }
    }?;
    Ok((tracks, start, None))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReplaceQueueReq {
    source: QueueSource,
    #[serde(default)]
    start_index: i32,
}

pub async fn replace_queue(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: ReplaceQueueReq = parse_strict_json(&body)?;
    let playlist_id = req.source.playlist_id();
    let context = req.source.context(true);
    let (tracks, start_index, _playlist_guard) =
        resolve_source(&st, &zone_id, req.source, Some(req.start_index)).await?;
    let snap = st
        .manager
        .set_queue_with_context(&zone_id, tracks, start_index, true, context)
        .await?;
    if let Some(pid) = playlist_id.filter(|s| !s.is_empty()) {
        let _ = st.catalog.touch_playlist_played(&pid);
    }
    Ok(Json(serde_json::to_value(snap).unwrap_or_default()))
}

pub async fn clear_queue(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let snap = st.manager.clear(&zone_id).await?;
    Ok(Json(serde_json::to_value(snap).unwrap_or_default()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AddQueueItemsReq {
    source: QueueSource,
    #[serde(default)]
    position: String,
    #[serde(default)]
    autoplay: Option<bool>,
}

pub async fn add_queue_items(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: AddQueueItemsReq = parse_strict_json(&body)?;
    let pos = req.position.trim();
    if !pos.is_empty() && !pos.eq_ignore_ascii_case("end") && !pos.eq_ignore_ascii_case("next") {
        return Err(ApiError::bad_request(
            "position must be \"end\" or \"next\"",
        ));
    }
    let playlist_id = req.source.playlist_id();
    let context = req.source.context(false);
    let (tracks, _, _playlist_guard) = resolve_source(&st, &zone_id, req.source, None).await?;
    let autoplay = req.autoplay.unwrap_or(true);
    let snap = if pos.eq_ignore_ascii_case("next") {
        st.manager
            .play_next_with_context(&zone_id, tracks, autoplay, context)
            .await?
    } else {
        st.manager
            .enqueue_with_context(&zone_id, tracks, autoplay, context)
            .await?
    };
    if autoplay && let Some(pid) = playlist_id.filter(|s| !s.is_empty()) {
        let _ = st.catalog.touch_playlist_played(&pid);
    }
    Ok(Json(serde_json::to_value(snap).unwrap_or_default()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct JumpQueueReq {
    index: Option<usize>,
    item_id: Option<String>,
}

pub async fn jump_queue(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: JumpQueueReq = parse_strict_json(&body)?;
    let snap = if let Some(i) = req.index {
        st.manager.play_index(&zone_id, i).await?
    } else if let Some(item_id) = req.item_id {
        st.manager
            .play_item_by_id(&zone_id, &item_id)
            .await
            .map_err(|e| match e {
                crate::queue::QueueError::InvalidIndex => ApiError::new(
                    StatusCode::NOT_FOUND,
                    "QUEUE_ITEM_NOT_FOUND",
                    "queue item not found",
                    false,
                ),
                other => other.into(),
            })?
    } else {
        return Err(ApiError::bad_request("index or itemId is required"));
    };
    Ok(Json(serde_json::to_value(snap).unwrap_or_default()))
}

pub async fn remove_queue_item(
    State(st): State<Arc<AppState>>,
    Path((zone_id, item_id)): Path<(String, String)>,
) -> ApiResult<Json<serde_json::Value>> {
    let next = st
        .manager
        .remove_item_by_id(&zone_id, &item_id)
        .await
        .map_err(|e| match e {
            crate::queue::QueueError::InvalidIndex => ApiError::new(
                StatusCode::NOT_FOUND,
                "QUEUE_ITEM_NOT_FOUND",
                "queue item not found",
                false,
            ),
            other => other.into(),
        })?;
    Ok(Json(serde_json::to_value(next).unwrap_or_default()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MoveQueueItemReq {
    to_index: usize,
}

pub async fn move_queue_item(
    State(st): State<Arc<AppState>>,
    Path((zone_id, item_id)): Path<(String, String)>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: MoveQueueItemReq = parse_strict_json(&body)?;
    let next = st
        .manager
        .move_item_by_id(&zone_id, &item_id, req.to_index)
        .await
        .map_err(|e| match e {
            crate::queue::QueueError::InvalidIndex => ApiError::new(
                StatusCode::NOT_FOUND,
                "QUEUE_ITEM_NOT_FOUND",
                "queue item not found",
                false,
            ),
            other => other.into(),
        })?;
    Ok(Json(serde_json::to_value(next).unwrap_or_default()))
}

// --- Transport & Volume ---

pub async fn transport_play(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(
        serde_json::to_value(st.manager.play(&zone_id).await?).unwrap_or_default(),
    ))
}

pub async fn transport_pause(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(
        serde_json::to_value(st.manager.pause(&zone_id).await?).unwrap_or_default(),
    ))
}

pub async fn transport_stop(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(
        serde_json::to_value(st.manager.stop(&zone_id).await?).unwrap_or_default(),
    ))
}

pub async fn transport_next(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(
        serde_json::to_value(st.manager.next(&zone_id).await?).unwrap_or_default(),
    ))
}

pub async fn transport_prev(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(
        serde_json::to_value(st.manager.previous(&zone_id).await?).unwrap_or_default(),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SeekReq {
    position_sec: i32,
}

pub async fn transport_seek(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: SeekReq = parse_strict_json(&body)?;
    Ok(Json(
        serde_json::to_value(st.manager.seek(&zone_id, req.position_sec).await?)
            .unwrap_or_default(),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TransferZoneReq {
    to_zone_id: String,
}

/// Move playback from the path zone to another zone: the target starts the source's queue
/// at the source's position and the source stops only once the target is live.
pub async fn transfer_zone(
    State(st): State<Arc<AppState>>,
    connect: axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    Path(from_zone_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: TransferZoneReq = parse_strict_json(&body)?;
    let to_zone_id = req.to_zone_id.trim().to_string();
    if to_zone_id.is_empty() {
        return Err(ApiError::bad_request("toZoneId must not be empty"));
    }
    // The router-level guard only sees the source zone in the path; enforce the same
    // hidden/private rules on the body-supplied target so a remote peer cannot drive a
    // hidden or private device by transferring *into* it.
    let local = super::peer_is_local(connect.0.ip(), &headers);
    let owner = super::is_owner(&st, &to_zone_id, &headers, local);
    match super::access_for_zone(&st.manager, &to_zone_id, true, owner) {
        super::Access::Allow => {}
        super::Access::NotFound => {
            return Err(ApiError::not_found(
                "ZONE_NOT_FOUND",
                format!("zone {to_zone_id:?} not found"),
            ));
        }
        super::Access::Forbidden => {
            return Err(ApiError::zone_private());
        }
    }
    let (zone, source_stopped, source_moved_on) = st
        .manager
        .transfer_with_radio_probe(&from_zone_id, &to_zone_id, |id, mime| {
            st.radio_catalog.transfer_bitrate(id, mime)
        })
        .await?;
    Ok(Json(serde_json::json!({
        "zone": serde_json::to_value(&zone).unwrap_or_default(),
        "fromZoneId": from_zone_id,
        "toZoneId": to_zone_id,
        "sourceStopped": source_stopped,
        "sourceMovedOn": source_moved_on,
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct VolumeReq {
    volume: i32,
}

pub async fn set_volume(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: VolumeReq = parse_strict_json(&body)?;
    Ok(Json(
        serde_json::to_value(st.manager.set_volume(&zone_id, req.volume).await?)
            .unwrap_or_default(),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MuteReq {
    muted: bool,
}

pub async fn set_mute(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: MuteReq = parse_strict_json(&body)?;
    Ok(Json(
        serde_json::to_value(st.manager.set_mute(&zone_id, req.muted).await?).unwrap_or_default(),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QualityReq {
    quality: String,
}

pub async fn set_zone_quality(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: QualityReq = parse_strict_json(&body)?;
    let q = AudioQuality::parse(&req.quality)
        .ok_or_else(|| ApiError::bad_request(format!("invalid quality {:?}", req.quality)))?;
    let snap = st.manager.set_audio_quality(&zone_id, q).await?;
    Ok(Json(serde_json::to_value(snap).unwrap_or_default()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ShuffleReq {
    enabled: bool,
}

pub async fn set_zone_shuffle(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: ShuffleReq = parse_strict_json(&body)?;
    Ok(Json(
        serde_json::to_value(st.manager.set_shuffle(&zone_id, req.enabled).await?)
            .unwrap_or_default(),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RepeatReq {
    mode: String,
}

pub async fn set_zone_repeat(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: RepeatReq = parse_strict_json(&body)?;
    let mode = RepeatMode::parse(&req.mode)
        .ok_or_else(|| ApiError::bad_request(format!("invalid repeat mode {:?}", req.mode)))?;
    Ok(Json(
        serde_json::to_value(st.manager.set_repeat(&zone_id, mode).await?).unwrap_or_default(),
    ))
}

// --- Live SSE Events (/api/v2/events) ---

fn event_zone_filters(raw_q: Option<&str>) -> Vec<String> {
    raw_q
        .map(|qs| {
            url::form_urlencoded::parse(qs.as_bytes())
                .filter(|(k, v)| k == "zone" && !v.trim().is_empty())
                .map(|(_, v)| v.trim().to_string())
                .collect()
        })
        .unwrap_or_default()
}

pub async fn events_sse(State(st): State<Arc<AppState>>, RawQuery(raw_q): RawQuery) -> Response {
    let zone_filters = event_zone_filters(raw_q.as_deref());
    let rx = st.manager.subscribe();
    // Hidden devices must be "unreachable, not cosmetic": drop their per-zone events
    // at the SSE boundary so a hidden-but-still-playing device does not leak its
    // now-playing/volume/queue metadata to subscribers. list_zones already omits it
    // from the initial snapshot and zones.updated payloads.
    let mgr = st.manager.clone();

    // Build initial snapshot event matching OpenAPI SnapshotEvent
    let zones = if zone_filters.is_empty() {
        st.manager.list_zones()
    } else {
        st.manager
            .list_zones()
            .into_iter()
            .filter(|z| zone_filters.iter().any(|f| f == &z.zone_id))
            .collect()
    };
    let qobuz_status =
        st.qobuz
            .as_ref()
            .map(|q| q.status())
            .unwrap_or_else(|| crate::qobuz::Status {
                max_format_id: crate::qobuz::FORMAT_FLAC_192,
                max_quality: crate::qobuz::quality_label(crate::qobuz::FORMAT_FLAC_192).into(),
                ..Default::default()
            });
    let mut init_payload = serde_json::json!({
        "serverTime": chrono::Utc::now(),
        "zones": zones,
        "settings": st.current_settings(),
        "qobuz": qobuz_status,
        "library": st.catalog.status(),
        "enrichment": st.enrichment().map(|w| w.status()),
        "recommendations": st.recommend().map(|r| r.status()),
        "groups": st.groups.list(),
    });
    super::artwork::project(&mgr, &mut init_payload);
    let init_event = SseEvent::default()
        .retry(Duration::from_secs(3))
        .event("snapshot")
        .data(init_payload.to_string());

    let shutdown = st.shutdown.clone();
    let stream = futures_util::stream::once(async move { Ok::<_, Infallible>(init_event) }).chain(
        futures_util::stream::unfold(
            (rx, zone_filters, shutdown, mgr, false),
            |(mut rx, filters, shutdown, mgr, done)| async move {
                if done {
                    return None;
                }
                loop {
                    tokio::select! {
                        biased;
                        _ = shutdown.cancelled() => return None,
                        res = rx.recv() => match res {
                            Ok(ev) => {
                                if !ev.zone_id.is_empty() && mgr.is_zone_hidden(&ev.zone_id) {
                                    continue;
                                }
                                if !filters.is_empty()
                                    && !ev.zone_id.is_empty()
                                    && !filters.iter().any(|f| f == &ev.zone_id)
                                {
                                    continue;
                                }
                                let mut data = filter_sse_event_data(ev.data, &ev.event_type, &filters);
                                super::artwork::project(&mgr,&mut data);
                                let data_str = data.to_string();
                                let sse_ev = SseEvent::default()
                                    .id(ev.id.to_string())
                                    .event(ev.event_type)
                                    .data(data_str);
                                return Some((Ok(sse_ev), (rx, filters, shutdown, mgr, false)));
                            }
                            Err(RecvError::Lagged(_)) => {
                                let resync = SseEvent::default()
                                    .event("resync")
                                    .data(serde_json::json!({ "reason": "subscriber_lagged" }).to_string());
                                return Some((Ok(resync), (rx, filters, shutdown, mgr, true)));
                            }
                            Err(RecvError::Closed) => return None,
                        }
                    }
                }
            },
        ),
    );

    let mut resp = Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(20))
                .text("ping"),
        )
        .into_response();
    resp.headers_mut().insert(
        axum::http::HeaderName::from_static("x-accel-buffering"),
        axum::http::HeaderValue::from_static("no"),
    );
    resp
}

fn filter_sse_event_data(
    data: serde_json::Value,
    event_type: &str,
    filters: &[String],
) -> serde_json::Value {
    if !filters.is_empty()
        && event_type == "zones.updated"
        && let Some(arr) = data.get("zones").and_then(|v| v.as_array())
    {
        let kept: Vec<&serde_json::Value> = arr
            .iter()
            .filter(|z| {
                z.get("zoneId")
                    .and_then(|id| id.as_str())
                    .is_some_and(|id| filters.iter().any(|f| f == id))
            })
            .collect();
        serde_json::json!({ "zones": kept })
    } else {
        data
    }
}

use futures_util::StreamExt;

// --- Remote HTTP/SSE Players ---

const PLAYER_COOKIE_NAME: &str = "tacet_player_session";
const LEGACY_PLAYER_COOKIE_PATH: &str = "/api/v2/players";
const PLAYER_COOKIE_MAX_AGE_SECS: u64 = 86400 * 30;

fn player_cookie_path(zone_id: &str) -> String {
    // Match JavaScript encodeURIComponent (RFC 6265 cookie path matching is literal,
    // and browsers request /api/v2/players/player%3A<id>/commands).
    let mut encoded = String::with_capacity(zone_id.len() + 4);
    for b in zone_id.bytes() {
        let unreserved = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if unreserved {
            encoded.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{b:02X}");
        }
    }
    format!("{LEGACY_PLAYER_COOKIE_PATH}/{encoded}")
}

fn append_player_cookies(resp: &mut Response, zone_id: &str, token: Option<&str>) {
    // Always expire any pre-existing broad-path cookie from older builds so browsers
    // never send both a stale /api/v2/players cookie and a scoped zone cookie.
    let clear_legacy = format!(
        "{PLAYER_COOKIE_NAME}=; Path={LEGACY_PLAYER_COOKIE_PATH}; HttpOnly; SameSite=Lax; Max-Age=0"
    );
    if let Ok(hv) = HeaderValue::from_str(&clear_legacy) {
        resp.headers_mut().append(header::SET_COOKIE, hv);
    }
    let scoped_path = player_cookie_path(zone_id);
    let scoped = match token {
        Some(tok) => format!(
            "{PLAYER_COOKIE_NAME}={tok}; Path={scoped_path}; HttpOnly; SameSite=Lax; Max-Age={PLAYER_COOKIE_MAX_AGE_SECS}"
        ),
        None => {
            format!("{PLAYER_COOKIE_NAME}=; Path={scoped_path}; HttpOnly; SameSite=Lax; Max-Age=0")
        }
    };
    if let Ok(hv) = HeaderValue::from_str(&scoped) {
        resp.headers_mut().append(header::SET_COOKIE, hv);
    }
}

pub(crate) fn extract_player_token(headers: &HeaderMap, query: &HashMap<String, String>) -> String {
    if let Some(auth) = headers.get("authorization").and_then(|v| v.to_str().ok())
        && let Some((scheme, tok)) = auth.trim().split_once(' ')
        && scheme.eq_ignore_ascii_case("bearer")
    {
        return tok.trim().to_string();
    }
    if let Some(tok) = headers.get("x-player-token").and_then(|v| v.to_str().ok()) {
        return tok.trim().to_string();
    }
    if let Some(cookie_hdr) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
        for part in cookie_hdr.split(';') {
            if let Some((k, v)) = part.trim().split_once('=')
                && k.trim() == PLAYER_COOKIE_NAME
                && !v.trim().is_empty()
            {
                return v.trim().to_string();
            }
        }
    }
    query.get("token").cloned().unwrap_or_default()
}

pub async fn register_player(
    State(st): State<Arc<AppState>>,
    connect: axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> ApiResult<Response> {
    let mut req: RegisterRequest = parse_strict_json(&body)?;
    // `host` is `#[serde(skip)]` on RegisterRequest, so it is always server-derived here:
    // we record the peer address of the registration socket (never client-supplied, so it
    // can't be spoofed) and strip the ephemeral port. Behind a reverse proxy this is the
    // proxy's address, which is the honest best available information.
    req.host = connect.0.ip().to_string();
    // Resolve a machine-meaningful default name (server-owned, identical for all
    // viewers): desktop hostname (sent by the Tauri client) > UA-derived name.
    let host_hint = (!req.hostname.trim().is_empty()).then_some(req.hostname.as_str());
    let host_hint = host_hint.map(|h| h.chars().take(80).collect::<String>());
    let host_hint = host_hint.as_deref();
    req.name = crate::device_naming::derive_player_name(host_hint, &req.name, &req.player_id);
    let existing_token = extract_player_token(&headers, &q);
    let reg = st.players.register(req, &existing_token)?;
    let mut resp = Json(serde_json::to_value(&reg).unwrap_or_default()).into_response();
    append_player_cookies(&mut resp, &reg.zone_id, Some(&reg.token));
    Ok(resp)
}

pub async fn update_player(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: UpdateRequest = parse_strict_json(&body)?;
    let tok = extract_player_token(&headers, &q);
    let info = st.players.update(&zone_id, &tok, req)?;
    Ok(Json(serde_json::json!({
        "zoneId": zone_id,
        "renderer": info,
    })))
}

/// Detaches the player command stream when its SSE response ends, and pauses
/// the zone if that stream was the live owner (tab closed or refreshed).
struct PlayerDetachGuard {
    reg: Arc<crate::player::Registry>,
    rp: Arc<crate::player::RemotePlayer>,
    stream_id: u64,
    manager: Arc<crate::queue::Manager>,
    zone_id: String,
}

impl Drop for PlayerDetachGuard {
    fn drop(&mut self) {
        // Only the current stream's detach pauses the zone: a replaced
        // stream returns false and a fresh owner may already be attached.
        if self.reg.detach_stream(&self.rp, self.stream_id) {
            let mgr = Arc::clone(&self.manager);
            let zid = self.zone_id.clone();
            tokio::spawn(async move {
                mgr.player_stream_detached(&zid).await;
            });
        }
    }
}

/// SSE event stream for an attached command stream: emits one `replaced`
/// event when another tab takes over, otherwise relays commands until the
/// server shuts down. The guard is consumed by the stream and dropped on
/// completion, which detaches the stream.
fn player_command_events(
    handle: crate::player::CommandStream,
    guard: PlayerDetachGuard,
    shutdown: tokio_util::sync::CancellationToken,
) -> impl futures_util::Stream<Item = Result<axum::response::sse::Event, Infallible>> {
    futures_util::stream::unfold(
        (handle.commands, handle.replaced, guard, shutdown, false),
        |(mut cmds, mut replaced, guard, shutdown, done)| async move {
            if done {
                return None;
            }
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => None,
                _ = &mut replaced => {
                    let ev = SseEvent::default()
                        .event("replaced")
                        .data(serde_json::json!({ "reason": "player session taken over by another connection" }).to_string());
                    Some((Ok(ev), (cmds, replaced, guard, shutdown, true)))
                }
                cmd = cmds.recv() => {
                    let cmd = cmd?;
                    let data = serde_json::to_string(&cmd).unwrap_or_default();
                    let ev = SseEvent::default().id(cmd.id).event("command").data(data);
                    Some((Ok(ev), (cmds, replaced, guard, shutdown, false)))
                }
            }
        },
    )
}

/// One-line SSE response telling a newly attaching tab that another tab
/// already owns an actively playing engine, so this tab should stay a pure
/// controller instead of stealing the command stream and silencing the music.
fn viewer_stream_response(zone_id: &str) -> Response {
    let viewer = SseEvent::default()
        .event("viewer")
        .data(serde_json::json!({ "zoneId": zone_id }).to_string());
    let body = futures_util::stream::once(async move { Ok::<_, Infallible>(viewer) });
    let mut resp = Sse::new(body).into_response();
    resp.headers_mut().insert(
        axum::http::HeaderName::from_static("x-accel-buffering"),
        axum::http::HeaderValue::from_static("no"),
    );
    resp
}

/// An actively playing engine POSTs its state every few seconds; a stream that
/// stops proving liveness for this long is treated as dead (e.g. the client
/// connection dropped without the server noticing).
const OWNER_LIVENESS_MAX_AGE: Duration = Duration::from_secs(15);

/// True when a live engine stream is attached and its zone is actively
/// playing — i.e. an engine tab whose music must not be interrupted by a
/// newcomer.
fn has_playing_owner(st: &AppState, rp: &crate::player::RemotePlayer, zone_id: &str) -> bool {
    rp.has_live_stream(OWNER_LIVENESS_MAX_AGE)
        && st
            .manager
            .zone_snapshot(zone_id)
            .is_ok_and(|s| matches!(s.state, PlaybackState::Playing | PlaybackState::Buffering))
}

pub async fn player_commands_sse(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    if headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.eq_ignore_ascii_case("cross-site"))
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "CSRF_REJECTED",
            "cross-site player command stream blocked",
            false,
        ));
    }
    let tok = extract_player_token(&headers, &q);
    let rp = st.players.get(&zone_id, &tok)?;
    if has_playing_owner(&st, &rp, &zone_id) {
        return Ok(viewer_stream_response(&zone_id));
    }
    let stream_handle = rp.attach_stream();
    let stream_id = stream_handle.id;
    // A refreshed tab re-registers and attaches a fresh, empty engine while the
    // zone keeps its queue. Re-push the current track (paused) so transport
    // commands work; no-op for idle zones and zones without a current track.
    {
        let mgr = Arc::clone(&st.manager);
        let zid = zone_id.clone();
        tokio::spawn(async move {
            mgr.resync_player_controller(&zid).await;
        });
    }
    let guard = PlayerDetachGuard {
        reg: Arc::clone(&st.players),
        rp: Arc::clone(&rp),
        stream_id,
        manager: Arc::clone(&st.manager),
        zone_id: zone_id.clone(),
    };

    let zone_snap = st.manager.zone_snapshot(&zone_id).ok();
    let mut connected_payload = serde_json::json!({
        "zoneId": zone_id,
        "streamId": stream_id,
        "serverTime": chrono::Utc::now(),
    });
    if let Some(z) = zone_snap {
        connected_payload["zone"] = serde_json::to_value(z).unwrap_or_default();
        super::artwork::project(&st.manager, &mut connected_payload);
    }
    let connected = SseEvent::default()
        .retry(Duration::from_secs(3))
        .event("connected")
        .data(connected_payload.to_string());

    let cmd_stream = player_command_events(stream_handle, guard, st.shutdown.clone());

    let full =
        futures_util::stream::once(async move { Ok::<_, Infallible>(connected) }).chain(cmd_stream);
    let mut resp = Sse::new(full)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(20))
                .text("keepalive"),
        )
        .into_response();
    resp.headers_mut().insert(
        axum::http::HeaderName::from_static("x-accel-buffering"),
        axum::http::HeaderValue::from_static("no"),
    );
    Ok(resp)
}

pub async fn player_state(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let tok = extract_player_token(&headers, &q);
    let rp = st.players.get(&zone_id, &tok)?;
    let report: StateReport = parse_strict_json(&body)?;
    if !rp.report_state(report) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "STALE_PLAYER_STREAM",
            "player command stream is no longer active",
            false,
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn unregister_player(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let tok = extract_player_token(&headers, &q);
    st.players.unregister(&zone_id, &tok)?;
    let mut resp = Json(serde_json::json!({
        "unregistered": true,
        "zoneId": zone_id,
    }))
    .into_response();
    append_player_cookies(&mut resp, &zone_id, None);
    Ok(resp)
}

const MAX_EXTERNAL_ART_BYTES: usize = 4 * 1024 * 1024;

fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        Some("image/jpeg")
    } else if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        Some("image/png")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        Some("image/gif")
    } else {
        None
    }
}

type ArtEntry = (String, &'static str, Bytes, std::time::Instant);

/// Serve a fresh cache hit, else run `fetch`; on fetch failure fall back to the last good bytes
/// for the same URL (stale-while-error) so an unreachable/sleeping renderer doesn't break art.
/// Returns the response plus any freshly fetched bytes for the caller to cache.
async fn resolve_lan_art<F>(
    entry: Option<ArtEntry>,
    cache_ctrl: &str,
    ttl: Duration,
    fetch: F,
) -> (Response, Option<(&'static str, Bytes)>)
where
    F: std::future::Future<Output = Result<(&'static str, Bytes), StatusCode>>,
{
    if let Some((_, mime, bytes, fetched_at)) = &entry
        && fetched_at.elapsed() < ttl
    {
        return (art_response(mime, bytes.clone(), cache_ctrl), None);
    }
    match fetch.await {
        Ok((mime, bytes)) => (
            art_response(mime, bytes.clone(), cache_ctrl),
            Some((mime, bytes)),
        ),
        Err(status) => match entry {
            Some((_, mime, bytes, _)) => (art_response(mime, bytes, cache_ctrl), None),
            None => (status.into_response(), None),
        },
    }
}

fn art_response(mime: &'static str, bytes: Bytes, cache_ctrl: &str) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, bytes.len())
        .header(header::CACHE_CONTROL, cache_ctrl)
        .header("X-Content-Type-Options", "nosniff")
        .body(axum::body::Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Proxies self-signed LAN HTTPS cover art reported by a renderer (e.g. WiiM's
/// `https://192.168.x.x/data/lmp_cover_...jpeg`) so browsers can display external playback art.
/// The upstream URL is read exclusively from server-side `ZoneManager` state (never from user input)
/// and must resolve to the zone's own allowed LAN renderer IP.
pub async fn get_external_art(
    State(st): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some((raw_url, renderer_host)) = st.manager.external_artwork_target(&zone_id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(parsed) = url::Url::parse(&raw_url) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // `host` comes from Url::host_str(), which brackets IPv6 literals; strip them before parsing.
    let Ok(renderer_ip) = renderer_host
        .trim()
        .trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let url_ip = match parsed.host() {
        Some(url::Host::Ipv4(ip)) => Some(std::net::IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => Some(std::net::IpAddr::V6(ip)),
        _ => None,
    };
    let pinned_lan_ip = parsed.scheme() == "https"
        && url_ip.is_some_and(|ip| ip == renderer_ip && crate::upnp::is_allowed_renderer_ip(ip));
    if !pinned_lan_ip {
        return StatusCode::NOT_FOUND.into_response();
    }

    let cache_ctrl = match q.get("v").map(String::as_str) {
        Some(v) if !v.is_empty() => "public, max-age=300",
        _ => "no-store",
    };

    // Per-zone single-entry cache so AlbumArt, UltraBlurBackdrop, and multiple tabs share one fetch.
    type ArtCacheMap =
        std::sync::Mutex<HashMap<String, (String, &'static str, Bytes, std::time::Instant)>>;
    static LAN_ART_CACHE: std::sync::OnceLock<ArtCacheMap> = std::sync::OnceLock::new();
    let cache = LAN_ART_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let entry = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&zone_id)
        .cloned()
        .filter(|(cached_url, ..)| cached_url == &raw_url);

    static LAN_ART_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = LAN_ART_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .expect("build LAN external art reqwest client")
    });

    let fetch = async move {
        let mut resp = client
            .get(parsed)
            .send()
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        if !resp.status().is_success() {
            return Err(StatusCode::NOT_FOUND);
        }
        if resp
            .content_length()
            .is_some_and(|n| n > MAX_EXTERNAL_ART_BYTES as u64)
        {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        let mut bytes = Vec::with_capacity(
            resp.content_length()
                .map_or(0, |n| n.min(MAX_EXTERNAL_ART_BYTES as u64) as usize),
        );
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    if bytes.len().saturating_add(chunk.len()) > MAX_EXTERNAL_ART_BYTES {
                        return Err(StatusCode::PAYLOAD_TOO_LARGE);
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(_) => return Err(StatusCode::BAD_GATEWAY),
            }
        }
        let mime = sniff_image_mime(&bytes).ok_or(StatusCode::UNSUPPORTED_MEDIA_TYPE)?;
        Ok((mime, Bytes::from(bytes)))
    };
    let (resp, fresh) = resolve_lan_art(entry, cache_ctrl, Duration::from_secs(300), fetch).await;
    if let Some((mime, bytes)) = fresh {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= 32 && !guard.contains_key(&zone_id) {
            guard.clear();
        }
        guard.insert(zone_id, (raw_url, mime, bytes, std::time::Instant::now()));
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::{ArtEntry, resolve_lan_art};
    use axum::body::Bytes;
    use axum::http::StatusCode;
    use axum::response::Response;
    use std::time::Duration;

    #[test]
    fn mix_queue_source_adjusts_preview_index_and_rejects_empty() {
        use super::{Track, playable_mix_tracks};
        let tracks = ["qobuz:7", "local:a", "local:missing", "local:b"].map(|id| Track {
            id: id.into(),
            available: id != "local:missing",
            ..Default::default()
        });
        for (index, expected) in [(-1, 0), (1, 0), (2, 1), (3, 1), (99, 1)] {
            let (out, start) = playable_mix_tracks(&tracks, index, false).unwrap();
            assert_eq!(out.len(), 2);
            assert_eq!(start, expected);
        }
        assert_eq!(playable_mix_tracks(&tracks, 1, true).unwrap().1, 1);
        assert_eq!(
            playable_mix_tracks(&tracks[..1], 0, false)
                .unwrap_err()
                .status,
            StatusCode::BAD_REQUEST
        );
        assert!(playable_mix_tracks(&[], 0, true).is_err());
    }

    fn entry(url: &str, mime: &'static str, bytes: &[u8], age: Duration) -> ArtEntry {
        (
            url.into(),
            mime,
            Bytes::copy_from_slice(bytes),
            std::time::Instant::now().checked_sub(age).unwrap(),
        )
    }

    async fn body(resp: Response) -> Vec<u8> {
        axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    const TTL: Duration = Duration::from_secs(300);

    #[tokio::test]
    async fn fresh_cache_hit_is_served_without_fetching() {
        let e = entry(
            "https://h/a.jpg",
            "image/jpeg",
            b"old",
            Duration::from_secs(10),
        );
        // A *successful* fetch returning different bytes proves the fresh hit short-circuits:
        // if the TTL check were bypassed we'd serve (and cache) "new" instead of "old".
        let (resp, fresh) = resolve_lan_art(Some(e), "no-store", TTL, async {
            Ok(("image/png", Bytes::from_static(b"new")))
        })
        .await;
        assert!(fresh.is_none());
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body(resp).await, b"old");
    }

    #[tokio::test]
    async fn stale_entry_refetches_and_serves_new_bytes() {
        let e = entry(
            "https://h/a.jpg",
            "image/jpeg",
            b"old",
            Duration::from_secs(400),
        );
        let (resp, fresh) = resolve_lan_art(Some(e), "no-store", TTL, async {
            Ok(("image/png", Bytes::from_static(b"new")))
        })
        .await;
        assert!(fresh.is_some());
        assert_eq!(body(resp).await, b"new");
    }

    #[tokio::test]
    async fn stale_entry_serves_cached_bytes_when_refetch_fails() {
        let e = entry(
            "https://h/a.jpg",
            "image/jpeg",
            b"old",
            Duration::from_secs(400),
        );
        let (resp, fresh) = resolve_lan_art(Some(e), "no-store", TTL, async {
            Err::<(&'static str, Bytes), StatusCode>(StatusCode::BAD_GATEWAY)
        })
        .await;
        assert!(fresh.is_none());
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body(resp).await, b"old");
    }

    #[tokio::test]
    async fn cache_miss_propagates_fetch_error() {
        let (resp, fresh) = resolve_lan_art(None, "no-store", TTL, async {
            Err::<(&'static str, Bytes), StatusCode>(StatusCode::NOT_FOUND)
        })
        .await;
        assert!(fresh.is_none());
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn cache_miss_returns_fetched_bytes() {
        let (resp, fresh) = resolve_lan_art(None, "no-store", TTL, async {
            Ok(("image/png", Bytes::from_static(b"new")))
        })
        .await;
        assert!(fresh.is_some());
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body(resp).await, b"new");
    }
}
