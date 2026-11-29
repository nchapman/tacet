//! Unified recommendation service embedding `tacet-rec`, `SonicIndex`, and Qobuz.
//!
//! Works seamlessly across all configurations:
//! - 100% local library (with or without `tacet-rec` bundle, with or without Sonic analysis)
//! - Qobuz-connected library (Pattern 1 hot path + Pattern 2 lazy Qobuz hydration)

pub mod bundle;
pub mod for_you;
pub mod fusion;
pub mod local_index;
pub mod profile;
pub mod resolver;
pub mod unified;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::Serialize;
use tacet_rec::{LoadOptions, RecommenderEngine, TasteProfile};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::library::{Catalog, PREF_REC_ENABLED, PREF_REC_VARIANT};
use crate::qobuz::Client as QobuzClient;
use crate::sonic::SonicIndex;

pub use bundle::{BundleVariant, DownloadProgress};
pub use for_you::{ForYouResponse, ForYouSource};
pub use local_index::{LocalIndexStats, LocalRecIndex};
pub use profile::{CachedTasteProfile, TasteClusterSummary, TasteProfileSummary};
pub use unified::{
    SimilarMode, UnifiedAlbumsResponse, UnifiedArtistItem, UnifiedArtistsResponse,
    UnifiedTrackItem, UnifiedTracksResponse,
};

const IDLE_EVICT_TICK: Duration = Duration::from_secs(5 * 60);
const MAX_CONCURRENT_QOBUZ_RESOLVES: usize = 6;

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
    pub local_index: Option<LocalIndexStats>,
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

pub struct RecommendService {
    pub(crate) catalog: Arc<Catalog>,
    pub(crate) qobuz: Option<Arc<QobuzClient>>,
    pub(crate) sonic: Arc<SonicIndex>,
    pub(crate) qobuz_resolve_sem: Arc<Semaphore>,
    models_dir: PathBuf,
    engine: RwLock<Option<Arc<RecommenderEngine>>>,
    local_index: RwLock<Option<Arc<LocalRecIndex>>>,
    taste_profile: RwLock<Option<CachedTasteProfile>>,
    for_you_cache: RwLock<HashMap<ForYouSource, for_you::CachedForYou>>,
    enabled: AtomicBool,
    loading: AtomicBool,
    downloading: AtomicBool,
    shutdown: CancellationToken,
    meta: Mutex<ServiceMeta>,
    on_status: RwLock<Option<StatusCallback>>,
}

impl RecommendService {
    pub fn new(
        catalog: Arc<Catalog>,
        qobuz: Option<Arc<QobuzClient>>,
        sonic: Arc<SonicIndex>,
        models_dir: PathBuf,
        shutdown: CancellationToken,
    ) -> Arc<Self> {
        let saved_enabled = catalog
            .get_pref(PREF_REC_ENABLED)
            .ok()
            .flatten()
            .is_some_and(|v| {
                matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
            });
        let saved_variant = catalog
            .get_pref(PREF_REC_VARIANT)
            .ok()
            .flatten()
            .and_then(|v| BundleVariant::parse(&v))
            .unwrap_or_default();

        Arc::new(Self {
            catalog,
            qobuz,
            sonic,
            qobuz_resolve_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_QOBUZ_RESOLVES)),
            models_dir,
            engine: RwLock::new(None),
            local_index: RwLock::new(None),
            taste_profile: RwLock::new(None),
            for_you_cache: RwLock::new(HashMap::new()),
            enabled: AtomicBool::new(saved_enabled),
            loading: AtomicBool::new(false),
            downloading: AtomicBool::new(false),
            shutdown,
            meta: Mutex::new(ServiceMeta {
                variant: saved_variant,
                ..Default::default()
            }),
            on_status: RwLock::new(None),
        })
    }

    pub fn set_on_status<F>(&self, cb: F)
    where
        F: Fn(RecommendStatus) + Send + Sync + 'static,
    {
        *self.on_status.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(cb));
    }

    /// Starts background initialization (loads already-downloaded bundle if enabled) and
    /// spawns a periodic idle-ONNX eviction timer.
    pub fn start(self: &Arc<Self>) {
        if self.enabled.load(Ordering::Relaxed) {
            let dir = bundle::variant_dir(&self.models_dir, self.variant());
            if bundle::bundle_ready(&dir) {
                let svc = Arc::clone(self);
                tokio::spawn(async move {
                    if let Err(e) = svc.load_bundle_dir(dir).await {
                        tracing::warn!(error = %e, "failed to load recommendation bundle on startup");
                    }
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

    pub fn engine(&self) -> Option<Arc<RecommenderEngine>> {
        self.engine
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns the cached `LocalRecIndex`, rebuilding lazily if the library changed.
    pub fn local_index(&self) -> Option<Arc<LocalRecIndex>> {
        let eng = self.engine()?;
        let cur_gen = self.catalog.catalog_generation();
        if let Some(existing) = self
            .local_index
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            && existing.generation == cur_gen
        {
            return Some(existing);
        }
        let rebuilt = Arc::new(LocalRecIndex::build(&self.catalog, &eng));
        *self.local_index.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&rebuilt));
        Some(rebuilt)
    }

    /// Returns the cached whole-library `TasteProfile`, rebuilding lazily if the library
    /// generation or loaded bundle version changed.
    pub fn taste_profile(&self) -> Option<Arc<TasteProfile>> {
        self.taste_profile_with_rgids().map(|(p, _)| p)
    }

    pub(crate) fn taste_profile_with_rgids(&self) -> Option<(Arc<TasteProfile>, Vec<String>)> {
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
            return Some((
                Arc::clone(&existing.profile),
                existing.library_rgids.clone(),
            ));
        }
        let rebuilt = profile::build_library_taste_profile(&self.catalog, &eng);
        let out = rebuilt
            .as_ref()
            .map(|c| (Arc::clone(&c.profile), c.library_rgids.clone()));
        *self
            .taste_profile
            .write()
            .unwrap_or_else(|e| e.into_inner()) = rebuilt;
        out
    }

    pub(crate) fn cached_for_you(
        &self,
        source: ForYouSource,
        generation: u64,
        model_version: &str,
    ) -> Option<Vec<crate::library::Album>> {
        let cache = self.for_you_cache.read().unwrap_or_else(|e| e.into_inner());
        let entry = cache.get(&source)?;
        if entry.generation == generation && entry.model_version == model_version {
            Some(entry.items.clone())
        } else {
            None
        }
    }

    pub(crate) fn put_cached_for_you(
        &self,
        source: ForYouSource,
        generation: u64,
        model_version: String,
        items: Vec<crate::library::Album>,
    ) {
        self.for_you_cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                source,
                for_you::CachedForYou {
                    generation,
                    model_version,
                    items,
                },
            );
    }

    pub(crate) fn connected_qobuz(&self) -> Option<&QobuzClient> {
        self.qobuz.as_deref().filter(|q| q.is_connected())
    }

    pub fn status(&self) -> RecommendStatus {
        let meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        let dir = bundle::variant_dir(&self.models_dir, meta.variant);
        let ready = bundle::bundle_ready(&dir);
        let eng = self.engine();
        let lidx_stats = self
            .local_index
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|l| l.stats.clone());
        let taste_summary = self
            .taste_profile
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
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
            local_index: lidx_stats,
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
        let target_variant = {
            let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(v) = variant {
                meta.variant = v;
                let _ = self.catalog.set_pref(PREF_REC_VARIANT, v.as_str());
            }
            meta.last_error = None;
            meta.variant
        };

        self.enabled.store(enabled, Ordering::Relaxed);
        let _ = self
            .catalog
            .set_pref(PREF_REC_ENABLED, if enabled { "true" } else { "false" });

        if !enabled {
            *self.engine.write().unwrap_or_else(|e| e.into_inner()) = None;
            *self.local_index.write().unwrap_or_else(|e| e.into_inner()) = None;
            *self
                .taste_profile
                .write()
                .unwrap_or_else(|e| e.into_inner()) = None;
            self.for_you_cache
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            self.emit_status();
            return self.status();
        }

        // Kick off download (if needed) + load in background
        let svc = Arc::clone(self);
        tokio::spawn(async move {
            svc.ensure_downloaded_and_loaded(target_variant).await;
        });

        self.emit_status();
        self.status()
    }

    async fn ensure_downloaded_and_loaded(self: Arc<Self>, variant: BundleVariant) {
        let dir = bundle::variant_dir(&self.models_dir, variant);
        if !bundle::bundle_ready(&dir) {
            if self
                .downloading
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return;
            }
            self.emit_status();

            let svc_prog = Arc::clone(&self);
            let res = bundle::download_bundle(&self.models_dir, variant, &self.shutdown, |prog| {
                {
                    let mut meta = svc_prog.meta.lock().unwrap_or_else(|e| e.into_inner());
                    meta.download_progress = Some(prog);
                }
                svc_prog.emit_status();
            })
            .await;

            self.downloading.store(false, Ordering::SeqCst);
            {
                let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
                meta.download_progress = None;
                if let Err(ref e) = res {
                    meta.last_error = Some(e.clone());
                }
            }
            if let Err(e) = res {
                tracing::warn!(error = %e, variant = variant.as_str(), "bundle download failed");
                self.emit_status();
                return;
            }
        }

        if !self.enabled.load(Ordering::Relaxed) {
            self.emit_status();
            return;
        }

        if let Err(e) = self.load_bundle_dir(dir).await {
            tracing::warn!(error = %e, "failed to load recommendation bundle");
        }
    }

    async fn load_bundle_dir(&self, dir: PathBuf) -> Result<(), String> {
        if self
            .loading
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Ok(());
        }
        self.emit_status();

        let catalog = Arc::clone(&self.catalog);
        let res = tokio::task::spawn_blocking(move || {
            let opts = LoadOptions::embedded(bundle::default_onnx_lifecycle());
            let eng = RecommenderEngine::load_with_options(&dir, &opts)
                .map_err(|e| format!("load recommender bundle: {e}"))?;
            let eng = Arc::new(eng);
            let taste = profile::build_library_taste_profile(&catalog, &eng);
            Ok::<_, String>((eng, taste))
        })
        .await
        .map_err(|e| format!("recommender loader panicked: {e}"))
        .and_then(|r| r);

        self.loading.store(false, Ordering::SeqCst);
        match res {
            Ok((eng, taste)) => {
                tracing::info!(
                    model = %eng.model_version,
                    taste_clusters = taste.as_ref().map_or(0, |t| t.summary.clusters.len()),
                    taste_items = taste.as_ref().map_or(0, |t| t.summary.item_count),
                    "recommendation engine ready"
                );
                *self.engine.write().unwrap_or_else(|e| e.into_inner()) = Some(eng);
                *self.local_index.write().unwrap_or_else(|e| e.into_inner()) = None;
                *self
                    .taste_profile
                    .write()
                    .unwrap_or_else(|e| e.into_inner()) = taste;
                self.for_you_cache
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear();
                self.meta
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .last_error = None;
                self.emit_status();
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

    pub async fn vibe_tracks(
        &self,
        prompt: &str,
        limit: usize,
    ) -> Result<UnifiedTracksResponse, String> {
        unified::vibe_tracks(self, prompt, limit).await
    }

    pub async fn for_you_albums(&self, source: ForYouSource, limit: usize) -> ForYouResponse {
        for_you::for_you_albums(self, source, limit).await
    }

    /// Reranks a discover shelf's albums in place against the cached `TasteProfile`, if ready.
    pub fn rerank_discover_albums(&self, albums: &mut [crate::library::Album]) {
        if let (Some(eng), Some(prof)) = (self.engine(), self.taste_profile()) {
            profile::rerank_albums_by_profile(albums, &eng, &prof);
        }
    }
}
