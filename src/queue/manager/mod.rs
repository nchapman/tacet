mod listen;
mod ops;
mod shuffle;
mod sync;

use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex as AsyncMutex, broadcast};
use tokio_util::sync::CancellationToken;

use crate::library::{
    Catalog, DeviceSettings, PlayContext, PlayEventRecord, SOURCE_LOCAL, SOURCE_QOBUZ, Track,
};
use crate::media::{detect_transcoder, radio_transcode_available};
use crate::qobuz::Client as QobuzClient;
use crate::qobuz::types::quality_label;
use crate::upnp::{Controller, GenaClient, MediaItem, RendererInfo, TransportStatus};

use super::types::{
    AudioQuality, Event, Item, ItemsEvent, PlaybackEvent, PlaybackState, QueueError, RepeatMode,
    Result, StreamMode, ZoneErrorEvent, ZoneErrorPayload, ZoneSnapshot, check_endpoint_mime,
    desired_qobuz_format, is_dsd_track, normalize_mime, resolve_radio_quality,
    resolve_track_quality, transcoded_mime,
};

pub(super) struct ZoneInner {
    pub(super) ctrl: Arc<dyn Controller>,
    pub(super) queue: Vec<Item>,
    pub(super) original_queue: Vec<Item>,
    pub(super) current_index: i32,
    pub(super) shuffle: bool,
    pub(super) repeat: RepeatMode,
    pub(super) revision: u64,
    pub(super) status: TransportStatus,
    pub(super) position_updated_at: DateTime<Utc>,
    pub(super) current_uri: String,
    pub(super) next_uri: String,
    pub(super) next_index: i32,
    pub(super) audio_quality: AudioQuality,
    pub(super) active_quality: Option<AudioQuality>,
    pub(super) next_preloaded: bool,
    pub(super) preload_generation: u64,
    pub(super) set_next_unsupported: bool,
    pub(super) native_queue_dirty: bool,
    // A partial native load or single-item fallback can start at a different device index.
    pub(super) native_index_override: Option<i32>,
    // Rebuild on the next explicit load, without interrupting or overriding native playback.
    pub(super) native_quality_changed: bool,
    // Actual media installed on the native queue, keyed by the server's queue item ID.
    pub(super) native_media: HashMap<String, (String, AudioQuality)>,
    pub(super) user_stopped: bool,
    pub(super) loaded_at: Instant,
    active_listen: Option<listen::ActiveListen>,
    confirmed_radio_item: Option<String>,
    pub(super) last_command_at: Instant,
    pub(super) last_seek_at: Instant,
    pub(super) last_poll: Instant,
    /// Track metadata reported by the endpoint when playback was started externally
    /// (e.g. another Tacet server, WiiM app, Qobuz/Spotify Connect) or was already active
    /// when Tacet connected. Cleared as soon as Tacet loads a track or playback stops.
    pub(super) external_track: Option<Track>,
    /// Upstream LAN-HTTPS artwork URL for `external_track` when the renderer serves cover art
    /// over a self-signed certificate (e.g. WiiM `https://192.168.x.x/data/lmp_cover_...`),
    /// proxied by `/api/v2/zones/{zoneId}/external-art`.
    pub(super) external_artwork_url: Option<String>,
    /// True when a persisted queue was restored but Tacet has not loaded a track this session.
    /// Lets a renderer still playing our restored queue keep Tacet's rich Track, without treating
    /// a freshly-queued, never-started zone as owning playback. Cleared on first load.
    pub(super) restored_unplayed: bool,
    /// True when the controller's engine has no media loaded — e.g. a browser
    /// player tab refreshed or closed and reattached with an empty engine.
    /// Forces the next play to (re)load the current track instead of sending a
    /// bare play command the engine would reject with "no track loaded".
    /// Cleared whenever media is loaded onto the engine.
    pub(super) engine_dirty: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedZoneQueue {
    #[serde(default)]
    queue: Vec<Track>,
    // Legacy saves stored two independently truncated track lists.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    original_queue: Vec<Track>,
    // Indices into `queue`, not track IDs: two occurrences may be identical.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    original_order: Vec<usize>,
    #[serde(default)]
    current_index: i32,
    #[serde(default)]
    shuffle: bool,
    #[serde(default)]
    repeat: RepeatMode,
}

const SAVED_QUEUE_LIMIT: usize = 500;

impl PersistedZoneQueue {
    fn capture(zi: &ZoneInner) -> Self {
        // Station URLs are session state. Select the saved subset once, keeping
        // the current song even if it falls beyond the persistence limit.
        let current = zi.current_index.max(0) as usize;
        let mut saved: Vec<_> = zi
            .queue
            .iter()
            .enumerate()
            .filter(|(_, item)| !item.track.is_live())
            .take(SAVED_QUEUE_LIMIT)
            .collect();
        if let Some(item) = zi.queue.get(current)
            && !item.track.is_live()
            && let Some(last) = saved.last_mut()
            && current > last.0
        {
            *last = (current, item);
        }
        // For a station, select the next saved song (or the last at the end).
        let current_index =
            (saved.partition_point(|(i, _)| *i < current) as i32).min(saved.len() as i32 - 1);
        let original_order = if zi.shuffle {
            let indices: HashMap<_, _> = saved
                .iter()
                .enumerate()
                .map(|(i, (_, item))| (item.item_id.as_str(), i))
                .collect();
            zi.original_queue
                .iter()
                .filter_map(|item| indices.get(item.item_id.as_str()).copied())
                .collect()
        } else {
            Vec::new()
        };
        Self {
            queue: saved
                .into_iter()
                .map(|(_, item)| item.track.clone())
                .collect(),
            original_queue: Vec::new(),
            original_order,
            current_index,
            shuffle: zi.shuffle,
            repeat: zi.repeat,
        }
    }

    fn restore_original(&self, items: &[Item]) -> Vec<Item> {
        if !self.shuffle {
            return items.to_vec();
        }
        let mut remaining: Vec<_> = items.iter().map(Some).collect();
        let mut original = Vec::with_capacity(items.len());
        if self.original_order.is_empty() && !self.original_queue.is_empty() {
            // Legacy saves cannot distinguish identical tracks. Match each
            // occurrence once, in order, ignoring entries outside the saved set.
            let mut indices = HashMap::new();
            for (i, item) in items.iter().enumerate().rev() {
                indices
                    .entry((&item.track.source, &item.track.id))
                    .or_insert_with(Vec::new)
                    .push(i);
            }
            for track in &self.original_queue {
                if let Some(i) = indices
                    .get_mut(&(&track.source, &track.id))
                    .and_then(Vec::pop)
                {
                    original.extend(remaining[i].take().cloned());
                }
            }
        } else {
            for &i in &self.original_order {
                if let Some(item) = remaining.get_mut(i).and_then(Option::take) {
                    original.push(item.clone());
                }
            }
        }
        original.extend(remaining.into_iter().flatten().cloned());
        original
    }
}

pub(super) struct Zone {
    pub(super) op_mu: AsyncMutex<()>,
    pub(super) inner: Mutex<ZoneInner>,
}

pub struct Manager {
    pub(super) catalog: Arc<Catalog>,
    pub(super) qobuz: Option<Arc<QobuzClient>>,
    server_port: u16,
    public_url: RwLock<String>,
    stream_mode: RwLock<StreamMode>,
    pub(super) zones: RwLock<HashMap<String, Arc<Zone>>>,
    saved_queues: RwLock<HashMap<String, PersistedZoneQueue>>,
    device_settings: RwLock<HashMap<String, DeviceSettings>>,
    /// See [`QueueManager::settings_write_lock`].
    settings_mu: Mutex<()>,
    gena: RwLock<Option<Arc<GenaClient>>>,

    item_seq: AtomicU64,
    event_seq: AtomicU64,
    zone_publish: Mutex<()>,
    err_seq: AtomicU64,
    /// UPnP twins whose eviction was deferred while they were still playing
    /// (see `deduplicate_dual_protocol`). Re-checked by the poll loop via
    /// `retry_deferred_evictions` so duplicates do not persist for the session.
    deferred_twin_evictions: Mutex<Vec<(String, String)>>,
    events_tx: broadcast::Sender<Event>,
    event_log: Mutex<Option<Box<dyn Write + Send>>>,
    pub(super) stop: CancellationToken,
}

impl Manager {
    pub fn new(
        catalog: Arc<Catalog>,
        qobuz: Option<Arc<QobuzClient>>,
        server_port: u16,
        stream_mode: StreamMode,
    ) -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(256);
        let mgr = Arc::new(Self {
            catalog,
            qobuz,
            server_port,
            public_url: RwLock::new(String::new()),
            stream_mode: RwLock::new(stream_mode),
            zones: RwLock::new(HashMap::new()),
            saved_queues: RwLock::new(HashMap::new()),
            device_settings: RwLock::new(HashMap::new()),
            settings_mu: Mutex::new(()),
            gena: RwLock::new(None),
            item_seq: AtomicU64::new(0),
            event_seq: AtomicU64::new(0),
            zone_publish: Mutex::new(()),
            err_seq: AtomicU64::new(0),
            deferred_twin_evictions: Mutex::new(Vec::new()),
            events_tx,
            event_log: Mutex::new(None),
            stop: CancellationToken::new(),
        });
        mgr.start_poll_loop();
        mgr
    }

    /// Configures an optional JSONL writer for raw event tracing (GENA, polls, SSE).
    pub fn set_event_log(&self, writer: Option<Box<dyn Write + Send>>) {
        *self.event_log.lock().unwrap_or_else(|e| e.into_inner()) = writer;
    }

    pub(super) fn log_event<T: Serialize>(&self, src: &str, zone_id: &str, data: &T) {
        let enabled = self
            .event_log
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        if !enabled {
            return;
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct LogEntry<'a, T: Serialize> {
            ts: String,
            src: &'a str,
            #[serde(skip_serializing_if = "str::is_empty")]
            zone_id: &'a str,
            data: &'a T,
        }
        let Ok(mut line) = serde_json::to_vec(&LogEntry {
            ts: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            src,
            zone_id,
            data,
        }) else {
            return;
        };
        line.push(b'\n');
        let mut guard = self.event_log.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(w) = guard.as_mut() {
            let _ = w.write_all(&line);
        }
    }

    pub fn set_gena(&self, gena: Arc<GenaClient>) {
        *self.gena.write().unwrap_or_else(|e| e.into_inner()) = Some(gena);
    }

    pub fn set_public_url(&self, url: impl Into<String>) {
        let u = url.into().trim().trim_end_matches('/').to_string();
        *self.public_url.write().unwrap_or_else(|e| e.into_inner()) = u;
    }

    pub(super) fn base_url_for(&self, ctrl: &dyn Controller) -> String {
        let explicit = self
            .public_url
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if !explicit.is_empty() {
            return explicit;
        }
        let ip = ctrl.local_ip();
        let host = if ip.contains(':') && !ip.starts_with('[') {
            format!("[{ip}]")
        } else {
            ip
        };
        format!("http://{host}:{}", self.server_port)
    }

    pub fn load_persisted_zones(&self) {
        if let Ok(Some(raw)) = self.catalog.get_pref(crate::library::PREF_ZONE_QUEUES)
            && let Ok(map) = serde_json::from_str::<HashMap<String, PersistedZoneQueue>>(&raw)
        {
            *self.saved_queues.write().unwrap_or_else(|e| e.into_inner()) = map;
        }
    }

    /// Stable device identity for a renderer: the key used for `device_settings`.
    /// UPnP / Linkplay / OpenHome all collapse to the base UDN (so a device keeps
    /// its settings when dedup swaps which zone-projection is live); cast and
    /// player use their own already-stable id.
    pub fn device_identity(info: &RendererInfo) -> String {
        match info.kind.as_str() {
            "upnp" | "openhome" => normalized_device_udn(&info.id).to_string(),
            _ => info.id.clone(),
        }
    }

    /// Load the persisted device-settings table into the Manager cache.
    pub fn load_device_settings(&self) {
        if let Ok(rows) = self.catalog.list_device_settings() {
            let mut g = self
                .device_settings
                .write()
                .unwrap_or_else(|e| e.into_inner());
            for s in rows {
                g.insert(s.id.clone(), s);
            }
        }
    }

    pub fn get_device_settings(&self, id: &str) -> Option<DeviceSettings> {
        self.device_settings
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    /// Serializes read-modify-write cycles of `device_settings` rows. Every
    /// writer (PATCH /devices, quality PUT, browser privacy seeding) must hold
    /// this across read→mutate→upsert: the upsert overwrites the WHOLE row, so
    /// an interleaved writer working from a stale read would silently revert
    /// fields like `private` or `hidden`. Critical sections are short and
    /// synchronous (no awaits inside), so a std mutex is the right tool; never
    /// acquire another lock (zone op locks, etc.) while holding it.
    pub fn settings_write_lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.settings_mu.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Persist a full device-settings row and refresh the cache.
    pub fn upsert_device_settings(&self, s: &DeviceSettings) -> Result<DeviceSettings> {
        let saved = self
            .catalog
            .upsert_device_settings(s)
            .map_err(|e| QueueError::Store(e.to_string()))?;
        self.device_settings
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(saved.id.clone(), saved.clone());
        Ok(saved)
    }

    /// Resolve a zone id to its stable device identity (via the live renderer).
    pub fn zone_device_id(&self, zone_id: &str) -> Option<String> {
        let z = self.get_zone(zone_id)?;
        let info = z
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ctrl
            .info();
        Some(Self::device_identity(&info))
    }

    /// Whether the device behind `zone_id` is hidden from listings and control.
    pub fn is_zone_hidden(&self, zone_id: &str) -> bool {
        self.zone_device_id(zone_id)
            .and_then(|id| self.get_device_settings(&id))
            .is_some_and(|s| s.hidden)
    }

    /// Whether a stable device identity is marked hidden.
    pub fn device_hidden(&self, device_id: &str) -> bool {
        self.get_device_settings(device_id)
            .is_some_and(|s| s.hidden)
    }

    /// All devices flagged hidden, from the authoritative settings cache. Used by the
    /// recovery endpoint so a device can be un-hidden from the UI (hidden devices are
    /// otherwise filtered out of every zone listing).
    pub fn list_hidden_device_settings(&self) -> Vec<DeviceSettings> {
        self.device_settings
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|s| s.hidden)
            .cloned()
            .collect()
    }

    /// Raw friendly names, including hidden renderers and excluding user overrides.
    pub fn live_device_names(&self) -> HashMap<String, String> {
        self.list_renderers()
            .into_iter()
            .filter(|info| !info.name.trim().is_empty())
            .map(|info| (Self::device_identity(&info), info.name.trim().to_owned()))
            .collect()
    }

    /// All currently-registered zone ids whose stable identity matches `identity`.
    /// A single physical device can project more than one zone (UPnP + OpenHome);
    /// used to apply a preferred quality change to every live projection.
    pub fn zones_for_identity(&self, identity: &str) -> Vec<String> {
        self.zones
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, z)| {
                let info = z
                    .inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .ctrl
                    .info();
                Self::device_identity(&info) == identity
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Re-emit the current (visibility-filtered) zone list so open SSE sessions
    /// refresh after a device's settings change (hide/unhide, rename, privacy).
    pub fn refresh_zones(&self) {
        let _publish = self.zone_publish.lock().unwrap_or_else(|e| e.into_inner());
        self.refresh_zones_locked();
    }

    // Capture and send under the same gate as partial events. Never enter
    // the gate with a zone lock held: taking a snapshot acquires those locks.
    fn refresh_zones_locked(&self) {
        self.send_event(
            "zones.updated",
            "",
            serde_json::json!({ "zones": self.list_zones() }),
        );
    }

    /// Whether the device behind `zone_id` restricts control to the local machine.
    pub fn is_zone_private(&self, zone_id: &str) -> bool {
        self.zone_device_id(zone_id)
            .and_then(|id| self.get_device_settings(&id))
            .is_some_and(|s| s.private)
    }

    pub(super) fn persist_zone_queues(&self) {
        let mut out = self
            .saved_queues
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        {
            let zones = self.zones.read().unwrap_or_else(|e| e.into_inner());
            for (zid, z) in zones.iter() {
                let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
                let saved = PersistedZoneQueue::capture(&zi);
                if saved.queue.is_empty() && saved.repeat == RepeatMode::Off && !saved.shuffle {
                    out.remove(zid);
                } else {
                    out.insert(zid.clone(), saved);
                }
            }
        }
        *self.saved_queues.write().unwrap_or_else(|e| e.into_inner()) = out.clone();
        if let Ok(enc) = serde_json::to_string(&out) {
            let _ = self
                .catalog
                .set_pref(crate::library::PREF_ZONE_QUEUES, &enc);
        }
    }

    fn flush_all_active_listens(&self) {
        let records: Vec<PlayEventRecord> = {
            let g = self.zones.read().unwrap_or_else(|e| e.into_inner());
            g.iter()
                .filter_map(|(zone_id, z)| {
                    let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
                    listen::flush_active_listen(&mut zi, zone_id, listen::FlushReason::Interrupted)
                })
                .collect()
        };
        for rec in records {
            self.catalog.record_play_event(&rec);
        }
    }

    pub fn close(&self) {
        self.flush_all_active_listens();
        self.persist_zone_queues();
        self.stop.cancel();
    }

    pub async fn close_async(&self) {
        self.flush_all_active_listens();
        self.persist_zone_queues();
        self.stop.cancel();
        let ctrls: Vec<Arc<dyn Controller>> = {
            let g = self.zones.read().unwrap_or_else(|e| e.into_inner());
            g.values()
                .map(|z| Arc::clone(&z.inner.lock().unwrap_or_else(|e| e.into_inner()).ctrl))
                .collect()
        };
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            futures_util::future::join_all(ctrls.iter().map(|c| c.close_session())),
        )
        .await;
    }

    /// An arbitrary stored URL is not proof of public artwork provenance.
    pub(crate) fn project_artwork(&self, path: &str) -> String {
        if path.starts_with("/media/art/qobuz/") {
            return self
                .qobuz
                .as_ref()
                .and_then(|client| client.current_art(path))
                .unwrap_or_default();
        }
        if path.starts_with('/')
            && !path.starts_with("//")
            && !path.starts_with("/media/art/remote")
        {
            return path.to_owned();
        }
        String::new()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events_tx.subscribe()
    }

    pub fn broadcast<T: Serialize>(&self, event_type: &str, data: &T) {
        self.emit(event_type, "", data);
    }

    pub(super) fn emit<T: Serialize>(&self, event_type: &str, zone_id: &str, data: &T) {
        let Ok(val) = serde_json::to_value(data) else {
            return;
        };
        // Serialization and renderer RPCs can finish out of order. Clients
        // share one revision across queue, playback and volume, so dropping a
        // late partial would lose its fields. Only races need a full snapshot.
        if !zone_id.is_empty()
            && let Some(revision) = val.get("revision").and_then(serde_json::Value::as_u64)
        {
            let _publish = self.zone_publish.lock().unwrap_or_else(|e| e.into_inner());
            let Some(zone) = self.get_zone(zone_id) else {
                return;
            };
            let current = zone
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .revision;
            if revision != current {
                self.refresh_zones_locked();
                return;
            }
            self.send_event(event_type, zone_id, val);
        } else {
            self.send_event(event_type, zone_id, val);
        }
    }

    fn send_event(&self, event_type: &str, zone_id: &str, val: serde_json::Value) {
        let id = self.event_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let ev = Event {
            id,
            event_type: event_type.into(),
            zone_id: zone_id.into(),
            data: val,
        };
        self.log_event("sse", zone_id, &ev);
        let _ = self.events_tx.send(ev);
    }

    pub fn stream_mode(&self) -> StreamMode {
        *self.stream_mode.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_stream_mode(&self, mode: StreamMode) {
        *self.stream_mode.write().unwrap_or_else(|e| e.into_inner()) = mode;
    }

    /// Dual-protocol deduplication: when a device (Linn DS/DSM, Lumin, upmpdcli, WiiM
    /// with OpenHome enabled, …) advertises both plain UPnP AVTransport and OpenHome on
    /// the same UDN or description URL, prefer OpenHome so users don't get duplicate
    /// fighting zones. This holds regardless of vendor queue extensions (e.g. Linkplay
    /// PlayQueue): OpenHome is the richer, standardized profile, so it wins outright.
    /// Returns `false` if the incoming renderer should be skipped.
    fn deduplicate_dual_protocol(&self, info: &RendererInfo) -> bool {
        let mut evicted_upnp_ids: Vec<String> = Vec::new();
        {
            let g = self.zones.read().unwrap_or_else(|e| e.into_inner());
            if info.kind == "upnp" {
                let shadowed = g.values().any(|z| {
                    let other = z
                        .inner
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .ctrl
                        .info();
                    other.kind == "openhome" && same_physical_device(info, &other)
                });
                if shadowed {
                    tracing::debug!(
                        id = %info.id,
                        name = %info.name,
                        "skipping duplicate plain UPnP renderer shadowed by OpenHome"
                    );
                    return false;
                }
            } else if info.kind == "openhome" {
                for (id, z) in g.iter() {
                    let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
                    let other = zi.ctrl.info();
                    // Defer eviction while the UPnP twin is actively playing: tearing it
                    // down mid-session would close its stream and record a spurious
                    // interrupt. A later sweep evicts it once idle, mirroring the care
                    // taken so discovery never interrupts live Cast sessions.
                    let twin_active = matches!(
                        PlaybackState::normalize(&zi.status.state),
                        PlaybackState::Playing | PlaybackState::Buffering
                    );
                    if other.kind == "upnp" && same_physical_device(info, &other) {
                        if twin_active {
                            // Remember it: the poll loop retries once the twin goes idle.
                            self.deferred_twin_evictions
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push((info.id.clone(), id.clone()));
                        } else {
                            evicted_upnp_ids.push(id.clone());
                        }
                    }
                }
            }
        }
        for dup_id in evicted_upnp_ids {
            tracing::info!(
                upnp_id = %dup_id,
                openhome_id = %info.id,
                "replacing duplicate plain UPnP renderer with OpenHome"
            );
            self.remove_renderer(&dup_id);
        }
        true
    }

    #[expect(clippy::too_many_lines)]
    pub fn register_renderer(&self, ctrl: Arc<dyn Controller>) {
        let info = ctrl.info();
        let zone_id = info.id.clone();
        if !self.deduplicate_dual_protocol(&info) {
            return;
        }

        let (is_new, need_gena) = {
            let mut g = self.zones.write().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = g.get(&zone_id) {
                let mut zi = existing.inner.lock().unwrap_or_else(|e| e.into_inner());
                let old_info = zi.ctrl.info();
                // Keep live controller instance intact when endpoint is unchanged so periodic
                // discovery sweeps do not tear down active Cast sessions or UPnP SOAP locks.
                let changed = old_info.location != info.location || old_info.host != info.host;
                if changed {
                    zi.ctrl = Arc::clone(&ctrl);
                    zi.next_preloaded = false;
                    zi.next_uri.clear();
                    zi.next_index = -1;
                    zi.set_next_unsupported = false;
                }
                (false, changed)
            } else {
                let saved_q = self
                    .get_device_settings(&Self::device_identity(&info))
                    .and_then(|s| s.audio_quality)
                    .and_then(|q| AudioQuality::parse(&q))
                    .unwrap_or(AudioQuality::Original);
                let restored = self
                    .saved_queues
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&zone_id)
                    .cloned();
                let had_persisted_queue = restored.is_some();
                let (queue, original_queue, current_index, shuffle, repeat) = match restored {
                    Some(mut pq) => {
                        let items = self.wrap_tracks(std::mem::take(&mut pq.queue));
                        let orig = pq.restore_original(&items);
                        let idx = if items.is_empty() {
                            -1
                        } else {
                            pq.current_index.clamp(0, items.len() as i32 - 1)
                        };
                        (items, orig, idx, pq.shuffle, pq.repeat)
                    }
                    None => (Vec::new(), Vec::new(), -1, false, RepeatMode::Off),
                };
                let z = Arc::new(Zone {
                    op_mu: AsyncMutex::new(()),
                    inner: Mutex::new(ZoneInner {
                        ctrl: Arc::clone(&ctrl),
                        original_queue,
                        queue,
                        current_index,
                        shuffle,
                        repeat,
                        revision: 1,
                        status: TransportStatus {
                            state: "STOPPED".into(),
                            volume: 100,
                            has_volume: info.has_volume,
                            ..Default::default()
                        },
                        position_updated_at: Utc::now(),
                        current_uri: String::new(),
                        next_uri: String::new(),
                        next_index: -1,
                        audio_quality: saved_q,
                        active_quality: None,
                        next_preloaded: false,
                        preload_generation: 0,
                        set_next_unsupported: !info.supports_set_next,
                        native_queue_dirty: false,
                        native_index_override: None,
                        native_quality_changed: false,
                        native_media: HashMap::new(),
                        user_stopped: false,
                        loaded_at: Instant::now() - Duration::from_secs(60),
                        active_listen: None,
                        confirmed_radio_item: None,
                        last_command_at: Instant::now() - Duration::from_secs(60),
                        last_seek_at: Instant::now() - Duration::from_secs(60),
                        last_poll: Instant::now() - Duration::from_secs(60),
                        external_track: None,
                        external_artwork_url: None,
                        restored_unplayed: had_persisted_queue,
                        engine_dirty: false,
                    }),
                });
                g.insert(zone_id.clone(), z);
                (true, true)
            }
        };

        if let Some((av_ev, rc_ev)) = ctrl.event_urls()
            && let Some(gena) = self.gena.read().unwrap_or_else(|e| e.into_inner()).clone()
            && (need_gena || !gena.is_active(&zone_id))
        {
            let cb_base = self.base_url_for(ctrl.as_ref());
            gena.watch_renderer(&zone_id, &cb_base, &av_ev, &rc_ev);
        }

        if is_new {
            // Browser players are private by default: their zone belongs to one tab
            // session, not the shared room, so other LAN devices must not drive it. The
            // owner still controls its own zone via the player token (see the API gate).
            // Identity is per browser profile (`player:<id>`), so this is one row per
            // browser, not per tab. Only seeded when the browser has no settings yet, so
            // an explicit opt-out (a later `private=false`) survives reloads.
            if info.kind == "player" {
                let identity = Self::device_identity(&info);
                // Hold the settings write lock across the check-then-seed so a
                // concurrent PATCH (which would create the row) can't be clobbered
                // by this stale-read insert.
                let _settings_guard = self.settings_write_lock();
                if self.get_device_settings(&identity).is_none() {
                    let mut s = DeviceSettings::new(identity);
                    s.private = true;
                    // Fail CLOSED: the control gate reads the in-memory cache, so if the
                    // catalog write fails we still seed it here — a storage error must not
                    // silently leave a browser zone public. The row is retried on the next
                    // registration (this only runs when no settings exist yet).
                    if let Err(e) = self.upsert_device_settings(&s) {
                        self.device_settings
                            .write()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(s.id.clone(), s);
                        tracing::warn!(
                            error = %e,
                            "failed to persist browser privacy default; enforced in-memory for this session"
                        );
                    }
                }
            }
            self.refresh_zones();
        }
    }

    /// Evict a deferred UPnP twin once it has gone idle. Called from the poll
    /// loop, which keeps zone state fresh; without this retry a twin that was
    /// actively playing when its OpenHome twin arrived would never be evicted
    /// (nothing else re-enters `deduplicate_dual_protocol` for an already-registered
    /// renderer). Pairs referencing a vanished zone are forgotten.
    pub(super) fn retry_deferred_evictions(&self) {
        let pending: Vec<(String, String)> = {
            let mut d = self
                .deferred_twin_evictions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *d)
        };
        if pending.is_empty() {
            return;
        }
        let mut evict: Vec<String> = Vec::new();
        let mut requeue: Vec<(String, String)> = Vec::new();
        {
            let g = self.zones.read().unwrap_or_else(|e| e.into_inner());
            for (oh_id, upnp_id) in pending {
                // A vanished zone (either side) means the pair is moot.
                let (Some(oz), Some(uz)) = (g.get(&oh_id), g.get(&upnp_id)) else {
                    continue;
                };
                let ok = {
                    let zi = oz.inner.lock().unwrap_or_else(|e| e.into_inner());
                    let oh_info = zi.ctrl.info();
                    let zu = uz.inner.lock().unwrap_or_else(|e| e.into_inner());
                    let upnp_info = zu.ctrl.info();
                    upnp_info.kind == "upnp"
                        && oh_info.kind == "openhome"
                        && same_physical_device(&oh_info, &upnp_info)
                        && !matches!(
                            PlaybackState::normalize(&zu.status.state),
                            PlaybackState::Playing | PlaybackState::Buffering
                        )
                };
                if ok {
                    evict.push(upnp_id);
                } else {
                    requeue.push((oh_id, upnp_id));
                }
            }
        }
        if !requeue.is_empty() {
            self.deferred_twin_evictions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend(requeue);
        }
        for upnp_id in evict {
            tracing::info!(
                upnp_id = %upnp_id,
                "evicting duplicate plain UPnP renderer once idle (deferred)"
            );
            self.remove_renderer(&upnp_id);
        }
    }

    pub fn remove_renderer(&self, zone_id: &str) {
        if let Some(gena) = self.gena.read().unwrap_or_else(|e| e.into_inner()).clone() {
            gena.unwatch_renderer(zone_id);
        }
        self.deferred_twin_evictions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(oh, upnp)| oh != zone_id && upnp != zone_id);
        let removed = self
            .zones
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(zone_id);
        if let Some(zone) = removed {
            let (ctrl, flushed) = {
                let mut zi = zone.inner.lock().unwrap_or_else(|e| e.into_inner());
                let flushed =
                    listen::flush_active_listen(&mut zi, zone_id, listen::FlushReason::Interrupted);
                (Arc::clone(&zi.ctrl), flushed)
            };
            if let Some(rec) = flushed {
                self.record_play_event_async(rec);
            }
            if tokio::runtime::Handle::try_current().is_ok() {
                tokio::spawn(async move {
                    ctrl.close_session().await;
                });
            }
            self.refresh_zones();
        }
    }

    pub fn list_renderers(&self) -> Vec<RendererInfo> {
        let g = self.zones.read().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<RendererInfo> = g
            .values()
            .map(|z| {
                z.inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .ctrl
                    .info()
            })
            .collect();
        out.sort_by_key(|a| a.name.to_lowercase());
        out
    }

    pub fn list_renderers_by_kind(&self, kind: &str) -> Vec<RendererInfo> {
        self.list_renderers()
            .into_iter()
            .filter(|r| r.kind == kind)
            .collect()
    }

    pub fn is_zone_active(&self, zone_id: &str) -> bool {
        let Some(z) = self.get_zone(zone_id) else {
            return false;
        };
        let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
        matches!(
            PlaybackState::normalize(&zi.status.state),
            PlaybackState::Playing | PlaybackState::Buffering
        )
    }

    pub fn external_artwork_url(&self, zone_id: &str) -> Option<String> {
        let z = self.get_zone(zone_id)?;
        let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
        zi.external_artwork_url.clone()
    }

    /// Returns `(upstream_url, renderer_host)` for proxying LAN HTTPS cover art,
    /// allowing the HTTP handler to pin the upstream request to the zone's own renderer IP.
    pub fn external_artwork_target(&self, zone_id: &str) -> Option<(String, String)> {
        let z = self.get_zone(zone_id)?;
        let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
        let url = zi.external_artwork_url.clone()?;
        Some((url, zi.ctrl.info().host))
    }

    pub fn list_zones(&self) -> Vec<ZoneSnapshot> {
        let zones: Vec<(String, Arc<Zone>)> = {
            let g = self.zones.read().unwrap_or_else(|e| e.into_inner());
            g.iter().map(|(k, v)| (k.clone(), Arc::clone(v))).collect()
        };
        let mut out: Vec<ZoneSnapshot> = zones
            .into_iter()
            .map(|(id, z)| self.snapshot_zone(&id, &z))
            .filter(|s| !self.device_hidden(&s.device_identity))
            .collect();
        out.sort_by(|a, b| {
            a.renderer
                .name
                .to_lowercase()
                .cmp(&b.renderer.name.to_lowercase())
        });
        out
    }

    pub(crate) fn zone_media_preferences(
        &self,
        zone_id: &str,
    ) -> Result<(RendererInfo, AudioQuality)> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
        Ok((zi.ctrl.info(), zi.audio_quality))
    }

    pub fn zone_snapshot(&self, zone_id: &str) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        Ok(self.snapshot_zone(zone_id, &z))
    }

    pub(super) fn get_zone(&self, zone_id: &str) -> Option<Arc<Zone>> {
        self.zones
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(zone_id)
            .cloned()
    }

    fn events_active(&self, zone_id: &str, ctrl: &Arc<dyn Controller>) -> bool {
        if ctrl.push_connected() {
            return true;
        }
        self.gena
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|g| g.is_active(zone_id))
    }

    pub(super) fn snapshot_zone(&self, zone_id: &str, z: &Zone) -> ZoneSnapshot {
        let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut info = zi.ctrl.info();
        // Apply server-owned device overrides (name/icon) + surface identity/private.
        let device = Self::device_identity(&info);
        let settings = self.get_device_settings(&device);
        info.name = crate::device_naming::effective_name(
            settings.as_ref().and_then(|s| s.name.as_deref()),
            &info.name,
            zone_id,
        );
        let icon = settings
            .as_ref()
            .and_then(|s| s.icon.clone())
            .unwrap_or_else(|| default_icon(&info).to_string());
        let private = settings.as_ref().is_some_and(|s| s.private);
        let (cur_item_id, cur_track) = current_item_pair(&zi);
        if is_live_playback(&zi) {
            info.supports_seek = false;
        }
        let dur = playback_duration_sec(&zi, cur_track.as_ref());
        ZoneSnapshot {
            zone_id: zone_id.into(),
            renderer: info,
            revision: zi.revision,
            state: PlaybackState::normalize(&zi.status.state),
            position_sec: zi.status.position.as_secs_f64().round() as i32,
            position_updated_at: zi.position_updated_at,
            duration_sec: dur,
            volume: zi.status.volume,
            muted: zi.status.muted,
            queue: zi.queue.clone(),
            current_index: zi.current_index,
            current_item_id: cur_item_id,
            radio_stream_trace: cur_track.as_ref().and_then(|t| radio_trace(t, zone_id)),
            current_track: cur_track,
            audio_quality: zi.audio_quality,
            active_quality: zi.active_quality,
            shuffle: zi.shuffle,
            repeat: zi.repeat,
            gapless_armed: zi.next_preloaded,
            events_active: self.events_active(zone_id, &zi.ctrl),
            device_identity: device,
            icon,
            name_override: settings.as_ref().and_then(|s| s.name.clone()),
            icon_override: settings.as_ref().and_then(|s| s.icon.clone()),
            private,
        }
    }

    pub(super) fn make_playback_event(&self, zone_id: &str, zi: &ZoneInner) -> PlaybackEvent {
        let (cur_item_id, cur_track) = current_item_pair(zi);
        let dur = playback_duration_sec(zi, cur_track.as_ref());
        PlaybackEvent {
            zone_id: zone_id.into(),
            revision: zi.revision,
            state: PlaybackState::normalize(&zi.status.state),
            position_sec: zi.status.position.as_secs_f64().round() as i32,
            position_updated_at: zi.position_updated_at,
            server_time: Utc::now(),
            duration_sec: dur,
            current_index: zi.current_index,
            current_item_id: cur_item_id,
            radio_stream_trace: cur_track.as_ref().and_then(|t| radio_trace(t, zone_id)),
            current_track: cur_track,
            audio_quality: zi.audio_quality,
            active_quality: zi.active_quality,
            shuffle: zi.shuffle,
            repeat: zi.repeat,
            gapless_armed: zi.next_preloaded,
            events_active: self.events_active(zone_id, &zi.ctrl),
        }
    }

    pub(super) fn make_items_event(zone_id: &str, zi: &ZoneInner) -> ItemsEvent {
        let (cur_item_id, cur_track) = current_item_pair(zi);
        ItemsEvent {
            zone_id: zone_id.into(),
            revision: zi.revision,
            current_index: zi.current_index,
            current_item_id: cur_item_id,
            current_track: cur_track,
            items: zi.queue.clone(),
        }
    }

    pub(super) fn emit_zone_error(
        &self,
        zone_id: &str,
        code: &str,
        message: String,
        retryable: bool,
    ) {
        let id = format!("err-{}", self.err_seq.fetch_add(1, Ordering::Relaxed) + 1);
        self.emit(
            "zone.error",
            zone_id,
            &ZoneErrorEvent {
                id,
                zone_id: zone_id.into(),
                error: ZoneErrorPayload {
                    code: code.into(),
                    message,
                    retryable,
                },
                occurred_at: Utc::now(),
            },
        );
    }

    pub(super) fn wrap_tracks(&self, tracks: Vec<Track>) -> Vec<Item> {
        self.wrap_tracks_with_context(tracks, None)
    }

    pub(super) fn wrap_tracks_with_context(
        &self,
        tracks: Vec<Track>,
        source_context: Option<PlayContext>,
    ) -> Vec<Item> {
        tracks
            .into_iter()
            .map(|mut track| {
                track.radio_play_id = track.is_live().then(|| uuid_bytes(rand::random(), 4));
                Item {
                    item_id: format!("qi-{}", self.item_seq.fetch_add(1, Ordering::Relaxed) + 1),
                    track,
                    source_context,
                }
            })
            .collect()
    }

    fn media_base_url_for(&self, ctrl: &dyn Controller) -> String {
        if ctrl.prefer_relative_media() {
            String::new()
        } else {
            self.base_url_for(ctrl)
        }
    }

    fn radio_media_url(
        &self,
        ctrl: &dyn Controller,
        track: &Track,
        mime: &str,
        quality: AudioQuality,
        container: &str,
    ) -> String {
        let base = self.media_base_url_for(ctrl);
        const PATH_SEGMENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
            .remove(b'-')
            .remove(b'_')
            .remove(b'.')
            .remove(b'~');
        let id = percent_encoding::utf8_percent_encode(&track.external_id, PATH_SEGMENT);
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("mime", mime);
        if quality.is_opus() {
            query
                .append_pair("q", quality.as_str())
                .append_pair("c", container);
        }
        if let Some(trace) = radio_trace(track, &ctrl.info().id) {
            query.append_pair("trace", &trace);
        }
        let query = query.finish();
        format!("{base}/media/radio/{id}?{query}")
    }

    pub(super) async fn build_media_item(
        &self,
        track: &Track,
        ctrl: &Arc<dyn Controller>,
        requested_quality: AudioQuality,
    ) -> Result<(MediaItem, AudioQuality)> {
        if track.is_live() {
            if track.external_id.is_empty() {
                return Err(QueueError::CapabilityUnsupported(
                    "radio station has no catalog ID".into(),
                ));
            }
            let (quality, container) = resolve_radio_quality(
                track,
                &ctrl.info(),
                requested_quality,
                radio_transcode_available,
            )?;
            let mime = normalize_mime(&track.mime);
            let transcoded = quality.is_opus();
            return Ok((
                MediaItem {
                    id: track.id.clone(),
                    url: self.radio_media_url(ctrl.as_ref(), track, &mime, quality, container),
                    title: track.title.clone(),
                    artist: track.artist.clone(),
                    album: track.album.clone(),
                    album_art_url: track.artwork_url.clone(),
                    mime: if transcoded {
                        transcoded_mime(quality, container).into()
                    } else {
                        mime
                    },
                    live: true,
                    transcoded,
                    ..Default::default()
                },
                quality,
            ));
        }
        let info = ctrl.info();
        let tc = detect_transcoder();
        let (eff_q, container) =
            resolve_track_quality(requested_quality, track, &info, tc.available());
        let base = self.media_base_url_for(ctrl.as_ref());
        let path = self.project_artwork(&track.artwork_url);
        let artwork_url = if path.is_empty() {
            path
        } else {
            format!("{base}{path}")
        };

        let resolved = self
            .resolve_media_url(track, ctrl, &base, eff_q, container)
            .await?;

        Ok((
            MediaItem {
                id: track.id.clone(),
                url: resolved.url,
                title: track.title.clone(),
                artist: track.artist.clone(),
                album: track.album.clone(),
                album_art_url: artwork_url,
                track_number: track.track_number,
                mime: resolved.mime,
                duration: Duration::from_secs(track.duration_sec.max(0) as u64),
                size: if resolved.transcoded { 0 } else { track.size },
                sample_rate: track.sample_rate,
                bit_depth: track.bit_depth,
                channels: if track.channels > 0 {
                    track.channels
                } else {
                    2
                },
                seekable: resolved.seekable,
                live: false,
                transcoded: resolved.transcoded,
            },
            eff_q,
        ))
    }

    async fn resolve_media_url(
        &self,
        track: &Track,
        ctrl: &Arc<dyn Controller>,
        base: &str,
        eff_q: AudioQuality,
        container: &str,
    ) -> Result<ResolvedMedia> {
        let mut mime = track.mime.clone();
        let mut seekable = true;
        let mut transcoded = false;

        let url = if track.source == SOURCE_LOCAL {
            let ext = if track.ext.is_empty() {
                ".flac"
            } else {
                &track.ext
            };
            let mut u = format!("{base}/media/local/{}{ext}", track.id);
            if eff_q.needs_transcode() {
                append_transcode_params(&mut u, eff_q, container);
                mime = transcoded_mime(eff_q, container).into();
                seekable = eff_q == AudioQuality::Wav && !is_dsd_track(track);
                transcoded = true;
            }
            u
        } else if track.source == SOURCE_QOBUZ {
            let qid = qobuz_track_id(track);
            let delivery = ctrl.qobuz_delivery();
            let use_relay = eff_q.needs_transcode()
                || delivery == "force"
                || (delivery != "direct" && self.stream_mode() == StreamMode::Relay);
            if use_relay {
                let mut u = format!("{base}/media/qobuz/{qid}.flac");
                if eff_q.needs_transcode() {
                    append_transcode_params(&mut u, eff_q, container);
                    // Ask for the cheapest Qobuz format that still feeds this transcode
                    // well instead of always pulling the configured hi-res master.
                    if let Some(fid) = desired_qobuz_format(eff_q) {
                        u.push_str("&src=");
                        u.push_str(quality_label(fid));
                    }
                    mime = transcoded_mime(eff_q, container).into();
                    seekable = false;
                    transcoded = true;
                }
                u
            } else {
                let qb = self
                    .qobuz
                    .as_ref()
                    .ok_or_else(|| QueueError::Renderer("qobuz not configured".into()))?;
                let si = qb
                    .stream_url(qid)
                    .await
                    .map_err(|e| QueueError::Renderer(e.to_string()))?;
                mime = si.mime;
                si.url
            }
        } else {
            return Err(QueueError::Renderer(format!(
                "unsupported track source {:?}",
                track.source
            )));
        };

        if mime.is_empty() || mime == "audio/x-flac" {
            mime = "audio/flac".into();
        }
        check_endpoint_mime(&ctrl.info(), &mime)?;
        Ok(ResolvedMedia {
            url,
            mime,
            seekable,
            transcoded,
        })
    }
}

struct ResolvedMedia {
    url: String,
    mime: String,
    seekable: bool,
    transcoded: bool,
}

fn append_transcode_params(url: &mut String, eff_q: AudioQuality, container: &str) {
    url.push_str(&format!("?q={}", eff_q.as_str()));
    if !container.is_empty() {
        url.push_str(&format!("&c={container}"));
    }
}

#[cfg(test)]
impl Manager {
    pub(crate) fn test_advance_listen(&self, zone_id: &str, elapsed: Duration) {
        if let Some(z) = self.get_zone(zone_id) {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(active) = zi.active_listen.as_mut() {
                active.listened_ms = active
                    .listened_ms
                    .saturating_add(elapsed.as_millis() as u64);
            }
            let back = Instant::now() - Duration::from_secs(10);
            zi.loaded_at = back;
            zi.last_command_at = back;
        }
    }

    pub(crate) async fn test_poll_zone(self: &Arc<Self>, zone_id: &str) {
        if let Some(z) = self.get_zone(zone_id) {
            {
                let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
                zi.last_poll = Instant::now() - Duration::from_secs(120);
            }
            self.poll_one_zone(zone_id.to_string(), z).await;
        }
    }

    /// Force a zone's transport state for tests that gate on active playback.
    pub(crate) fn test_set_state(&self, zone_id: &str, state: &str) {
        if let Some(z) = self.get_zone(zone_id) {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            zi.status.state = state.into();
        }
    }
}

fn qobuz_track_id(track: &Track) -> i64 {
    if track.qobuz_track_id > 0 {
        track.qobuz_track_id
    } else {
        track
            .external_id
            .parse::<i64>()
            .or_else(|_| {
                track
                    .id
                    .strip_prefix("qobuz:")
                    .unwrap_or(&track.id)
                    .parse::<i64>()
            })
            .unwrap_or(0)
    }
}

fn uuid_bytes(mut bytes: [u8; 16], version: u8) -> [u8; 16] {
    bytes[6] = (bytes[6] & 0x0f) | (version << 4);
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes
}

/// A transferred item keeps its seed, but observations belong to a single renderer.
fn radio_trace(track: &Track, zone_id: &str) -> Option<String> {
    let digest = Sha256::new()
        .chain_update(track.radio_play_id?)
        .chain_update(zone_id)
        .finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    let hex = hex::encode(uuid_bytes(bytes, 8));
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

fn playback_duration_sec(zi: &ZoneInner, track: Option<&Track>) -> i32 {
    if track.is_some_and(Track::is_live) {
        0
    } else if !zi.status.duration.is_zero() {
        zi.status.duration.as_secs_f64().round() as i32
    } else {
        track.map_or(0, |t| t.duration_sec)
    }
}

pub(super) fn current_queue_track(zi: &ZoneInner) -> Option<&Track> {
    zi.queue
        .get(zi.current_index as usize)
        .map(|item| &item.track)
}

pub(super) fn is_live_playback(zi: &ZoneInner) -> bool {
    zi.external_track.is_none() && current_queue_track(zi).is_some_and(Track::is_live)
}

pub(super) fn current_item_pair(zi: &ZoneInner) -> (String, Option<Track>) {
    if let Some(ref ext) = zi.external_track {
        return (String::new(), Some(ext.clone()));
    }
    if zi.current_index >= 0 && (zi.current_index as usize) < zi.queue.len() {
        let it = &zi.queue[zi.current_index as usize];
        (it.item_id.clone(), Some(it.track.clone()))
    } else {
        (String::new(), None)
    }
}

pub(super) fn compute_next_index(zi: &ZoneInner) -> Option<i32> {
    if zi.queue.is_empty() {
        return None;
    }
    if zi.repeat == RepeatMode::One && zi.current_index >= 0 {
        return Some(zi.current_index);
    }
    let len = zi.queue.len() as i32;
    if zi.current_index + 1 < len {
        Some(zi.current_index + 1)
    } else if zi.repeat == RepeatMode::All {
        Some(0)
    } else {
        None
    }
}

/// Default icon key for a renderer, before any user override. Mirrors the web
/// `PROTOCOL_ICON` mapping so the server owns the effective icon.
fn default_icon(info: &RendererInfo) -> &'static str {
    match info.kind.as_str() {
        "cast" if is_cast_group(info) => "group",
        "cast" => "cast",
        "openhome" => "home",
        "player" => "laptop",
        _ => "speaker", // upnp / linkplay / other physical speakers
    }
}

/// A Cast group is a virtual device hosted by its leader, advertised via
/// mDNS with `md=Google Cast Group` (docs/cast-group-capabilities.md).
fn is_cast_group(info: &RendererInfo) -> bool {
    info.model.eq_ignore_ascii_case("Google Cast Group")
}

fn normalized_device_udn(id: &str) -> &str {
    let s = id.strip_prefix("openhome:").unwrap_or(id);
    s.strip_prefix("uuid:")
        .or_else(|| s.strip_prefix("UUID:"))
        .unwrap_or(s)
}

fn same_physical_device(a: &RendererInfo, b: &RendererInfo) -> bool {
    if !a.location.is_empty() && a.location == b.location {
        return true;
    }
    if !a.location.is_empty()
        && !b.location.is_empty()
        && let (Ok(ua), Ok(ub)) = (url::Url::parse(&a.location), url::Url::parse(&b.location))
        && ua.scheme() == ub.scheme()
        && ua.host() == ub.host()
        && ua.port_or_known_default() == ub.port_or_known_default()
    {
        return true;
    }
    if !a.host.is_empty() && a.host == b.host {
        let ua = normalized_device_udn(&a.id);
        let ub = normalized_device_udn(&b.id);
        if !ua.is_empty() && ua.eq_ignore_ascii_case(ub) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn renderer(kind: &str, model: &str) -> RendererInfo {
        RendererInfo {
            kind: kind.into(),
            model: model.into(),
            ..Default::default()
        }
    }

    #[test]
    fn cast_groups_get_the_group_icon() {
        assert_eq!(
            default_icon(&renderer("cast", "Google Cast Group")),
            "group"
        );
        // Case-insensitive: the mDNS `md` value is firmware-defined.
        assert_eq!(
            default_icon(&renderer("cast", "google cast group")),
            "group"
        );
    }

    #[test]
    fn single_cast_devices_keep_the_cast_icon() {
        assert_eq!(default_icon(&renderer("cast", "Nest Audio")), "cast");
        assert_eq!(default_icon(&renderer("cast", "")), "cast");
    }

    #[test]
    fn other_kinds_are_unaffected() {
        assert_eq!(
            default_icon(&renderer("openhome", "Google Cast Group")),
            "home"
        );
        assert_eq!(
            default_icon(&renderer("upnp", "WiiM Ultra Receiver")),
            "speaker"
        );
    }

    /// A dual-protocol device registered while its UPnP twin is playing must not
    /// keep both zones forever: the eviction is deferred and the poll-loop retry
    /// drops the twin once it goes idle.
    #[tokio::test]
    async fn deferred_twin_eviction_retries_once_the_upnp_twin_goes_idle() {
        use crate::upnp::{Controller, MediaItem, TransportStatus, UpnpError};
        use async_trait::async_trait;
        use std::time::Duration;

        /// Test renderer with a controller-reported transport state, so the
        /// 2s poll loop reads the same state the test sets (no racing).
        struct StateStub {
            info: RendererInfo,
            state: Mutex<String>,
        }
        #[async_trait]
        impl Controller for StateStub {
            fn info(&self) -> RendererInfo {
                self.info.clone()
            }
            fn local_ip(&self) -> String {
                "127.0.0.1".into()
            }
            async fn set_uri(&self, _: &MediaItem) -> std::result::Result<(), UpnpError> {
                Ok(())
            }
            async fn set_next_uri(&self, _: &MediaItem) -> std::result::Result<(), UpnpError> {
                Ok(())
            }
            async fn play(&self) -> std::result::Result<(), UpnpError> {
                Ok(())
            }
            async fn pause(&self) -> std::result::Result<(), UpnpError> {
                Ok(())
            }
            async fn stop(&self) -> std::result::Result<(), UpnpError> {
                Ok(())
            }
            async fn seek(&self, _: Duration) -> std::result::Result<(), UpnpError> {
                Ok(())
            }
            async fn set_volume(&self, _: i32) -> std::result::Result<(), UpnpError> {
                Ok(())
            }
            async fn set_mute(&self, _: bool) -> std::result::Result<(), UpnpError> {
                Ok(())
            }
            async fn status(&self) -> std::result::Result<TransportStatus, UpnpError> {
                Ok(TransportStatus {
                    state: self.state.lock().unwrap().clone(),
                    ..Default::default()
                })
            }
        }

        let cat = Catalog::new_in_memory(vec![]);
        let mgr = Manager::new(cat, None, 4320, StreamMode::Direct);
        // Same location => same_physical_device across the two protocols.
        let loc = "http://192.168.1.50:8090/desc.xml";
        let upnp = Arc::new(StateStub {
            info: RendererInfo {
                id: "upnp1".into(),
                kind: "upnp".into(),
                name: "WiiM".into(),
                location: loc.into(),
                ..Default::default()
            },
            state: Mutex::new("PLAYING".into()),
        });
        let oh = StateStub {
            info: RendererInfo {
                id: "oh1".into(),
                kind: "openhome".into(),
                name: "WiiM".into(),
                location: loc.into(),
                ..Default::default()
            },
            state: Mutex::new(String::new()),
        };

        mgr.register_renderer(Arc::clone(&upnp) as _);
        // The UPnP twin is actively playing: registering the OpenHome renderer
        // must defer eviction, keeping both zones.
        mgr.apply_device_event(crate::upnp::DeviceEvent {
            renderer_id: "upnp1".into(),
            service: "AVTransport".into(),
            has_state: true,
            state: "PLAYING".into(),
            ..Default::default()
        });
        mgr.register_renderer(Arc::new(oh));
        assert!(
            mgr.get_zone("upnp1").is_some(),
            "playing twin must not be evicted"
        );
        assert!(mgr.get_zone("oh1").is_some());

        // The twin goes idle; the next retry evicts it (this is what the poll
        // loop does every tick — nothing else re-enters dedup). Setting the
        // controller state and replaying the state event mirrors what polling
        // does between ticks.
        upnp.state.lock().unwrap().clear();
        mgr.apply_device_event(crate::upnp::DeviceEvent {
            renderer_id: "upnp1".into(),
            service: "AVTransport".into(),
            has_state: true,
            state: "STOPPED".into(),
            ..Default::default()
        });
        mgr.retry_deferred_evictions();
        assert!(
            mgr.get_zone("upnp1").is_none(),
            "idle twin is evicted on retry"
        );
        assert!(mgr.get_zone("oh1").is_some());

        // Nothing pending: a further retry is a harmless no-op.
        mgr.retry_deferred_evictions();
        assert!(mgr.get_zone("oh1").is_some());
        mgr.close();
    }
}
