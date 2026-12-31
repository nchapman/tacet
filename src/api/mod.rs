mod artwork;
pub mod errors;
pub mod handlers_groups;
mod handlers_home;
pub mod handlers_library;
pub mod handlers_playlists;
pub mod handlers_radio;
pub mod handlers_search;
mod handlers_suggestions;
pub mod handlers_zones;
mod history_art;
mod radio_catalog;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use axum::Json;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::connect_info::ConnectInfo;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, patch, post, put};
use rust_embed::Embed;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::cache::Cache;
use crate::dailypicks::DailyPicksService;
use crate::groups::GroupManager;
use crate::library::{
    AutoScanner, Catalog, PREF_LIBRARY_SCAN_INTERVAL_MIN, PREF_LIBRARY_WATCH_ENABLED,
    PREF_QOBUZ_MAX_QUALITY, PREF_STREAM_MODE,
};
use crate::media::{MediaHandler, detect_transcoder};
use crate::mixes::MixService;
use crate::player::Registry as PlayerRegistry;
use crate::qobuz::{Client as QobuzClient, FORMAT_FLAC_192, quality_label};
use crate::queue::{Manager as QueueManager, StreamMode};
use crate::radio::RadioEngine;
use crate::recommend::RecommendService;
use crate::releases::RecentReleasesService;
use crate::resolver::EnrichmentWorker;
use crate::upnp::GenaClient;

use self::errors::{ApiError, ApiResult, parse_strict_json};

pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

const OPENAPI_YAML: &str = include_str!("openapi.yaml");

#[derive(Embed)]
#[folder = "web/dist"]
struct WebAssets;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub stream_mode: StreamMode,
    pub qobuz_max_quality: String,
    pub transcode_available: bool,
    pub library_watch_enabled: bool,
    pub library_scan_interval_min: i32,
}

pub struct AppState {
    pub catalog: Arc<Catalog>,
    pub cache: RwLock<Option<Arc<Cache>>>,
    pub auto_scanner: RwLock<Option<Arc<AutoScanner>>>,
    pub enrichment: RwLock<Option<Arc<EnrichmentWorker>>>,
    pub recommend: RwLock<Option<Arc<RecommendService>>>,
    pub jobs: Arc<crate::warmup::WarmRegistry>,
    home_nonce: [u8; 16],
    pub daily_picks: RwLock<Option<Arc<DailyPicksService>>>,
    pub mixes: RwLock<Option<Arc<MixService>>>,
    pub releases: RwLock<Option<Arc<RecentReleasesService>>>,
    pub radio: RwLock<Arc<RadioEngine>>,
    radio_catalog: radio_catalog::RadioCatalog,
    pub qobuz: Option<Arc<QobuzClient>>,
    pub manager: Arc<QueueManager>,
    pub groups: Arc<GroupManager>,
    pub players: Arc<PlayerRegistry>,
    pub media: Arc<MediaHandler>,
    pub gena: Option<Arc<GenaClient>>,
    pub cors_origin: String,
    pub hostname: String,
    pub server_id: String,
    tailscale_url: RwLock<Option<String>>,
    pub public_url: RwLock<String>,
    pub shutdown: CancellationToken,
    pub oauth_state: Mutex<HashMap<String, Instant>>,
    settings_write_lock: Mutex<()>,
    pub qobuz_playlist_lock: tokio::sync::Mutex<()>,
    history_art: history_art::Repairs,
    qobuz_sync:
        crate::singleflight::SingleFlight<crate::library::scanner::RemoteSyncKey, (), ApiError>,
    /// Last remote playlist fetch time, used to throttle on-demand sync requests.
    pub last_playlist_sync: Mutex<Option<Instant>>,
}

impl AppState {
    pub fn new(
        catalog: Arc<Catalog>,
        qobuz: Option<Arc<QobuzClient>>,
        manager: Arc<QueueManager>,
        gena: Option<Arc<GenaClient>>,
        cors_origin: String,
    ) -> Arc<Self> {
        let mgr_reg = Arc::clone(&manager);
        let mgr_unreg = Arc::clone(&manager);
        let mgr_ev = Arc::clone(&manager);
        let players = PlayerRegistry::new(
            Some(Arc::new(move |c| mgr_reg.register_renderer(c))),
            Some(Arc::new(move |id| mgr_unreg.remove_renderer(id))),
            Some(Arc::new(move |ev| mgr_ev.apply_device_event(ev))),
        );

        let media = MediaHandler::new(Arc::clone(&catalog), qobuz.clone());
        if let Some(client) = &qobuz {
            client.attach_artwork(&media);
        }

        let jobs = Arc::new(crate::warmup::WarmRegistry::new());
        let catalog_jobs = Arc::downgrade(&jobs);
        let mgr_lib = Arc::clone(&manager);
        catalog.set_on_change(Arc::new(move |status| {
            mgr_lib.broadcast("library.updated", &status);
            if !status.scanning
                && let Some(jobs) = catalog_jobs.upgrade()
            {
                jobs.wake_all();
            }
        }));

        let mgr_history = Arc::downgrade(&manager);
        catalog.set_on_history_change(Arc::new(move || {
            if let Some(manager) = mgr_history.upgrade() {
                manager.broadcast("history.updated", &serde_json::json!({}));
            }
        }));

        let radio = Arc::new(RadioEngine::new(Arc::clone(&catalog), qobuz.clone(), None));

        let mut sid_bytes = [0u8; 8];
        rand::fill(&mut sid_bytes);
        let server_id = catalog
            .get_pref("server.id")
            .ok()
            .flatten()
            .filter(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()))
            .unwrap_or_else(|| {
                let id = hex::encode(sid_bytes);
                if let Err(error) = catalog.set_pref("server.id", &id) {
                    tracing::warn!(%error, "server identity is not persistent");
                }
                id
            });
        let hostname = crate::advertise::system_hostname();

        let groups = GroupManager::new(Arc::clone(&catalog), Arc::clone(&manager));

        let state = Arc::new(Self {
            jobs,
            home_nonce: rand::random(),
            radio_catalog: radio_catalog::RadioCatalog::new(Arc::clone(&catalog)),
            catalog,
            cache: RwLock::new(None),
            auto_scanner: RwLock::new(None),
            enrichment: RwLock::new(None),
            recommend: RwLock::new(None),
            daily_picks: RwLock::new(None),
            mixes: RwLock::new(None),
            releases: RwLock::new(None),
            radio: RwLock::new(radio),
            qobuz,
            manager,
            groups,
            players,
            media,
            gena,
            cors_origin: cors_origin.trim().trim_end_matches('/').to_string(),
            hostname,
            server_id,
            tailscale_url: RwLock::new(None),
            public_url: RwLock::new(String::new()),
            shutdown: CancellationToken::new(),
            oauth_state: Mutex::new(HashMap::new()),
            settings_write_lock: Mutex::new(()),
            qobuz_playlist_lock: tokio::sync::Mutex::new(()),
            history_art: history_art::Repairs::default(),
            qobuz_sync: crate::singleflight::SingleFlight::new(),
            last_playlist_sync: Mutex::new(None),
        });
        if let Some(qb) = &state.qobuz {
            let weak = Arc::downgrade(&state);
            qb.set_on_rejected(move || {
                if let Some(st) = weak.upgrade()
                    && let Some(qb) = &st.qobuz
                {
                    st.manager.broadcast("qobuz.status", &qb.status());
                    crate::home_warmup::invalidate(&st);
                }
            });
        }
        state
    }

    pub fn start_jobs(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        handlers_library::register_qobuz_recovery(self);
        crate::home_warmup::register_home_shelves(self);
        crate::warmup::spawn(self.jobs.clone(), self.shutdown.clone())
    }

    pub fn set_tailscale_url(&self, url: Option<String>) {
        *self
            .tailscale_url
            .write()
            .unwrap_or_else(|e| e.into_inner()) = url;
    }

    pub fn tailscale_url(&self) -> Option<String> {
        self.tailscale_url
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_auto_scanner(&self, scanner: Arc<AutoScanner>) {
        *self.auto_scanner.write().unwrap_or_else(|e| e.into_inner()) = Some(scanner);
    }

    pub fn set_enrichment(&self, worker: Arc<EnrichmentWorker>) {
        *self.enrichment.write().unwrap_or_else(|e| e.into_inner()) = Some(worker);
    }

    pub fn enrichment(&self) -> Option<Arc<EnrichmentWorker>> {
        self.enrichment
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn trigger_enrichment(&self) {
        if let Some(worker) = self.enrichment() {
            worker.trigger();
        }
    }

    pub fn set_cache(&self, cache: Arc<Cache>) {
        *self
            .radio_catalog
            .store
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&cache));
        *self.cache.write().unwrap_or_else(|e| e.into_inner()) = Some(cache);
        self.rebuild_radio_engine();
    }

    pub fn set_recommend(&self, svc: Arc<RecommendService>) {
        // Home shelves persist today's rows in the app's SQLite cache so a restart
        // never forces a cold rebuild; `home_warmup` keeps them fresh daily.
        let home = self
            .cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|c| c.namespace("home"));
        *self.daily_picks.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(
            DailyPicksService::new(Arc::clone(&svc), home.clone()),
        ));
        *self.mixes.write().unwrap_or_else(|e| e.into_inner()) =
            Some(Arc::new(MixService::new(Arc::clone(&svc), home.clone())));
        *self.releases.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(
            RecentReleasesService::with_cache(Arc::clone(&svc), self.qobuz.clone(), home),
        ));
        *self.recommend.write().unwrap_or_else(|e| e.into_inner()) = Some(svc);
        self.rebuild_radio_engine();
    }

    pub fn daily_picks(&self) -> Option<Arc<DailyPicksService>> {
        self.daily_picks
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn mixes(&self) -> Option<Arc<MixService>> {
        self.mixes.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn releases(&self) -> Option<Arc<RecentReleasesService>> {
        self.releases
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn recommend(&self) -> Option<Arc<RecommendService>> {
        self.recommend
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn rebuild_radio_engine(&self) {
        let recommend = self.recommend();
        let engine = Arc::new(RadioEngine::new(
            Arc::clone(&self.catalog),
            self.qobuz.clone(),
            recommend,
        ));
        *self.radio.write().unwrap_or_else(|e| e.into_inner()) = engine;
    }

    pub fn radio(&self) -> Arc<RadioEngine> {
        Arc::clone(&self.radio.read().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn set_public_url(&self, url: impl Into<String>) {
        *self.public_url.write().unwrap_or_else(|e| e.into_inner()) =
            url.into().trim().trim_end_matches('/').to_string();
    }

    pub fn prewarm_artists(&self) {
        let Some(ref qb) = self.qobuz else {
            return;
        };
        if !qb.is_connected() {
            return;
        }
        let names: Vec<String> = self
            .catalog
            .list_artists(&crate::library::FacetFilter {
                limit: 500,
                ..Default::default()
            })
            .map(|(items, _)| {
                items
                    .into_iter()
                    .map(|a| a.name)
                    .filter(|n| !n.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        let local_albums: Vec<crate::qobuz::AlbumLookup> = self
            .catalog
            .query_albums(&crate::library::AlbumFilter {
                source_type: crate::library::SOURCE_TYPE_LOCAL.into(),
                limit: 500,
                ..Default::default()
            })
            .map(|(items, _)| {
                items
                    .into_iter()
                    .filter(|a| !a.artist.is_empty() && !a.title.is_empty())
                    .map(|a| crate::qobuz::AlbumLookup {
                        artist: a.artist,
                        title: a.title,
                    })
                    .collect()
            })
            .unwrap_or_default();

        qb.prewarm_library(names, local_albums);
    }

    pub fn close(&self) {
        self.shutdown.cancel();
        self.players.close();
        self.media.close();
        if let Some(ref qb) = self.qobuz {
            qb.close();
        }
        self.manager.close();
        if let Some(ref g) = self.gena {
            g.close();
        }
    }

    pub async fn close_async(&self) {
        self.shutdown.cancel();
        self.players.close();
        self.media.close();
        if let Some(ref qb) = self.qobuz {
            qb.close();
        }
        self.manager.close_async().await;
        if let Some(ref g) = self.gena {
            g.close_async().await;
        }
    }

    pub(crate) fn current_settings(&self) -> Settings {
        let max_q = self
            .qobuz
            .as_ref()
            .map(|q| q.max_quality())
            .unwrap_or_else(|| quality_label(FORMAT_FLAC_192).into());
        let (watch_enabled, interval_min) = self
            .auto_scanner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|s| {
                let c = s.config();
                (c.watch_enabled, (c.interval.as_secs() / 60) as i32)
            })
            .unwrap_or((true, 60));

        Settings {
            stream_mode: self.manager.stream_mode(),
            qobuz_max_quality: max_q,
            transcode_available: detect_transcoder().available(),
            library_watch_enabled: watch_enabled,
            library_scan_interval_min: interval_min,
        }
    }
}

pub fn build_router(state: Arc<AppState>) -> Router {
    let api_router = Router::new()
        .route("/api/health", get(health))
        .route("/api/v2/info", get(info))
        .route("/api/v2/diagnostics/cache", get(cache_diagnostics))
        .route("/api/v2/diagnostics/jobs", get(job_diagnostics))
        .route("/api/v2/home", get(handlers_home::home))
        .route("/api/v2/openapi.yaml", get(openapi_yaml))
        .route("/api/v2/settings", get(get_settings).patch(patch_settings))
        .route(
            "/api/v2/devices/hidden",
            get(handlers_zones::list_hidden_devices),
        )
        .route("/api/v2/devices/{id}", patch(handlers_zones::update_device))
        .route("/api/v2/events", get(handlers_zones::events_sse))
        .route("/api/v2/radio/home", get(radio_catalog::discovery::home))
        .route(
            "/api/v2/radio/stations",
            get(radio_catalog::discovery::list),
        )
        .route(
            "/api/v2/radio/stations/{id}",
            get(radio_catalog::discovery::detail),
        )
        .route("/api/v2/radio/nearby", get(radio_catalog::nearby::get))
        .route(
            "/api/v2/radio/artwork/{name}",
            get(radio_catalog::get_artwork),
        )
        .route(
            "/api/v2/radio/directory",
            get(radio_catalog::directory::get),
        )
        .route("/api/v2/radio/library", get(radio_catalog::library::get))
        .route(
            "/api/v2/radio/favorites/{stationId}",
            put(radio_catalog::library::save).delete(radio_catalog::library::remove),
        )
        .route(
            "/api/v2/radio/streams/{trace}",
            get(radio_catalog::get_stream),
        )
        .merge(zone_and_player_routes(Arc::clone(&state)))
        .merge(library_routes())
        .merge(playlist_routes())
        .merge(qobuz_and_discover_routes())
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024));

    Router::new()
        .merge(api_router)
        // Media endpoints (no CSRF / permissive for UPnP renderers & audio tags)
        .route("/media/local/{id}", get(media_local).head(media_local))
        .route("/media/qobuz/{id}", get(media_qobuz).head(media_qobuz))
        .route(
            "/media/radio/{stationId}",
            get(radio_catalog::media_radio).head(radio_catalog::media_radio),
        )
        .route("/media/art/qobuz/{id}", get(media_qobuz_art))
        .route("/media/art/{id}", get(media_art))
        // UPnP GENA NOTIFY endpoint
        .route("/upnp/event/{token}", any(upnp_gena_notify))
        // Embedded React SPA fallback
        .fallback(serve_spa)
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            cors_and_csrf_middleware,
        ))
        .with_state(state)
}

/// Zone listing, grouping, and per-zone queue/transport/device routes.
fn zone_and_player_routes(st: Arc<AppState>) -> Router<Arc<AppState>> {
    Router::new()
        .merge(group_routes())
        .merge(zone_routes())
        .merge(player_routes())
        // Security chokepoint for device-scoped zone routes: hidden devices are
        // unreachable (404); private devices reject control (non-GET) from remote
        // peers (403) while staying visible/readable. ConnectInfo is provided by
        // into_make_service_with_connect_info on the server (and test extensions).
        .layer(middleware::from_fn_with_state(st, zone_visibility_guard))
}

/// Songcast group routes: list/create and per-group get/patch/delete/relink.
fn group_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/v2/groups",
            get(handlers_groups::list_groups).post(handlers_groups::create_group),
        )
        .route(
            "/api/v2/groups/{id}",
            get(handlers_groups::get_group)
                .patch(handlers_groups::patch_group)
                .delete(handlers_groups::delete_group),
        )
        .route(
            "/api/v2/groups/{id}/relink",
            post(handlers_groups::relink_group),
        )
}

/// Zone discovery, queue editing, transport, and per-device settings routes.
fn zone_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v2/zones", get(handlers_zones::list_zones))
        .route(
            "/api/v2/zones/connect",
            get(handlers_zones::list_saved_renderers)
                .post(handlers_zones::connect_zone)
                .delete(handlers_zones::forget_saved_renderer),
        )
        .route(
            "/api/v2/zones/discover",
            post(handlers_zones::discover_zones),
        )
        .route(
            "/api/v2/zones/{zoneId}",
            get(handlers_zones::get_zone).delete(handlers_zones::delete_zone),
        )
        .route(
            "/api/v2/zones/{zoneId}/external-art",
            get(handlers_zones::get_external_art),
        )
        .route(
            "/api/v2/zones/{zoneId}/queue",
            put(handlers_zones::replace_queue).delete(handlers_zones::clear_queue),
        )
        .route(
            "/api/v2/zones/{zoneId}/radio",
            post(handlers_radio::start_zone_radio),
        )
        .route("/api/v2/radio/preview", post(handlers_radio::preview_radio))
        .route(
            "/api/v2/zones/{zoneId}/queue/items",
            post(handlers_zones::add_queue_items),
        )
        .route(
            "/api/v2/zones/{zoneId}/queue/jump",
            post(handlers_zones::jump_queue),
        )
        .route(
            "/api/v2/zones/{zoneId}/queue/items/{itemId}",
            delete(handlers_zones::remove_queue_item),
        )
        .route(
            "/api/v2/zones/{zoneId}/queue/items/{itemId}/move",
            post(handlers_zones::move_queue_item),
        )
        .route(
            "/api/v2/zones/{zoneId}/transport/play",
            post(handlers_zones::transport_play),
        )
        .route(
            "/api/v2/zones/{zoneId}/transport/pause",
            post(handlers_zones::transport_pause),
        )
        .route(
            "/api/v2/zones/{zoneId}/transport/stop",
            post(handlers_zones::transport_stop),
        )
        .route(
            "/api/v2/zones/{zoneId}/transport/next",
            post(handlers_zones::transport_next),
        )
        .route(
            "/api/v2/zones/{zoneId}/transport/prev",
            post(handlers_zones::transport_prev),
        )
        .route(
            "/api/v2/zones/{zoneId}/transport/seek",
            post(handlers_zones::transport_seek),
        )
        .route(
            "/api/v2/zones/{zoneId}/transfer",
            post(handlers_zones::transfer_zone),
        )
        .route(
            "/api/v2/zones/{zoneId}/volume",
            put(handlers_zones::set_volume),
        )
        .route("/api/v2/zones/{zoneId}/mute", put(handlers_zones::set_mute))
        .route(
            "/api/v2/zones/{zoneId}/quality",
            put(handlers_zones::set_zone_quality),
        )
        .route(
            "/api/v2/zones/{zoneId}/shuffle",
            put(handlers_zones::set_zone_shuffle),
        )
        .route(
            "/api/v2/zones/{zoneId}/repeat",
            put(handlers_zones::set_zone_repeat),
        )
}

/// Browser-player registration and state/command routes.
fn player_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v2/players", post(handlers_zones::register_player))
        .route(
            "/api/v2/players/{zoneId}",
            patch(handlers_zones::update_player).delete(handlers_zones::unregister_player),
        )
        .route(
            "/api/v2/players/{zoneId}/commands",
            get(handlers_zones::player_commands_sse),
        )
        .route(
            "/api/v2/players/{zoneId}/state",
            post(handlers_zones::player_state),
        )
}

fn library_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/v2/library/status",
            get(handlers_library::library_status),
        )
        .route(
            "/api/v2/library/albums",
            get(handlers_library::library_albums),
        )
        .route(
            "/api/v2/library/albums/{id}",
            get(handlers_library::library_album),
        )
        .route(
            "/api/v2/library/albums/{id}/primary",
            post(handlers_library::set_primary_version),
        )
        .route(
            "/api/v2/library/albums/{id}/version-group",
            delete(handlers_library::ungroup_version),
        )
        .route(
            "/api/v2/library/versions/group",
            post(handlers_library::group_versions),
        )
        .route(
            "/api/v2/library/tracks",
            get(handlers_library::library_tracks),
        )
        .route(
            "/api/v2/library/artists",
            get(handlers_library::library_artists),
        )
        .route(
            "/api/v2/library/genres",
            get(handlers_library::library_genres),
        )
        .route(
            "/api/v2/library/heavy-rotation",
            get(handlers_library::heavy_rotation),
        )
        .route("/api/v2/daily-picks", get(handlers_library::daily_picks))
        .route("/api/v2/mixes", get(handlers_library::list_mixes))
        .route("/api/v2/mixes/{id}", get(handlers_library::mix_detail))
        .route(
            "/api/v2/releases/for-you",
            get(handlers_library::recent_releases),
        )
        .route(
            "/api/v2/releases/popular",
            get(handlers_library::popular_releases),
        )
        .route(
            "/api/v2/library/recently-played",
            get(handlers_library::recently_played),
        )
        .route(
            "/api/v2/library/history",
            get(handlers_library::library_history),
        )
        .route(
            "/api/v2/library/stats",
            get(handlers_library::library_stats),
        )
        .route("/api/v2/search", get(handlers_search::search))
        .route(
            "/api/v2/library/search",
            get(handlers_library::library_search),
        )
        .route(
            "/api/v2/library/rescan",
            post(handlers_library::library_rescan),
        )
        .route("/api/v2/library/sync", post(handlers_library::library_sync))
        .merge(intelligence_routes())
        .route(
            "/api/v2/library/remote/albums",
            post(handlers_library::add_remote_album),
        )
        .route(
            "/api/v2/library/remote/albums/{id}",
            delete(handlers_library::remove_remote_album),
        )
        .route(
            "/api/v2/library/remote/tracks",
            post(handlers_library::add_remote_track),
        )
        .route(
            "/api/v2/library/remote/tracks/{id}",
            delete(handlers_library::remove_remote_track),
        )
}

fn intelligence_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/v2/library/enrichment",
            get(handlers_library::library_enrichment_status),
        )
        .route(
            "/api/v2/library/enrichment/run",
            post(handlers_library::library_enrichment_run),
        )
}

fn playlist_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/v2/playlists",
            get(handlers_playlists::list_playlists).post(handlers_playlists::create_playlist),
        )
        .route(
            "/api/v2/playlists/sync",
            post(handlers_playlists::sync_playlists),
        )
        .route(
            "/api/v2/playlists/import-qobuz",
            post(handlers_playlists::import_qobuz_playlist),
        )
        .route(
            "/api/v2/playlists/{playlistId}",
            get(handlers_playlists::get_playlist)
                .patch(handlers_playlists::update_playlist)
                .delete(handlers_playlists::delete_playlist),
        )
        .route(
            "/api/v2/playlists/{playlistId}/suggestions",
            get(handlers_playlists::playlist_suggestions),
        )
        .route(
            "/api/v2/playlists/{playlistId}/copy",
            post(handlers_playlists::copy_playlist),
        )
        .route(
            "/api/v2/playlists/{playlistId}/tracks",
            post(handlers_playlists::add_playlist_tracks),
        )
        .route(
            "/api/v2/playlists/{playlistId}/tracks/{itemId}",
            delete(handlers_playlists::remove_playlist_track),
        )
        .route(
            "/api/v2/playlists/{playlistId}/tracks/{itemId}/move",
            post(handlers_playlists::move_playlist_track),
        )
}

fn qobuz_and_discover_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v2/qobuz/status", get(handlers_library::qobuz_status))
        .route(
            "/api/v2/qobuz/oauth/start",
            get(handlers_library::qobuz_oauth_start),
        )
        .route(
            "/api/v2/qobuz/oauth/callback",
            get(handlers_library::qobuz_oauth_callback),
        )
        .route("/api/v2/qobuz/login", post(handlers_library::qobuz_login))
        .route(
            "/api/v2/qobuz/session",
            delete(handlers_library::qobuz_logout),
        )
        .route("/api/v2/qobuz/search", get(handlers_library::qobuz_search))
        .route(
            "/api/v2/qobuz/playlists/{id}",
            get(handlers_playlists::qobuz_playlist_detail),
        )
        .route("/api/v2/qobuz/artist", get(handlers_library::qobuz_artist))
        .route(
            "/api/v2/qobuz/albums/{id}",
            get(handlers_library::qobuz_album),
        )
        .route("/api/v2/discover", get(handlers_library::discover_feed))
        .route(
            "/api/v2/discover/shelves/{slug}",
            get(handlers_library::discover_shelf),
        )
        .route(
            "/api/v2/albums/{id}/similar",
            get(handlers_library::similar_albums),
        )
        .route(
            "/api/v2/artists/{id}/similar",
            get(handlers_library::similar_artists),
        )
        .route(
            "/api/v2/artists/similar",
            get(handlers_library::similar_artists_unified),
        )
        .route(
            "/api/v2/tracks/{id}/suggestions",
            get(handlers_suggestions::track_suggestions),
        )
        .route(
            "/api/v2/tracks/{id}/similar",
            get(handlers_library::similar_tracks_unified),
        )
        .route(
            "/api/v2/recommendations/status",
            get(handlers_library::recommendations_status),
        )
        .route(
            "/api/v2/recommendations/config",
            put(handlers_library::recommendations_set_config),
        )
}

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "ok" }))
}

async fn info(State(st): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let mut payload = serde_json::json!({
        "name": "tacet",
        "version": SERVER_VERSION,
        "apiVersion": 2,
        "contractRevision": 2,
        "hostname": st.hostname,
        "serverId": st.server_id,
        "capabilities": {
            "localLibrary": !st.catalog.roots().is_empty(),
            "qobuz": st.qobuz.is_some(),
            "gena": st.gena.is_some(),
            "home": true,
            "recentlyPlayed": true,
            "unifiedSearch": true,
            "trackSuggestions": true,
            "mixQueueSource": true,
            "groups": true,
            "radioCatalog": true,
        },
    });
    if let Some(ts_url) = st.tailscale_url() {
        payload["tailscaleUrl"] = serde_json::Value::String(ts_url);
    }
    Json(payload)
}

async fn job_diagnostics(
    State(st): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    if !peer_is_local(peer.ip(), &headers) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "HOST_ONLY",
            "job diagnostics require a local connection",
            false,
        ));
    }
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(st.jobs.diagnostics()),
    )
        .into_response())
}

async fn cache_diagnostics(
    State(st): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    if !peer_is_local(peer.ip(), &headers) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "HOST_ONLY",
            "cache diagnostics require a local connection",
            false,
        ));
    }
    let kv = st.cache.read().unwrap_or_else(|e| e.into_inner()).clone();
    let body = tokio::task::spawn_blocking(move || {
        let kv = kv.map(|cache| {
            let stats = cache.stats();
            serde_json::json!({
                "persistent": cache.is_persistent(),
                "items": stats.items, "bytes": stats.bytes, "maxBytes": stats.max_bytes,
                "hits": stats.hits, "misses": stats.misses
            })
        });
        serde_json::json!({
            "kv": kv,
            "qobuz": st.qobuz.as_ref().map(|q| q.metadata_cache_stats()),
            "artwork": st.media.artwork_cache_stats()
        })
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "DIAGNOSTICS_FAILED",
            "cache diagnostics unavailable",
            true,
        )
    })?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response())
}

async fn openapi_yaml() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/yaml; charset=utf-8")
        .body(Body::from(OPENAPI_YAML))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn get_settings(State(st): State<Arc<AppState>>) -> Json<Settings> {
    Json(st.current_settings())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PatchSettingsReq {
    stream_mode: Option<String>,
    qobuz_max_quality: Option<String>,
    library_watch_enabled: Option<bool>,
    library_scan_interval_min: Option<i32>,
}

async fn patch_settings(State(st): State<Arc<AppState>>, body: Bytes) -> ApiResult<Json<Settings>> {
    let req: PatchSettingsReq = parse_strict_json(&body)?;

    if let Some(interval) = req.library_scan_interval_min
        && !(0..=10_080).contains(&interval)
    {
        return Err(ApiError::bad_request(
            "libraryScanIntervalMin must be between 0 and 10080",
        ));
    }

    let mut prefs = Vec::new();
    let mode = if let Some(sm) = req.stream_mode {
        let mode = StreamMode::parse(&sm)
            .ok_or_else(|| ApiError::bad_request(format!("invalid streamMode {sm:?}")))?;
        prefs.push((PREF_STREAM_MODE, mode.as_str()));
        Some(mode)
    } else {
        None
    };
    let quality = if let Some(q) = req.qobuz_max_quality {
        let qb = st.qobuz.as_ref().ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "QOBUZ_UNAVAILABLE",
                "qobuz not configured",
                false,
            )
        })?;
        let format = crate::qobuz::parse_quality(&q)?;
        prefs.push((PREF_QOBUZ_MAX_QUALITY, quality_label(format)));
        Some((qb, format))
    } else {
        None
    };
    if let Some(watch) = req.library_watch_enabled {
        prefs.push((
            PREF_LIBRARY_WATCH_ENABLED,
            if watch { "true" } else { "false" },
        ));
    }
    let interval = req.library_scan_interval_min.map(|v| v.to_string());
    if let Some(value) = interval.as_deref() {
        prefs.push((PREF_LIBRARY_SCAN_INTERVAL_MIN, value));
    }

    // Keep concurrent patches in the same order on disk, in memory and on SSE.
    // Nothing after the transaction commits can reject the patch.
    let _guard = st
        .settings_write_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.catalog.set_prefs(&prefs).map_err(|err| {
        tracing::error!(error = %err, "settings persistence failed");
        ApiError::internal("STORE_ERROR", "could not save settings")
    })?;
    if let Some(mode) = mode {
        st.manager.set_stream_mode(mode);
    }
    if let Some((qb, format)) = quality {
        qb.set_max_format(format);
    }
    if (req.library_watch_enabled.is_some() || req.library_scan_interval_min.is_some())
        && let Some(scanner) = st
            .auto_scanner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
    {
        let mut config = scanner.config();
        if let Some(watch) = req.library_watch_enabled {
            config.watch_enabled = watch;
        }
        if let Some(minutes) = req.library_scan_interval_min {
            config.interval = Duration::from_secs(minutes as u64 * 60);
        }
        scanner.configure(config);
    }
    if let Some((qb, _)) = quality {
        st.manager.broadcast("qobuz.status", &qb.status());
    }
    let updated = st.current_settings();
    st.manager.broadcast("settings.updated", &updated);
    Ok(Json(updated))
}

// --- Media & GENA route adapters ---

async fn media_local(
    State(st): State<Arc<AppState>>,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    st.media.serve_local(method, &id, &q, &headers).await
}

async fn media_qobuz(
    State(st): State<Arc<AppState>>,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    st.media.serve_qobuz(method, &id, &q, &headers).await
}

async fn media_art(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    st.media.serve_art(&id, &q, &headers).await
}

async fn media_qobuz_art(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    st.media.serve_qobuz_art(&id, &q, &headers).await
}

async fn upnp_gena_notify(
    State(st): State<Arc<AppState>>,
    method: Method,
    Path(token): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let Some(ref gena) = st.gena else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    gena.handle_notify(method, &token, &headers, body).await
}

// --- CORS + CSRF middleware ---

fn is_allowed_origin(origin: &str, host: &str, custom_cors: &str) -> bool {
    let o = origin.trim();
    if o.is_empty() {
        return false;
    }
    if !custom_cors.is_empty() {
        return o.eq_ignore_ascii_case(custom_cors);
    }
    if o.eq_ignore_ascii_case("tauri://localhost")
        || o.eq_ignore_ascii_case("http://tauri.localhost")
        || o.eq_ignore_ascii_case("https://tauri.localhost")
    {
        return true;
    }
    if let Ok(u) = url::Url::parse(o)
        && matches!(u.scheme(), "http" | "https")
        && let Some(ohost) = u.host_str()
    {
        let default_port = if u.scheme() == "https" { 443 } else { 80 };
        let origin_port = u.port().unwrap_or(default_port);
        let origin_norm = format!("{ohost}:{origin_port}");
        let host_norm = if let Ok(hu) =
            url::Url::parse(&format!("{}://{}", u.scheme(), host.trim()))
            && let Some(hh) = hu.host_str()
        {
            format!("{hh}:{}", hu.port().unwrap_or(default_port))
        } else {
            host.trim().to_string()
        };
        if origin_norm.eq_ignore_ascii_case(&host_norm) {
            return true;
        }
    }
    false
}

/// Device-scoped zone guard. Resolves `{zoneId}` from `/api/v2/zones/{zoneId}/...`
/// and enforces per-device settings as a single security boundary:
/// - **hidden** device -> 404 for any method (unreachable, not just hidden from lists).
/// - **private** device -> 403 for control methods (anything but GET/HEAD/OPTIONS)
///   when the request did not originate from loopback.
///
/// Non-zone and unknown-id paths fall through untouched.
/// Whether the request genuinely originates from the host machine.
///
/// `private` devices are meant to be controllable only locally, so the loopback
/// test must not be fooled by a same-host reverse proxy (`tailscale serve`,
/// Caddy), which always connects to the backend from 127.0.0.1 and adds a
/// forwarding header by default. A genuine local client never sends a forwarding
/// header, so if one is present the real peer is remote and we fail closed.
///
/// Caveat: a header-less proxy (e.g. a default nginx `proxy_pass`) still defeats
/// this — every remote client would look local. Operators exposing the backend
/// through such a proxy must configure forwarding headers (`proxy_set_header
/// X-Forwarded-For $proxy_add_x_forwarded_for`) or not proxy it at all.
pub(crate) fn peer_is_local(ip: std::net::IpAddr, headers: &HeaderMap) -> bool {
    ip.is_loopback()
        && !headers.contains_key("x-forwarded-for")
        && !headers.contains_key("forwarded")
}

/// Outcome of the hide/private access rules for a zone/device action. This is the
/// single source of truth so the router guard, the transfer-target check, and the
/// device-settings live-quality loop cannot drift apart when the rules change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Allow,
    /// Device is hidden — unreachable, report as not-found to every peer.
    NotFound,
    /// Device is private and a remote peer attempted a control (non-read) action.
    Forbidden,
}

/// Evaluate hide/private for a device given its settings, whether the action is a
/// control (mutating) one, and whether the peer is the zone's OWNER.
///
/// - hidden → `NotFound` for ALL peers and methods (the host manages hidden devices
///   through `PATCH /api/v2/devices/{id}`, not through the zone routes).
/// - private → `Forbidden` only for control actions by a non-owner peer; reads and
///   owner control are allowed. `owner` = the host machine OR the holder of that
///   zone's player token, so a browser tab still drives its own (private) output from
///   anywhere while other LAN devices cannot.
pub(crate) fn access_for(
    settings: Option<&crate::library::DeviceSettings>,
    is_control: bool,
    owner: bool,
) -> Access {
    let Some(s) = settings else {
        return Access::Allow;
    };
    if s.hidden {
        return Access::NotFound;
    }
    if is_control && s.private && !owner {
        return Access::Forbidden;
    }
    Access::Allow
}

/// Resolve a zone id to its device settings and evaluate hide/private. Convenience
/// over `access_for` for the zone-keyed call sites.
pub(crate) fn access_for_zone(
    mgr: &QueueManager,
    zone_id: &str,
    is_control: bool,
    owner: bool,
) -> Access {
    let settings = mgr
        .zone_device_id(zone_id)
        .and_then(|d| mgr.get_device_settings(&d));
    access_for(settings.as_ref(), is_control, owner)
}

/// Whether a peer may control `zone_id`: the host machine (`local`), or the holder of
/// the zone's player token presented in the request headers. The token check means a
/// remote browser tab owns its own private output without granting that token's peer
/// control of any *other* device's zones.
///
/// Ownership is read from headers only (`Authorization`/`x-player-token`/cookie), not the
/// `?token=` query the *player* endpoints also accept. That is intentional: control must
/// arrive on a header so it can't leak via URLs/logs, and the web client always sends the
/// header. A query-token-only caller therefore fails closed (403), never open.
pub(crate) fn is_owner(st: &AppState, zone_id: &str, headers: &HeaderMap, local: bool) -> bool {
    if local {
        return true;
    }
    let token = handlers_zones::extract_player_token(headers, &HashMap::new());
    !token.is_empty() && st.players.get(zone_id, &token).is_ok()
}

async fn zone_visibility_guard(
    State(st): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    // /api/v2/zones/{zoneId}/... -> segments: "", "api", "v2", "zones", zoneId
    let zone_id = {
        let mut segs = path.split('/');
        match (
            segs.next(),
            segs.next(),
            segs.next(),
            segs.next(),
            segs.next(),
        ) {
            (Some(""), Some("api"), Some("v2"), Some("zones"), Some(z))
                if !z.is_empty() && z != "discover" && z != "connect" =>
            {
                Some(z)
            }
            _ => None,
        }
    };
    let Some(zone_id) = zone_id else {
        return next.run(req).await;
    };
    // Handlers receive a percent-DECODED id via axum's `Path` extractor, so resolve the
    // decoded form here too; otherwise an encoded id (e.g. %70layer:abc) would miss this
    // lookup and fall through ungated while the handler still acts on the decoded zone.
    let zone_id = percent_encoding::percent_decode_str(zone_id)
        .decode_utf8_lossy()
        .into_owned();

    let is_control = !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    let local = req
        .extensions()
        .get::<ConnectInfo<std::net::SocketAddr>>()
        .is_some_and(|c| peer_is_local(c.0.ip(), req.headers()));
    // Owner = host machine OR the holder of this zone's player token, so a remote
    // browser tab can still drive its own (private) output. Single rule set shared
    // with the transfer-target and live-quality checks.
    let owner = is_owner(&st, &zone_id, req.headers(), local);
    match access_for_zone(&st.manager, &zone_id, is_control, owner) {
        Access::Allow => next.run(req).await,
        Access::NotFound => {
            ApiError::not_found("ZONE_NOT_FOUND", format!("zone {zone_id:?} not found"))
                .into_response()
        }
        Access::Forbidden => ApiError::zone_private().into_response(),
    }
}

async fn api_response(st: &AppState, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let albums = path == "/api/v2/library/albums";
    let project = req.method() != Method::HEAD
        && (!path.starts_with("/api/v2/radio/") || path == "/api/v2/radio/preview");
    let condition = req.headers().get(header::IF_NONE_MATCH).cloned();
    let mut resp = errors::normalize_error(next.run(req).await);
    if resp
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"application/json"))
    {
        if project
            && matches!(
                resp.status(),
                StatusCode::OK | StatusCode::CREATED | StatusCode::ACCEPTED
            )
        {
            resp = artwork::response(st.manager.clone(), resp, albums, condition).await;
        }
        resp.headers_mut()
            .entry(header::CACHE_CONTROL)
            .or_insert(HeaderValue::from_static("private, no-cache"));
    }
    resp
}

async fn cors_and_csrf_middleware(
    State(st): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    // Include unmatched API paths, but leave the SPA, media and UPnP alone.
    let path = req.uri().path();
    if path != "/api" && !path.starts_with("/api/") {
        return next.run(req).await;
    }
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let allowed = is_allowed_origin(&origin, &host, &st.cors_origin);

    if req.method() == Method::OPTIONS {
        let mut resp = StatusCode::NO_CONTENT.into_response();
        if allowed && let Ok(hv) = HeaderValue::from_str(&origin) {
            let h = resp.headers_mut();
            h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, hv);
            h.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS"),
            );
            h.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static(
                    "Content-Type, Authorization, X-Player-Token, If-None-Match, Last-Event-ID, Range",
                ),
            );
            h.insert(
                header::ACCESS_CONTROL_EXPOSE_HEADERS,
                HeaderValue::from_static(
                    "ETag, Allow, Content-Length, Content-Range, Accept-Ranges",
                ),
            );
            h.insert(
                header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
                HeaderValue::from_static("true"),
            );
            h.insert(header::VARY, HeaderValue::from_static("Origin"));
        } else {
            resp.headers_mut()
                .insert(header::VARY, HeaderValue::from_static("Origin"));
        }
        return resp;
    }

    // CSRF check on mutating requests with an explicit cross-origin Origin header
    if matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) && !origin.is_empty()
        && !allowed
    {
        return ApiError::new(
            StatusCode::FORBIDDEN,
            "CSRF_REJECTED",
            "cross-origin request blocked",
            false,
        )
        .into_response();
    }

    let mut resp = api_response(&st, req, next).await;
    resp.headers_mut()
        .insert(header::VARY, HeaderValue::from_static("Origin"));
    if allowed && let Ok(hv) = HeaderValue::from_str(&origin) {
        let h = resp.headers_mut();
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, hv);
        h.insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
        h.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("ETag, Allow, Content-Length, Content-Range, Accept-Ranges"),
        );
    }
    resp
}

// --- Embedded React SPA fallback ---

async fn serve_spa(method: Method, uri: axum::http::Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path == "api" || path.starts_with("api/") {
        return ApiError::not_found("NOT_FOUND", "endpoint not found").into_response();
    }
    if path == "media" || path.starts_with("media/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(header::ALLOW, "GET, HEAD")
            .body(Body::empty())
            .unwrap_or_else(|_| StatusCode::METHOD_NOT_ALLOWED.into_response());
    }
    if !path.is_empty()
        && let Some(file) = WebAssets::get(path)
    {
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let cache = if path.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        let len = file.data.len();
        let body = if method == Method::HEAD {
            Body::empty()
        } else {
            Body::from(file.data.into_owned())
        };
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime.as_ref())
            .header(header::CONTENT_LENGTH, len)
            .header(header::CACHE_CONTROL, cache)
            .body(body)
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }
    if path.starts_with("assets/") {
        return StatusCode::NOT_FOUND.into_response();
    }

    if let Some(index) = WebAssets::get("index.html") {
        let len = index.data.len();
        let body = if method == Method::HEAD {
            Body::empty()
        } else {
            Body::from(index.data.into_owned())
        };
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header(header::CONTENT_LENGTH, len)
            .header(header::CACHE_CONTROL, "no-cache")
            .body(body)
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }
    (StatusCode::NOT_FOUND, "web UI not built").into_response()
}
