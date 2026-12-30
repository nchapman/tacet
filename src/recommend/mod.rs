//! Unified recommendation service embedding `tacet-rec` and Qobuz.
//!
//! Works seamlessly across all configurations:
//! - 100% local library (with or without `tacet-rec` bundle)
//! - Qobuz-connected library (Pattern 1 hot path + Pattern 2 lazy Qobuz hydration)

pub mod bundle;
mod bundle_manifest;
pub mod dedup;
pub mod fusion;
pub mod local_candidates;
pub mod local_index;
pub mod profile;
pub mod resolver;
pub mod unified;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::Serialize;
use tacet_rec::{LoadOptions, RecommenderEngine, TasteProfile};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::library::{Catalog, PREF_REC_ENABLED, PREF_REC_VARIANT};
use crate::qobuz::Client as QobuzClient;

pub use bundle::{BundleVariant, DownloadProgress};
pub use local_index::{LocalAlbumRowIndex, LocalArtistRowIndex, LocalTrackRowIndex};
pub use profile::{CachedTasteProfile, TasteClusterSummary, TasteProfileSummary};
pub use unified::{
    SimilarMode, UnifiedAlbumsResponse, UnifiedArtistItem, UnifiedArtistsResponse,
    UnifiedTrackItem, UnifiedTracksResponse,
};

const IDLE_EVICT_TICK: Duration = Duration::from_secs(5 * 60);

type StatusCallback = Arc<dyn Fn(RecommendStatus) + Send + Sync>;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecommendStatus {
    pub enabled: bool,
    pub variant: BundleVariant,
    pub approx_size_mb: u64,
    pub bundle_ready: bool,
    pub loaded: bool,
    pub loading: bool,
    pub downloading: bool,
    pub has_vibe: bool,
    pub has_acarec: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_progress: Option<DownloadProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taste_profile: Option<TasteProfileSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Default)]
struct ServiceMeta {
    variant: BundleVariant,
    download_progress: Option<DownloadProgress>,
    last_error: Option<String>,
}

/// Caches both successful and empty/unmapped taste-profile builds for a `(generation, model_version)`
/// pair so an empty library does not repeat whole-catalog queries on every request.
struct CachedProfileState {
    generation: u64,
    model_version: String,
    built: Option<CachedTasteProfile>,
}

struct CachedIndex<T> {
    generation: u64,
    model_version: String,
    index: Arc<T>,
}

/// Catalog-only artist metadata cache (no model dependency), keyed by library generation.
struct CachedArtistMeta {
    generation: u64,
    meta: Arc<HashMap<String, local_index::LocalArtistMeta>>,
}

pub struct RecommendService {
    pub(crate) catalog: Arc<Catalog>,
    pub(crate) qobuz: Option<Arc<QobuzClient>>,
    models_dir: PathBuf,
    baked_dir: Option<PathBuf>,
    engine: RwLock<Option<Arc<RecommenderEngine>>>,
    taste_profile: RwLock<Option<CachedProfileState>>,
    local_track_index: RwLock<Option<CachedIndex<LocalTrackRowIndex>>>,
    local_album_index: RwLock<Option<CachedIndex<LocalAlbumRowIndex>>>,
    local_artist_index: RwLock<Option<CachedIndex<LocalArtistRowIndex>>>,
    local_artist_meta: RwLock<Option<CachedArtistMeta>>,
    local_index_build_lock: Mutex<()>,
    enabled: AtomicBool,
    loading: AtomicBool,
    downloading: AtomicBool,
    profile_refresh_in_flight: AtomicBool,
    profile_build: Mutex<()>,
    shutdown: CancellationToken,
    op_seq: AtomicU64,
    op_cancel: Mutex<CancellationToken>,
    op_lock: AsyncMutex<()>,
    meta: Mutex<ServiceMeta>,
    on_status: RwLock<Option<StatusCallback>>,
}

impl RecommendService {
    pub fn new(
        catalog: Arc<Catalog>,
        qobuz: Option<Arc<QobuzClient>>,
        models_dir: PathBuf,
        shutdown: CancellationToken,
    ) -> Arc<Self> {
        // Enabled by default; an explicit stored "false" (user opted out) is still honored.
        let saved_enabled = catalog
            .get_pref(PREF_REC_ENABLED)
            .ok()
            .flatten()
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(true);
        let saved_variant = catalog
            .get_pref(PREF_REC_VARIANT)
            .ok()
            .flatten()
            .and_then(|v| BundleVariant::parse(&v))
            .unwrap_or_default();

        let baked_dir = std::env::var("TACET_REC_BAKED_DIR")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let op_cancel = shutdown.child_token();
        Arc::new(Self {
            catalog,
            qobuz,
            models_dir,
            baked_dir,
            engine: RwLock::new(None),
            taste_profile: RwLock::new(None),
            local_track_index: RwLock::new(None),
            local_album_index: RwLock::new(None),
            local_artist_index: RwLock::new(None),
            local_artist_meta: RwLock::new(None),
            local_index_build_lock: Mutex::new(()),
            enabled: AtomicBool::new(saved_enabled),
            loading: AtomicBool::new(false),
            downloading: AtomicBool::new(false),
            profile_refresh_in_flight: AtomicBool::new(false),
            profile_build: Mutex::new(()),
            shutdown,
            op_seq: AtomicU64::new(0),
            op_cancel: Mutex::new(op_cancel),
            op_lock: AsyncMutex::new(()),
            meta: Mutex::new(ServiceMeta {
                variant: saved_variant,
                ..Default::default()
            }),
            on_status: RwLock::new(None),
        })
    }

    fn begin_operation(&self) -> (u64, CancellationToken) {
        let seq = self.op_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let fresh = self.shutdown.child_token();
        let prev = std::mem::replace(
            &mut *self.op_cancel.lock().unwrap_or_else(|e| e.into_inner()),
            fresh.clone(),
        );
        prev.cancel();
        (seq, fresh)
    }

    fn is_current_operation(&self, seq: u64, variant: BundleVariant) -> bool {
        self.enabled.load(Ordering::SeqCst)
            && self.op_seq.load(Ordering::SeqCst) == seq
            && self.variant() == variant
    }

    pub fn set_on_status<F>(&self, cb: F)
    where
        F: Fn(RecommendStatus) + Send + Sync + 'static,
    {
        *self.on_status.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(cb));
    }

    /// Starts background initialization (loads an already-verified bundle if enabled, or
    /// resumes/retries download & verification for missing or incomplete bundles) and spawns
    /// a periodic idle-ONNX timer.
    pub fn start(self: &Arc<Self>) {
        if self.enabled.load(Ordering::Relaxed) {
            let variant = self.variant();
            let (seq, cancel) = self.begin_operation();
            let svc = Arc::clone(self);
            if let Some(dir) = self.verified_bundle_dir(variant) {
                tokio::spawn(async move {
                    let _guard = svc.op_lock.lock().await;
                    if !svc.is_current_operation(seq, variant) {
                        return;
                    }
                    if let Err(e) = svc.load_bundle_dir(seq, variant, dir).await {
                        tracing::warn!(error = %e, "failed to load recommendation bundle on startup");
                    }
                });
            } else {
                // Missing, partial, or unverified bundle: verify/resume download before loading.
                tokio::spawn(async move {
                    svc.ensure_downloaded_and_loaded(seq, variant, cancel).await;
                });
            }
        }

        let svc = Arc::clone(self);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(IDLE_EVICT_TICK);
            ticker.tick().await; // skip immediate first tick
            loop {
                tokio::select! {
                    _ = svc.shutdown.cancelled() => break,
                    _ = ticker.tick() => {
                        if let Some(eng) = svc.engine() {
                            eng.evict_idle_onnx();
                        }
                    }
                }
            }
        });
    }

    pub fn variant(&self) -> BundleVariant {
        self.meta.lock().unwrap_or_else(|e| e.into_inner()).variant
    }

    pub(crate) fn home_model(&self) -> (bool, BundleVariant, Option<Arc<RecommenderEngine>>) {
        // Configuration and engine publication take this same lock first.
        let meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        let enabled = self.enabled();
        let engine = if enabled { self.engine() } else { None };
        (enabled, meta.variant, engine)
    }

    #[cfg(test)]
    pub(crate) fn install_fixture_engine(&self) -> tempfile::TempDir {
        let (engine, dir) = profile::tests::fixture_engine();
        *self.engine.write().unwrap() = Some(Arc::new(engine));
        self.taste_profile();
        dir
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    pub fn engine(&self) -> Option<Arc<RecommenderEngine>> {
        self.engine
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Cached local artist display metadata, rebuilt lazily when the library generation changes.
    /// Catalog-only (no model dependency), so it is available even without a loaded bundle.
    pub(crate) fn local_artist_meta(&self) -> Arc<HashMap<String, local_index::LocalArtistMeta>> {
        let cur_gen = self.catalog.catalog_generation();
        if let Some(existing) = self
            .local_artist_meta
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            && existing.generation == cur_gen
        {
            return Arc::clone(&existing.meta);
        }
        let _guard = self
            .local_index_build_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let cur_gen = self.catalog.catalog_generation();
        if let Some(existing) = self
            .local_artist_meta
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            && existing.generation == cur_gen
        {
            return Arc::clone(&existing.meta);
        }
        let built = Arc::new(local_index::build_local_artist_meta(&self.catalog));
        *self
            .local_artist_meta
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(CachedArtistMeta {
            generation: cur_gen,
            meta: Arc::clone(&built),
        });
        built
    }

    /// Drops all cached local row indexes (engine disabled or a new bundle loaded). They rebuild
    /// lazily on next use against the current `(generation, model_version)`.
    fn clear_local_indexes(&self) {
        *self
            .local_track_index
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;
        *self
            .local_album_index
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;
        *self
            .local_artist_index
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Returns the cached compact local-track row index for fast whole-library `tacet-rec`
    /// scoring, rebuilding lazily when the library generation or model version changes.
    /// Serialized via `local_track_index_build_lock` to prevent concurrent cold-cache stampedes.
    pub fn local_track_index(&self) -> Option<Arc<LocalTrackRowIndex>> {
        self.cached_local_index(&self.local_track_index, |eng| {
            local_index::build_local_track_row_index(&self.catalog, eng)
        })
    }

    /// Cached local album row index (exact `ReleaseGroup` + `Artist` fallback), rebuilt lazily
    /// when the library generation or loaded bundle version changes.
    pub fn local_album_index(&self) -> Option<Arc<LocalAlbumRowIndex>> {
        self.cached_local_index(&self.local_album_index, |eng| {
            local_index::build_local_album_row_index(&self.catalog, eng)
        })
    }

    /// Cached local artist row index, rebuilt lazily on library/model changes.
    pub fn local_artist_index(&self) -> Option<Arc<LocalArtistRowIndex>> {
        self.cached_local_index(&self.local_artist_index, |eng| {
            local_index::build_local_artist_row_index(&self.catalog, eng)
        })
    }

    /// Shared double-checked caching for the local row indexes. Serialized via
    /// `local_index_build_lock` to prevent concurrent cold-cache stampedes.
    fn cached_local_index<T>(
        &self,
        cell: &RwLock<Option<CachedIndex<T>>>,
        build: impl FnOnce(&RecommenderEngine) -> T,
    ) -> Option<Arc<T>> {
        let eng = self.engine()?;
        let cur_gen = self.catalog.catalog_generation();
        if let Some(existing) = cell.read().unwrap_or_else(|e| e.into_inner()).as_ref()
            && existing.generation == cur_gen
            && existing.model_version == eng.model_version
        {
            return Some(Arc::clone(&existing.index));
        }

        let _build_guard = self
            .local_index_build_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let cur_gen = self.catalog.catalog_generation();
        if let Some(existing) = cell.read().unwrap_or_else(|e| e.into_inner()).as_ref()
            && existing.generation == cur_gen
            && existing.model_version == eng.model_version
        {
            return Some(Arc::clone(&existing.index));
        }

        let built = Arc::new(build(&eng));
        *cell.write().unwrap_or_else(|e| e.into_inner()) = Some(CachedIndex {
            generation: cur_gen,
            model_version: eng.model_version.clone(),
            index: Arc::clone(&built),
        });
        Some(built)
    }

    /// Returns the cached whole-library `TasteProfile`, rebuilding lazily if the library
    /// generation or loaded bundle version changed (caching empty results too so unmapped
    /// libraries don't re-scan SQLite on every request).
    pub fn taste_profile(&self) -> Option<Arc<TasteProfile>> {
        // Both demand and prewarming use this gate. Recheck after admission:
        // a concurrent builder may have filled even an empty profile.
        let guard = self.profile_build.lock().unwrap_or_else(|e| e.into_inner());
        let eng = self.engine()?;
        let cur_gen = self.catalog.catalog_generation();
        if let Some(existing) = self
            .taste_profile
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            && existing.generation == cur_gen
            && existing.model_version == eng.model_version
        {
            return existing.built.as_ref().map(|c| Arc::clone(&c.profile));
        }
        let rebuilt = profile::build_library_taste_profile(&self.catalog, &eng);
        if !self
            .engine()
            .is_some_and(|current| Arc::ptr_eq(&current, &eng))
        {
            return None;
        }
        let out = rebuilt.as_ref().map(|c| Arc::clone(&c.profile));
        *self
            .taste_profile
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(CachedProfileState {
            generation: cur_gen,
            model_version: eng.model_version.clone(),
            built: rebuilt,
        });
        drop(guard);
        // Reaching here means the cache was stale (library generation or bundle version changed),
        // so push a fresh snapshot: the Settings profile shows per-cluster counts/weights that must
        // track the library, not merely whether clusters exist.
        self.emit_status();
        out
    }

    /// Rebuilds the cached whole-library `TasteProfile` on a blocking thread when the engine is
    /// loaded and the cache is missing or stale (library generation or bundle version changed),
    /// then pushes a fresh status snapshot so the Settings profile tracks library changes.
    pub fn refresh_taste_profile_if_stale(self: &Arc<Self>) {
        let Some(eng) = self.engine() else {
            return;
        };
        let cur_gen = self.catalog.catalog_generation();
        let is_current = self
            .taste_profile
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|s| s.generation == cur_gen && s.model_version == eng.model_version);
        if is_current {
            return;
        }
        // Dedup overlapping refreshes (e.g. a wait=true rescan racing the background rescan):
        // don't enqueue a blocking worker for every notification.
        if self
            .profile_refresh_in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let svc = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            svc.taste_profile();
            svc.profile_refresh_in_flight.store(false, Ordering::SeqCst);
        });
    }

    pub(crate) fn connected_qobuz(&self) -> Option<&QobuzClient> {
        self.qobuz.as_deref().filter(|q| q.is_connected())
    }

    pub fn status(&self) -> RecommendStatus {
        let meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        let ready = self.verified_bundle_dir(meta.variant).is_some();
        let eng = self.engine();
        let taste_summary = self
            .taste_profile
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|s| s.built.as_ref())
            .map(|t| t.summary.clone());

        RecommendStatus {
            enabled: self.enabled.load(Ordering::Relaxed),
            variant: meta.variant,
            approx_size_mb: meta.variant.approx_size_mb(),
            bundle_ready: ready,
            loaded: eng.is_some(),
            loading: self.loading.load(Ordering::Relaxed),
            downloading: self.downloading.load(Ordering::Relaxed),
            has_vibe: eng.as_deref().is_some_and(RecommenderEngine::has_vibe),
            has_acarec: eng.as_deref().is_some_and(RecommenderEngine::has_acarec),
            model_version: eng.as_deref().map(|e| e.model_version.clone()),
            download_progress: meta.download_progress.clone(),
            taste_profile: taste_summary,
            last_error: meta.last_error.clone(),
        }
    }

    fn emit_status(&self) {
        let cb = self
            .on_status
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(cb) = cb {
            cb(self.status());
        }
    }

    /// Enables or disables the embedded `tacet-rec` engine, optionally switching variants
    /// and kicking off an async download + load when enabled.
    pub fn set_config(
        self: &Arc<Self>,
        enabled: bool,
        variant: Option<BundleVariant>,
    ) -> RecommendStatus {
        let (target_variant, seq, cancel) = {
            let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            if !enabled || variant.is_some_and(|v| v != meta.variant) {
                // Never advertise the previous engine under a new model identity.
                *self.engine.write().unwrap_or_else(|e| e.into_inner()) = None;
                *self
                    .taste_profile
                    .write()
                    .unwrap_or_else(|e| e.into_inner()) = None;
            }
            if let Some(v) = variant {
                meta.variant = v;
                let _ = self.catalog.set_pref(PREF_REC_VARIANT, v.as_str());
            }
            meta.last_error = None;
            self.enabled.store(enabled, Ordering::SeqCst);
            let (seq, cancel) = self.begin_operation();
            (meta.variant, seq, cancel)
        };

        let _ = self
            .catalog
            .set_pref(PREF_REC_ENABLED, if enabled { "true" } else { "false" });

        if !enabled {
            self.clear_local_indexes();
            self.meta
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .download_progress = None;
            self.emit_status();
            return self.status();
        }

        // Kick off download (if needed) + load in background; any superseded operation is cancelled
        // above and serialized via `op_lock` so the latest requested variant always wins.
        let svc = Arc::clone(self);
        tokio::spawn(async move {
            svc.ensure_downloaded_and_loaded(seq, target_variant, cancel)
                .await;
        });

        self.emit_status();
        self.status()
    }

    /// Resolves a verified bundle directory for `variant`, preferring the writable models dir
    /// and falling back to a read-only baked bundle (e.g. pre-downloaded into the Docker image
    /// via `TACET_REC_BAKED_DIR`) so the default model needs no runtime download.
    fn verified_bundle_dir(&self, variant: BundleVariant) -> Option<PathBuf> {
        resolve_verified_bundle_dir(&self.models_dir, self.baked_dir.as_deref(), variant)
    }

    async fn ensure_downloaded_and_loaded(
        self: Arc<Self>,
        seq: u64,
        variant: BundleVariant,
        cancel: CancellationToken,
    ) {
        let _guard = self.op_lock.lock().await;
        if !self.is_current_operation(seq, variant) {
            return;
        }

        let mut dir = bundle::variant_dir(&self.models_dir, variant);
        if let Some(verified) = self.verified_bundle_dir(variant) {
            dir = verified;
        } else {
            self.downloading.store(true, Ordering::SeqCst);
            self.emit_status();

            let svc_prog = Arc::clone(&self);
            let res = bundle::download_bundle(&self.models_dir, variant, &cancel, |prog| {
                if svc_prog.is_current_operation(seq, variant) {
                    {
                        let mut meta = svc_prog.meta.lock().unwrap_or_else(|e| e.into_inner());
                        meta.download_progress = Some(prog);
                    }
                    svc_prog.emit_status();
                }
            })
            .await;

            self.downloading.store(false, Ordering::SeqCst);
            {
                let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
                meta.download_progress = None;
                if let Err(ref e) = res
                    && self.is_current_operation(seq, variant)
                {
                    meta.last_error = Some(e.clone());
                }
            }
            if let Err(e) = res {
                if self.is_current_operation(seq, variant) {
                    tracing::warn!(error = %e, variant = variant.as_str(), "bundle download failed");
                }
                self.emit_status();
                return;
            }
        }

        if !self.is_current_operation(seq, variant) {
            self.emit_status();
            return;
        }

        if let Err(e) = self.load_bundle_dir(seq, variant, dir).await {
            tracing::warn!(error = %e, "failed to load recommendation bundle");
        }
    }

    async fn load_bundle_dir(
        &self,
        seq: u64,
        variant: BundleVariant,
        dir: PathBuf,
    ) -> Result<(), String> {
        if !self.is_current_operation(seq, variant) {
            return Ok(());
        }
        self.loading.store(true, Ordering::SeqCst);
        self.emit_status();

        let catalog = Arc::clone(&self.catalog);
        let res = tokio::task::spawn_blocking(move || {
            let opts = LoadOptions::embedded(bundle::default_onnx_lifecycle());
            let eng = RecommenderEngine::load_with_options(&dir, &opts)
                .map_err(|e| format!("load recommender bundle: {e}"))?;
            let eng = Arc::new(eng);
            let generation = catalog.catalog_generation();
            let taste = CachedProfileState {
                generation,
                model_version: eng.model_version.clone(),
                built: profile::build_library_taste_profile(&catalog, &eng),
            };
            Ok::<_, String>((eng, taste))
        })
        .await
        .map_err(|e| format!("recommender loader panicked: {e}"))
        .and_then(|r| r);

        self.loading.store(false, Ordering::SeqCst);
        // Re-check after the blocking load returns: if the user disabled or switched variants
        // while `load_with_options` was running, discard the newly loaded engine cleanly.
        if !self.is_current_operation(seq, variant) {
            self.emit_status();
            return Ok(());
        }

        match res {
            Ok((eng, taste)) => {
                tracing::info!(
                    model = %eng.model_version,
                    taste_clusters = taste.built.as_ref().map_or(0, |t| t.summary.clusters.len()),
                    taste_items = taste.built.as_ref().map_or(0, |t| t.summary.item_count),
                    "recommendation engine ready"
                );
                // A config switch can land after the load's first check.
                let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
                if !self.enabled()
                    || self.op_seq.load(Ordering::SeqCst) != seq
                    || meta.variant != variant
                {
                    return Ok(());
                }
                let prev_engine = self
                    .engine
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .replace(eng);
                *self
                    .taste_profile
                    .write()
                    .unwrap_or_else(|e| e.into_inner()) = Some(taste);
                meta.last_error = None;
                drop(meta);
                self.clear_local_indexes();
                // Release old mmap/SQLite handles before pruning inactive bundle directories.
                drop(prev_engine);
                self.emit_status();
                if self.is_current_operation(seq, variant) {
                    let models_dir = self.models_dir.clone();
                    tokio::task::spawn_blocking(move || {
                        bundle::cleanup_other_bundles(&models_dir, variant);
                    });
                }
                Ok(())
            }
            Err(e) => {
                self.meta
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .last_error = Some(e.clone());
                self.emit_status();
                Err(e)
            }
        }
    }

    // -----------------------------------------------------------------------
    // Unified Recommendation APIs
    // -----------------------------------------------------------------------

    pub async fn similar_albums(
        &self,
        album_id: &str,
        limit: usize,
        mode: SimilarMode,
    ) -> UnifiedAlbumsResponse {
        unified::similar_albums(self, album_id, limit, mode).await
    }

    pub async fn similar_artists(
        &self,
        artist_name: &str,
        qobuz_artist_id: Option<i64>,
        limit: usize,
        mode: SimilarMode,
    ) -> UnifiedArtistsResponse {
        unified::similar_artists(self, artist_name, qobuz_artist_id, limit, mode).await
    }

    pub async fn similar_tracks(
        &self,
        track_id: &str,
        limit: usize,
        mode: SimilarMode,
    ) -> UnifiedTracksResponse {
        unified::similar_tracks(self, track_id, limit, mode).await
    }

    /// Reranks a discover shelf's albums in place against the cached `TasteProfile`, if ready.
    pub fn rerank_discover_albums(&self, albums: &mut [crate::library::Album]) {
        if let (Some(eng), Some(prof)) = (self.engine(), self.taste_profile()) {
            profile::rerank_albums_by_profile(albums, &eng, &prof);
        }
    }
}

/// Prefers a verified bundle in the writable `models_dir`, falling back to a read-only baked
/// bundle (e.g. pre-downloaded into the Docker image via `TACET_REC_BAKED_DIR`) so the default
/// model needs no runtime download. Returns `None` when neither location holds a verified bundle.
fn resolve_verified_bundle_dir(
    models_dir: &std::path::Path,
    baked_dir: Option<&std::path::Path>,
    variant: BundleVariant,
) -> Option<PathBuf> {
    let dir = bundle::variant_dir(models_dir, variant);
    if bundle::bundle_verified(&dir, variant) {
        return Some(dir);
    }
    if let Some(baked) = baked_dir {
        let bdir = bundle::variant_dir(baked, variant);
        if bundle::bundle_verified(&bdir, variant) {
            return Some(bdir);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes a bundle that passes `bundle_verified`: every manifest file at its exact size plus
    /// the pinned-revision stamp. Uses sparse files so the multi-hundred-MB manifest costs no disk.
    fn write_verified_bundle(base: &std::path::Path, variant: BundleVariant) -> PathBuf {
        let dir = bundle::variant_dir(base, variant);
        for spec in variant.manifest() {
            let path = dir.join(spec.rel_path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::File::create(&path)
                .unwrap()
                .set_len(spec.size)
                .unwrap();
        }
        std::fs::write(
            dir.join(".verified-rev"),
            format!("{}\n", bundle_manifest::HF_REVISION),
        )
        .unwrap();
        dir
    }

    #[test]
    fn resolver_prefers_models_dir_then_baked_dir() {
        let models = tempfile::tempdir().unwrap();
        let baked = tempfile::tempdir().unwrap();
        let variant = BundleVariant::Mini;

        // Neither present: nothing to load.
        assert!(resolve_verified_bundle_dir(models.path(), Some(baked.path()), variant).is_none());

        // Baked-only (the Docker default): loads the read-only baked bundle, no download.
        let baked_dir = write_verified_bundle(baked.path(), variant);
        assert_eq!(
            resolve_verified_bundle_dir(models.path(), Some(baked.path()), variant),
            Some(baked_dir)
        );

        // A verified writable bundle wins over the baked one (e.g. a debug re-download).
        let models_dir = write_verified_bundle(models.path(), variant);
        assert_eq!(
            resolve_verified_bundle_dir(models.path(), Some(baked.path()), variant),
            Some(models_dir.clone())
        );

        // No baked dir configured: only the models dir is considered.
        assert_eq!(
            resolve_verified_bundle_dir(models.path(), None, variant),
            Some(models_dir)
        );
    }

    #[test]
    fn resolver_ignores_unverified_baked_bundle() {
        let models = tempfile::tempdir().unwrap();
        let baked = tempfile::tempdir().unwrap();
        let variant = BundleVariant::Mini;

        // All files present at the right sizes, but no verified-revision stamp: not trusted.
        let dir = bundle::variant_dir(baked.path(), variant);
        for spec in variant.manifest() {
            let path = dir.join(spec.rel_path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::File::create(&path)
                .unwrap()
                .set_len(spec.size)
                .unwrap();
        }
        assert!(resolve_verified_bundle_dir(models.path(), Some(baked.path()), variant).is_none());
    }

    #[test]
    fn disabled_home_identity_excludes_the_outgoing_model() {
        let service = RecommendService::new(
            Catalog::new_in_memory(vec![]),
            None,
            Default::default(),
            CancellationToken::new(),
        );
        let _dir = service.install_fixture_engine();
        assert!(service.home_model().2.is_some());
        // Capture after the opt-out flag flips but before the old engine drops.
        service.enabled.store(false, Ordering::SeqCst);
        let (enabled, _, engine) = service.home_model();
        assert!(!enabled && engine.is_none());
    }

    #[test]
    fn recommendations_enabled_by_default_but_honors_opt_out() {
        let dir = tempfile::tempdir().unwrap();
        let service = |pref: Option<&str>| {
            let cat = Catalog::new_in_memory(vec![]);
            if let Some(v) = pref {
                cat.set_pref(PREF_REC_ENABLED, v).unwrap();
            }
            RecommendService::new(
                cat,
                None,
                dir.path().to_path_buf(),
                CancellationToken::new(),
            )
        };

        assert!(
            service(None).status().enabled,
            "enabled by default when no preference is stored"
        );
        assert!(service(Some("true")).status().enabled);
        assert!(
            !service(Some("false")).status().enabled,
            "an explicit opt-out is honored"
        );
        assert!(!service(Some("0")).status().enabled);
    }
}
