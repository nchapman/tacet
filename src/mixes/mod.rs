//! Mixes — playlist-shaped artifacts defined by a seed artist and an optional
//! variation seed.
//!
//! A mix is a pure function of `(artist, variation)`: the radio engine builds a
//! station around the artist, and `variation` seeds its shuffle, so the same pair
//! resolves to the same tracklist across restarts as long as playback history and
//! sources are unchanged (cooldowns and skip feedback still apply — they keep
//! recently played tracks from reappearing). Generators are just producers of
//! `(artist, variation)` pairs; today's is [`daily`], which picks seed artists
//! from taste data and derives the variation from the local date and shelf
//! position.
//!
//! Mix ids are `<artist-slug>:<variation>`, so a mix resolves from its id alone
//! (no shelf state required): deep links survive day rotation and server
//! restarts. Ids issued by a shelf always resolve to the shelf's exact artist
//! name; bare ids fall back to slug resolution, which collapses punctuation and
//! accents ("AC/DC" vs "AC DC" share a slug) — fine for single-user deep links,
//! not a global identifier.

pub mod daily;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use chrono::{Local, NaiveDate};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::Mutex;

use crate::cache::{Namespaced, Ttl};
use crate::library::{FacetFilter, Track};
use crate::radio::{RadioEngine, RadioError, RadioRequest, RadioScope, RadioSeed};
use crate::recommend::RecommendService;

/// Tracks materialized per mix (radio station length).
const MIX_TRACK_LIMIT: usize = 30;

/// URL-safe slug for an artist name (ids and routes share this shape).
/// Lossy by design: punctuation and accents collapse to `-`, so distinct names
/// can collide. Shelf-issued ids carry exact artist names in the summary index;
/// only bare-id fallback relies on slug uniqueness.
pub fn artist_slug(name: &str) -> String {
    let mut slug = String::with_capacity(name.len());
    let mut last_dash = true;
    for ch in name.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "artist".to_string()
    } else {
        slug
    }
}

/// Canonical mix id: `<artist-slug>:<variation>`.
pub fn mix_id_for(artist_name: &str, variation: u64) -> String {
    format!("{}:{}", artist_slug(artist_name), variation)
}

/// Parse a mix id into its `(artist-slug, variation)` parts.
pub fn parse_mix_id(id: &str) -> Option<(&str, u64)> {
    let (slug, rest) = id.split_once(':')?;
    if slug.is_empty() || rest.is_empty() || rest.contains(':') {
        return None;
    }
    Some((slug, rest.parse().ok()?))
}

/// Daily mixes derive their variation from the local date and shelf position:
/// deterministic and unique per (day, position).
pub fn daily_variation(date: NaiveDate, position: usize) -> u64 {
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).expect("valid epoch");
    let days = (date - epoch).num_days().max(0) as u64;
    (days << 8) | (position as u64 & 0xFF)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MixSummary {
    /// Stable mix id: `<artist-slug>:<variation>`.
    pub id: String,
    /// Generator that produced the mix ("daily").
    pub source: String,
    /// 1-based position within the day's shelf.
    pub mix_number: usize,
    pub artist_name: String,
    pub artwork_url: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MixesResponse {
    pub date: String,
    pub mixes: Vec<MixSummary>,
}

/// Persistence lifetime for a day-scoped shelf. Shelves are only addressable on
/// their build date; the TTL reclaims superseded days shortly after rollover.
const MIX_PERSIST_TTL: Duration = Duration::from_secs(36 * 3600);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MixDetail {
    pub id: String,
    /// Generator label; falls back to "mix" for deep-linked ids the shelf no longer covers.
    pub source: String,
    /// 1-based shelf position when known (0 when resolved from a bare id).
    pub mix_number: usize,
    pub artist_name: String,
    pub artwork_url: String,
    /// The mix's materialized tracklist — previewed and played like a playlist.
    pub tracks: Vec<Track>,
}

#[derive(Clone, Debug, Error)]
pub enum MixError {
    #[error("mix not found: {0}")]
    NotFound(String),
    #[error("mix has no playable tracks")]
    Empty,
    #[error("mix unavailable: {0}")]
    Unavailable(String),
}

/// Lists generator shelves and resolves mixes by id.
/// Hard cap on cached mix details so client-supplied ids cannot grow the map
/// without bound; the oldest-built entry is evicted on overflow.
const MAX_DETAIL_ENTRIES: usize = 16;
/// After a daily shelf build yields nothing (engine ready but the artist pool is
/// empty), wait this long before re-running the full library scan, so a persistently
/// empty pool is not re-scanned per request.
const EMPTY_BUILD_BACKOFF: Duration = Duration::from_secs(10 * 60);

pub struct MixService {
    recommend: Arc<RecommendService>,
    /// Today's shelf, frozen once built. Rebuilds happen only on date rotation, so a
    /// mid-day engine readiness flip cannot reshuffle the day's mixes.
    daily_cache: Mutex<Option<CachedMixes>>,
    /// SQLite-backed shelf store (`home:` namespace); survives restarts so today's
    /// mixes are served without a rescan. `None` disables persistence.
    persistent: Option<Namespaced>,
    /// Summary index (id -> summary) fed by every shelf build; used to enrich
    /// details with source/position/artwork when the shelf still knows the id.
    summaries: Mutex<HashMap<String, MixSummary>>,
    /// Lazily built artist-slug -> display-name map for id resolution. A non-empty
    /// map means the catalog scan already ran (successfully or not); unknown slugs
    /// then never re-trigger the scan.
    artist_names: Mutex<HashMap<String, String>>,
    /// Set once the artist-name scan has been attempted (success or failure), so an
    /// empty/failed scan is never retried per request.
    artist_names_built: Mutex<bool>,
    details: DetailCache,
    /// When the last daily shelf build came back empty with the engine ready;
    /// suppresses the expensive rescan until the backoff elapses.
    empty_build_at: Mutex<Option<std::time::Instant>>,
}

type DetailResult = Result<Arc<MixDetail>, MixError>;

#[derive(Default)]
struct DetailCache {
    ready: std::sync::Mutex<VecDeque<Arc<MixDetail>>>,
    pending: crate::singleflight::SingleFlight<String, Arc<MixDetail>, MixError>,
}

impl DetailCache {
    async fn get_or_build(
        &self,
        id: &str,
        build: impl Future<Output = DetailResult>,
    ) -> DetailResult {
        let lookup = || {
            self.ready
                .lock()
                .unwrap()
                .iter()
                .find(|d| d.id == id)
                .cloned()
        };
        if let Some(hit) = lookup() {
            return Ok(hit);
        }
        self.pending
            .work_inline(id.to_owned(), async {
                // Another build may have completed between the lookup and joining the flight.
                if let Some(hit) = lookup() {
                    return Ok(hit);
                }
                let detail = build.await?;
                let mut ready = self.ready.lock().unwrap();
                if ready.len() == MAX_DETAIL_ENTRIES {
                    ready.pop_front();
                }
                ready.push_back(Arc::clone(&detail));
                Ok(detail)
            })
            .await
    }
}

struct CachedMixes {
    date: String,
    mixes: Vec<MixSummary>,
}

impl MixService {
    pub fn new(recommend: Arc<RecommendService>, persistent: Option<Namespaced>) -> Self {
        Self {
            recommend,
            daily_cache: Mutex::new(None),
            persistent,
            summaries: Mutex::new(HashMap::new()),
            artist_names: Mutex::new(HashMap::new()),
            artist_names_built: Mutex::new(false),
            details: DetailCache::default(),
            empty_build_at: Mutex::new(None),
        }
    }

    /// Reads today's persisted shelf, when one exists and belongs to `date`.
    fn persistent_shelf(&self, date: &str) -> Option<Vec<MixSummary>> {
        let ns = self.persistent.as_ref()?;
        let bytes = ns.get(&format!("mixes:{date}")).ok().flatten()?;
        let shelf: MixesResponse = serde_json::from_slice(&bytes).ok()?;
        if shelf.date != date {
            return None;
        }
        Some(shelf.mixes)
    }

    /// Best-effort write of a built shelf; failures log and never block serving.
    fn persist_shelf(&self, date: &str, mixes: &[MixSummary]) {
        let Some(ns) = self.persistent.as_ref() else {
            return;
        };
        let shelf = MixesResponse {
            date: date.to_string(),
            mixes: mixes.to_vec(),
        };
        match serde_json::to_vec(&shelf) {
            Ok(bytes) => {
                if let Err(e) = ns.set(
                    &format!("mixes:{date}"),
                    &bytes,
                    Ttl::After(MIX_PERSIST_TTL),
                ) {
                    tracing::warn!(error = %e, "failed to persist today's mixes shelf");
                }
            }
            Err(e) => tracing::warn!(error = %e, "failed to serialize mixes shelf"),
        }
    }

    /// Today's mixes. Once built, the shelf is frozen for the local day: rescans,
    /// enrichment, and engine readiness flips must not reshuffle it. Empty results
    /// are never frozen, but a repeatedly empty build backs off (see
    /// [`EMPTY_BUILD_BACKOFF`]) so a persistently empty artist pool does not
    /// re-trigger the full library scan on every request.
    pub async fn list(&self) -> Arc<MixesResponse> {
        // Only this daily shelf shares the lock: parallel requests reuse one artist-pool scan.
        let mut cache = self.daily_cache.lock().await;
        let today = Local::now().date_naive();
        let date = today.format("%Y-%m-%d").to_string();

        if let Some(hit) = cache.as_ref()
            && hit.date == date
        {
            return Arc::new(MixesResponse {
                date: date.clone(),
                mixes: hit.mixes.clone(),
            });
        }

        // Persistent layer: today's shelf, built by any earlier process. A stored
        // row implies an engine-ready build happened earlier today, so it is served
        // even while this process is still waiting for its own engine.
        if let Some(mixes) = self.persistent_shelf(&date) {
            *cache = Some(CachedMixes {
                date: date.clone(),
                mixes: mixes.clone(),
            });
            return Arc::new(MixesResponse { date, mixes });
        }

        // A persistently empty pool (engine loaded, no album embeddings yet) makes
        // every rebuild re-scan the whole library; serve empties during the backoff.
        if self
            .empty_build_at
            .lock()
            .await
            .is_some_and(|t| t.elapsed() < EMPTY_BUILD_BACKOFF)
        {
            return Arc::new(MixesResponse {
                date,
                mixes: Vec::new(),
            });
        }

        let Some(engine) = self.recommend.engine() else {
            // Nothing was scanned. Let the next request try as soon as the engine loads.
            return Arc::new(MixesResponse {
                date,
                mixes: Vec::new(),
            });
        };
        let mixes: Vec<_> =
            daily::generate(&self.recommend.catalog, &engine, &self.recommend, today)
                .into_iter()
                .map(|seed| MixSummary {
                    id: mix_id_for(&seed.artist_name, daily_variation(today, seed.mix_number)),
                    source: "daily".to_string(),
                    mix_number: seed.mix_number,
                    artist_name: seed.artist_name,
                    artwork_url: seed.artwork_url,
                })
                .collect();

        if mixes.is_empty() {
            // Do not freeze a failed/empty build for the day; retry after the backoff.
            *self.empty_build_at.lock().await = Some(std::time::Instant::now());
            return Arc::new(MixesResponse { date, mixes });
        }
        *self.empty_build_at.lock().await = None;

        let mut summaries = self.summaries.lock().await;
        for m in &mixes {
            summaries.insert(m.id.clone(), m.clone());
        }
        *cache = Some(CachedMixes {
            date: date.clone(),
            mixes: mixes.clone(),
        });
        self.persist_shelf(&date, &mixes);
        Arc::new(MixesResponse { date, mixes })
    }

    /// Resolve a mix into its materialized tracklist. The id fully determines the
    /// mix — `(artist, variation)` feeds a seeded radio build — so resolution needs
    /// no shelf state and is stable across restarts. Results are cached per id.
    pub async fn detail(&self, id: &str, radio: &RadioEngine) -> Result<Arc<MixDetail>, MixError> {
        let (slug, variation) = parse_mix_id(id).ok_or_else(|| MixError::NotFound(id.into()))?;
        self.details
            .get_or_build(id, async {
                Box::pin(self.build_detail(id, slug, variation, radio)).await
            })
            .await
    }

    async fn build_detail(
        &self,
        id: &str,
        slug: &str,
        variation: u64,
        radio: &RadioEngine,
    ) -> DetailResult {
        let mut summary = self.summaries.lock().await.get(id).cloned();
        if summary.is_none() {
            // Best-effort enrichment: a shelf build (cheap when cached) may know this
            // id, which gives the detail its generator label, position, and artwork.
            let _ = self.list().await;
            summary = self.summaries.lock().await.get(id).cloned();
        }
        let artist_name = match &summary {
            Some(s) => s.artist_name.clone(),
            None => self.artist_name_for_slug(slug).await,
        };
        let req = RadioRequest {
            seed: RadioSeed::Artist {
                id: artist_name.clone(),
            },
            limit: MIX_TRACK_LIMIT,
            scope: RadioScope::All,
            candidate_album_ids: Vec::new(),
            candidate_artist_ids: Vec::new(),
            variation_seed: Some(variation),
        };
        let station = radio.build_mix_station(req).await.map_err(|e| match e {
            RadioError::SeedNotFound(_) => MixError::NotFound(id.into()),
            RadioError::EmptyStation => MixError::Empty,
            RadioError::InvalidRequest(_) => MixError::Unavailable(e.to_string()),
        })?;
        Ok(Arc::new(MixDetail {
            id: id.to_string(),
            source: summary
                .as_ref()
                .map(|s| s.source.clone())
                .unwrap_or_else(|| "mix".to_string()),
            mix_number: summary.as_ref().map_or(0, |s| s.mix_number),
            artist_name: summary
                .as_ref()
                .map(|s| s.artist_name.clone())
                .unwrap_or_else(|| artist_name.clone()),
            artwork_url: summary
                .as_ref()
                .map(|s| s.artwork_url.clone())
                .unwrap_or_default(),
            tracks: station.tracks,
        }))
    }

    /// Display name for a mix id's artist slug. Library artists resolve through the
    /// catalog; unknown slugs fall back to the slug spelled with spaces, which lets
    /// Qobuz-side resolution try the name as-is.
    async fn artist_name_for_slug(&self, slug: &str) -> String {
        if let Some(name) = self.artist_names.lock().await.get(slug) {
            return name.clone();
        }
        let filter = FacetFilter {
            query: String::new(),
            source_type: String::new(),
            provider: String::new(),
            genre: String::new(),
            include_unavailable: true,
            limit: 200_000,
            offset: 0,
        };
        if !*self.artist_names_built.lock().await {
            let mut names = self.artist_names.lock().await;
            if let Ok((artists, _)) = self.recommend.catalog.list_artists(&filter) {
                for a in &artists {
                    names
                        .entry(artist_slug(&a.name))
                        .or_insert_with(|| a.name.clone());
                }
            }
            *self.artist_names_built.lock().await = true;
        }
        self.artist_names
            .lock()
            .await
            .get(slug)
            .cloned()
            .unwrap_or_else(|| slug.replace('-', " "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn startup_without_engine_does_not_back_off() {
        let dir = tempfile::tempdir().unwrap();
        let service = MixService::new(
            RecommendService::new(
                crate::library::Catalog::new_in_memory(vec![]),
                None,
                dir.path().into(),
                tokio_util::sync::CancellationToken::new(),
            ),
            None,
        );
        assert!(service.list().await.mixes.is_empty());
        assert!(service.empty_build_at.lock().await.is_none());
    }

    fn mem_cache() -> Arc<crate::cache::Cache> {
        crate::cache::Cache::open(":memory:", crate::cache::CacheOptions::default()).unwrap()
    }

    fn summary(id: &str) -> MixSummary {
        MixSummary {
            id: id.to_string(),
            source: "daily".to_string(),
            mix_number: 1,
            artist_name: "Artist One".to_string(),
            artwork_url: String::new(),
        }
    }

    fn mix_service(dir: &std::path::Path, persistent: Option<Namespaced>) -> MixService {
        MixService::new(
            RecommendService::new(
                crate::library::Catalog::new_in_memory(vec![]),
                None,
                dir.into(),
                tokio_util::sync::CancellationToken::new(),
            ),
            persistent,
        )
    }

    #[tokio::test]
    async fn persisted_shelf_is_served_without_a_rescan() {
        let dir = tempfile::tempdir().unwrap();
        let cache = mem_cache();
        let home = cache.namespace("home");
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        home.set(
            &format!("mixes:{today}"),
            &serde_json::to_vec(&MixesResponse {
                date: today.clone(),
                mixes: vec![summary("artist-one:1")],
            })
            .unwrap(),
            crate::cache::Ttl::Never,
        )
        .unwrap();

        let service = mix_service(dir.path(), Some(home));
        let got = service.list().await;
        assert_eq!(got.mixes.len(), 1);
        assert_eq!(
            got.mixes[0].id, "artist-one:1",
            "a persisted same-day shelf must be served without rescanning"
        );
    }

    #[tokio::test]
    async fn persisted_shelf_from_another_day_is_not_served() {
        let dir = tempfile::tempdir().unwrap();
        let cache = mem_cache();
        let home = cache.namespace("home");
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        home.set(
            &format!("mixes:{today}"),
            &serde_json::to_vec(&MixesResponse {
                date: "2020-01-01".to_string(),
                mixes: vec![summary("stale:1")],
            })
            .unwrap(),
            crate::cache::Ttl::Never,
        )
        .unwrap();

        let service = mix_service(dir.path(), Some(home));
        let got = service.list().await;
        assert!(
            got.mixes.iter().all(|m| m.id != "stale:1"),
            "a shelf whose stored date disagrees with its key must not be served"
        );
    }

    #[tokio::test]
    async fn empty_shelf_build_is_not_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let cache = mem_cache();
        let home = cache.namespace("home");
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();

        // No engine: the shelf builds empty and nothing may be frozen or written.
        let service = mix_service(dir.path(), Some(home.clone()));
        assert!(service.list().await.mixes.is_empty());
        assert!(home.get(&format!("mixes:{today}")).unwrap().is_none());
    }

    #[tokio::test]
    async fn built_shelf_persistence_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let cache = mem_cache();
        let home = cache.namespace("home");
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();

        let writer = mix_service(dir.path(), Some(home.clone()));
        writer.persist_shelf(&today, &[summary("artist-one:1")]);

        let bytes = home
            .get(&format!("mixes:{today}"))
            .unwrap()
            .expect("persist_shelf must write the shelf row");
        let back: MixesResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back.date, today);
        assert_eq!(back.mixes[0].id, "artist-one:1");

        // A cold service (empty in-memory slot) reads the shelf from the store.
        let reader = mix_service(dir.path(), Some(home));
        assert_eq!(reader.list().await.mixes[0].id, "artist-one:1");
    }

    fn detail(id: &str) -> Arc<MixDetail> {
        Arc::new(MixDetail {
            id: id.into(),
            source: "mix".into(),
            mix_number: 0,
            artist_name: String::new(),
            artwork_url: String::new(),
            tracks: vec![],
        })
    }

    #[tokio::test]
    async fn overlapping_details_build_once_per_id() {
        let cache = DetailCache::default();
        let (release, gate) = tokio::sync::oneshot::channel();
        let mut first = Box::pin(cache.get_or_build("a:1", async {
            gate.await.unwrap();
            Ok(detail("a:1"))
        }));
        assert!(futures_util::poll!(&mut first).is_pending());
        let mut second = Box::pin(cache.get_or_build("a:1", async { panic!("duplicate build") }));
        assert!(futures_util::poll!(&mut second).is_pending());
        assert_eq!(
            cache
                .get_or_build("b:1", async { Ok(detail("b:1")) })
                .await
                .unwrap()
                .id,
            "b:1"
        );
        release.send(()).unwrap();
        let result = first.await.unwrap();
        assert!(Arc::ptr_eq(&result, &second.await.unwrap()));
    }

    #[tokio::test]
    async fn cancelled_detail_builder_allows_waiter_to_retry() {
        let cache = DetailCache::default();
        let mut first = Box::pin(cache.get_or_build("a:1", std::future::pending()));
        assert!(futures_util::poll!(&mut first).is_pending());
        let mut waiter = Box::pin(cache.get_or_build("a:1", async { Ok(detail("a:1")) }));
        assert!(futures_util::poll!(&mut waiter).is_pending());
        drop(first);
        assert_eq!(waiter.await.unwrap().id, "a:1");
    }

    #[tokio::test]
    async fn failed_details_are_shared_but_not_cached() {
        let cache = DetailCache::default();
        let (release, gate) = tokio::sync::oneshot::channel();
        let mut first = Box::pin(cache.get_or_build("a:1", async {
            gate.await.unwrap();
            Err(MixError::Unavailable("offline".into()))
        }));
        assert!(futures_util::poll!(&mut first).is_pending());
        let mut waiter = Box::pin(cache.get_or_build("a:1", async { panic!("duplicate build") }));
        assert!(futures_util::poll!(&mut waiter).is_pending());
        release.send(()).unwrap();
        assert!(first.await.is_err());
        assert!(matches!(waiter.await, Err(MixError::Unavailable(msg)) if msg == "offline"));
        assert!(
            cache
                .get_or_build("a:1", async { Ok(detail("a:1")) })
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn detail_cache_evicts_oldest() {
        let cache = DetailCache::default();
        let oldest = cache
            .get_or_build("a:0", async { Ok(detail("a:0")) })
            .await
            .unwrap();
        for n in 1..=MAX_DETAIL_ENTRIES {
            let id = format!("a:{n}");
            cache
                .get_or_build(&id, async { Ok(detail(&id)) })
                .await
                .unwrap();
        }
        let rebuilt = cache
            .get_or_build("a:0", async { Ok(detail("a:0")) })
            .await
            .unwrap();
        assert!(!Arc::ptr_eq(&oldest, &rebuilt));
    }

    #[test]
    fn slugs_and_ids_round_trip() {
        assert_eq!(artist_slug("A Tribe Called Quest"), "a-tribe-called-quest");
        assert_eq!(artist_slug(" AC/DC "), "ac-dc");
        assert_eq!(artist_slug("!!!"), "artist");
        let id = mix_id_for("Fiona Apple", 42);
        assert_eq!(id, "fiona-apple:42");
        assert_eq!(parse_mix_id(&id), Some(("fiona-apple", 42)));
    }

    #[test]
    fn malformed_ids_are_rejected() {
        assert_eq!(parse_mix_id("no-colon"), None);
        assert_eq!(parse_mix_id(":42"), None);
        assert_eq!(parse_mix_id("a:1:2"), None);
        assert_eq!(parse_mix_id("a:xyz"), None);
    }

    #[test]
    fn daily_variations_are_unique_per_day_and_position() {
        let d1 = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
        assert_eq!(daily_variation(d1, 1), daily_variation(d1, 1));
        assert_ne!(daily_variation(d1, 1), daily_variation(d1, 2));
        assert_ne!(daily_variation(d1, 1), daily_variation(d2, 1));
    }
}
