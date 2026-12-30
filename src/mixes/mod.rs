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
use crate::dailypicks::HomeSession;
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
    /// A nonempty shelf is frozen for this account's local day, even across scans.
    daily_cache: Mutex<Option<CachedMixes>>,
    persistent: Option<Namespaced>,
    /// Details are not frozen. Rotate their flights and slug index together,
    /// including when the first request after a change is a deep link.
    details: std::sync::Mutex<Option<Arc<DetailState>>>,
}

#[derive(PartialEq, Eq)]
struct DetailKey {
    session: HomeSession,
    date: NaiveDate,
    generation: u64,
    model_version: Option<String>,
}

struct DetailState {
    key: DetailKey,
    cache: DetailCache,
    artist_names: std::sync::OnceLock<HashMap<String, String>>,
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
    session: HomeSession,
    row: Arc<MixesResponse>,
    built_at: std::time::Instant,
}

impl MixService {
    pub fn new(recommend: Arc<RecommendService>, persistent: Option<Namespaced>) -> Self {
        Self {
            recommend,
            daily_cache: Mutex::new(None),
            persistent,
            details: Default::default(),
        }
    }

    /// Reads today's persisted shelf, when one exists and belongs to `date`.
    fn persistent_shelf(&self, session: &HomeSession, date: &str) -> Option<Vec<MixSummary>> {
        let ns = self.persistent.as_ref()?;
        let bytes = ns
            .get(&format!("mixes:v2:{}:{date}", session.scope))
            .ok()
            .flatten()?;
        let shelf: MixesResponse = serde_json::from_slice(&bytes).ok()?;
        if shelf.date != date {
            return None;
        }
        Some(shelf.mixes)
    }

    /// Best-effort write of a built shelf; failures log and never block serving.
    fn persist_shelf(&self, session: &HomeSession, date: &str, mixes: &[MixSummary]) {
        let Some(ns) = self.persistent.as_ref() else {
            return;
        };
        if !session.current(&self.recommend) {
            return;
        }
        let shelf = MixesResponse {
            date: date.to_string(),
            mixes: mixes.to_vec(),
        };
        match serde_json::to_vec(&shelf) {
            Ok(bytes) => {
                if let Err(e) = ns.set(
                    &format!("mixes:v2:{}:{date}", session.scope),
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
        let session = HomeSession::capture(self.recommend.qobuz.as_deref());
        let mut cache = self.daily_cache.lock().await;
        let today = Local::now().date_naive();
        let date = today.to_string();
        let empty = || {
            Arc::new(MixesResponse {
                date: date.clone(),
                mixes: vec![],
            })
        };
        if !session.current(&self.recommend) {
            return empty();
        }
        if let Some(hit) = cache.as_ref()
            && hit.session == session
            && hit.row.date == date
            && (!hit.row.mixes.is_empty() || hit.built_at.elapsed() < EMPTY_BUILD_BACKOFF)
        {
            return Arc::clone(&hit.row);
        }

        // A persisted row is already frozen even if the engine is still loading.
        let mixes = match self.persistent_shelf(&session, &date) {
            Some(mixes) => mixes,
            None => {
                let Some(engine) = self.recommend.engine() else {
                    // Nothing was scanned; retry as soon as the engine loads.
                    return empty();
                };
                let mixes: Vec<_> =
                    daily::generate(&self.recommend.catalog, &engine, &self.recommend, today)
                        .into_iter()
                        .map(|seed| MixSummary {
                            id: mix_id_for(
                                &seed.artist_name,
                                daily_variation(today, seed.mix_number),
                            ),
                            source: "daily".to_string(),
                            mix_number: seed.mix_number,
                            artist_name: seed.artist_name,
                            artwork_url: seed.artwork_url,
                        })
                        .collect();
                if !mixes.is_empty() {
                    self.persist_shelf(&session, &date, &mixes);
                }
                mixes
            }
        };
        if !session.current(&self.recommend) {
            return empty();
        }
        let row = Arc::new(MixesResponse { date, mixes });
        *cache = Some(CachedMixes {
            session,
            row: row.clone(),
            built_at: std::time::Instant::now(),
        });
        row
    }

    fn detail_key(&self) -> DetailKey {
        DetailKey {
            session: HomeSession::capture(self.recommend.qobuz.as_deref()),
            date: Local::now().date_naive(),
            generation: self.recommend.catalog.catalog_generation(),
            model_version: self.recommend.engine().map(|e| e.model_version.clone()),
        }
    }

    fn detail_state(&self) -> Arc<DetailState> {
        let mut slot = self.details.lock().unwrap();
        let key = self.detail_key();
        if let Some(state) = slot.as_ref()
            && state.key == key
        {
            return state.clone();
        }
        let state = Arc::new(DetailState {
            key,
            cache: Default::default(),
            artist_names: Default::default(),
        });
        *slot = Some(state.clone());
        state
    }

    fn check_detail(&self, state: &DetailState) -> Result<(), MixError> {
        if state.key != self.detail_key() {
            return Err(MixError::Unavailable("mix inputs changed".into()));
        }
        Ok(())
    }

    /// Resolve from the id alone, without relying on a preceding shelf request.
    pub async fn detail(&self, id: &str, radio: &RadioEngine) -> DetailResult {
        let (slug, variation) = parse_mix_id(id).ok_or_else(|| MixError::NotFound(id.into()))?;
        let state = self.detail_state();
        let result = state
            .cache
            .get_or_build(id, async {
                let detail =
                    Box::pin(self.build_detail(&state, id, slug, variation, radio)).await?;
                self.check_detail(&state)?;
                Ok(detail)
            })
            .await;
        // Waiters, including those served from the ready map, must also be fenced.
        self.check_detail(&state)?;
        result
    }

    async fn build_detail(
        &self,
        state: &DetailState,
        id: &str,
        slug: &str,
        variation: u64,
        radio: &RadioEngine,
    ) -> DetailResult {
        // Read enrichment from the scoped shelf itself, including after restart.
        let shelf = self.list().await;
        self.check_detail(state)?;
        let summary = shelf.mixes.iter().find(|m| m.id == id);
        let artist_name = match &summary {
            Some(s) => s.artist_name.clone(),
            None => self.artist_name_for_slug(state, slug),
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
    fn artist_name_for_slug(&self, state: &DetailState, slug: &str) -> String {
        let names = state.artist_names.get_or_init(|| {
            let filter = FacetFilter {
                include_unavailable: true,
                limit: 200_000,
                ..Default::default()
            };
            let mut names = HashMap::new();
            if let Ok((artists, _)) = self.recommend.catalog.list_artists(&filter) {
                for a in artists {
                    names.entry(artist_slug(&a.name)).or_insert(a.name);
                }
            }
            names
        });
        names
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
        assert!(service.daily_cache.lock().await.is_none());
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
    async fn account_switch_isolates_mix_shelves_and_deep_links() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = mem_cache();
        let home = cache.namespace("home");
        let qb = crate::qobuz::Client::new(crate::qobuz::Config {
            app_id: "app".into(),
            auth_token: "first".into(),
            ..Default::default()
        });
        let service = || {
            MixService::new(
                RecommendService::new(
                    crate::library::Catalog::new_in_memory(vec![]),
                    Some(qb.clone()),
                    tmp.path().into(),
                    Default::default(),
                ),
                Some(home.clone()),
            )
        };
        let svc = service();
        let radio = RadioEngine::new(svc.recommend.catalog.clone(), None, None);
        let date = Local::now().date_naive().to_string();
        svc.persist_shelf(
            &HomeSession::capture(Some(&qb)),
            &date,
            &[summary("artist:1")],
        );
        assert_eq!(svc.list().await.mixes[0].id, "artist:1");
        svc.detail_state()
            .cache
            .get_or_build("artist:1", async { Ok(detail("artist:1")) })
            .await
            .unwrap();
        assert!(svc.detail("artist:1", &radio).await.is_ok());
        let old = svc.detail_state();
        let guard = svc.daily_cache.lock().await;
        let mut pending = Box::pin(svc.detail("artist:2", &radio));
        assert!(futures_util::poll!(&mut pending).is_pending());
        qb.set_credentials("", "", "second");
        drop(guard);
        assert!(matches!(pending.await, Err(MixError::Unavailable(_))));
        assert!(svc.detail("artist:1", &radio).await.is_err());
        svc.persist_shelf(&old.key.session, &date, &[summary("late:2")]);
        assert_eq!(
            svc.persistent_shelf(&old.key.session, &date).unwrap()[0].id,
            "artist:1"
        );
        assert!(svc.list().await.mixes.is_empty());
        assert!(service().list().await.mixes.is_empty());
    }

    #[tokio::test]
    async fn library_change_refreshes_deep_links_without_reshuffling_the_shelf() {
        let dir = tempfile::tempdir().unwrap();
        let cache = mem_cache();
        let service = mix_service(dir.path(), Some(cache.namespace("home")));
        let date = Local::now().date_naive().to_string();
        let state = service.detail_state();
        service.persist_shelf(&state.key.session, &date, &[summary("artist:1")]);
        let shelf = service.list().await;
        state
            .cache
            .get_or_build("deep:2", async { Ok(detail("deep:2")) })
            .await
            .unwrap();
        let catalog = &service.recommend.catalog;
        let radio = RadioEngine::new(catalog.clone(), None, None);
        assert!(service.detail("deep:2", &radio).await.is_ok());
        catalog
            .store()
            .replace_provider("local", "local", &[], &[], false)
            .unwrap();
        assert!(service.detail("deep:2", &radio).await.is_err());
        assert!(Arc::ptr_eq(&shelf, &service.list().await));
    }

    #[tokio::test]
    async fn persisted_shelf_is_served_without_a_rescan() {
        let dir = tempfile::tempdir().unwrap();
        let cache = mem_cache();
        let home = cache.namespace("home");
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        home.set(
            &format!("mixes:v2:local:{today}"),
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
            &format!("mixes:v2:local:{today}"),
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
        assert!(
            home.get(&format!("mixes:v2:local:{today}"))
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn built_shelf_persistence_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let cache = mem_cache();
        let home = cache.namespace("home");
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();

        let writer = mix_service(dir.path(), Some(home.clone()));
        writer.persist_shelf(
            &HomeSession::capture(None),
            &today,
            &[summary("artist-one:1")],
        );

        let bytes = home
            .get(&format!("mixes:v2:local:{today}"))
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
