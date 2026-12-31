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

use chrono::{Local, NaiveDate};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::Mutex;

use crate::cache::Namespaced;
use crate::dailypicks::edition::{HomeSession, Snapshot};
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

const SHELF: &str = "mixes";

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

pub struct MixService {
    recommend: Arc<RecommendService>,
    /// A completed shelf is frozen for this account's local day, even across scans.
    daily_cache: Mutex<Option<CachedMixes>>,
    persistent: Option<Namespaced>,
    /// Details are not frozen. Rotate their flights and slug index together,
    /// including when the first request after a change is a deep link.
    details: std::sync::Mutex<Option<Arc<DetailState>>>,
}

#[derive(PartialEq, Eq)]
struct DetailKey {
    session: HomeSession,
    generation: u64,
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
    built_at: i64,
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

    // A pre-upgrade shelf can point to a track whose folder cover was
    // unhashable (e.g. zero bytes). Repair the art, not the daily draw.
    fn fill_missing_art(&self, row: &mut MixesResponse) {
        let qb = self.recommend.connected_qobuz();
        let usable = |url: &str| {
            url.strip_prefix("/media/art/")
                .is_some_and(crate::media::is_art_hash)
                || (url.starts_with("/media/art/qobuz/")
                    && qb.is_some_and(|q| q.current_art(url).is_some()))
        };
        for mix in &mut row.mixes {
            if usable(&mix.artwork_url) || mix.artist_name.trim().is_empty() {
                continue;
            }
            let filter = crate::library::AlbumFilter {
                artist: mix.artist_name.clone(),
                ..Default::default()
            };
            mix.artwork_url = self
                .recommend
                .catalog
                .query_albums(&filter)
                .ok()
                .and_then(|(albums, _)| {
                    albums
                        .into_iter()
                        .map(|a| a.artwork_url)
                        .find(|url| usable(url))
                })
                .or_else(|| qb.map(|q| q.cached_artist_portrait(&mix.artist_name)))
                .unwrap_or_default();
        }
    }

    fn lookup(
        &self,
        cache: &mut Option<CachedMixes>,
        session: &HomeSession,
    ) -> Option<Arc<MixesResponse>> {
        if !session.ready() {
            return None;
        }
        if let Some(hit) = cache
            && &hit.session == session
            && hit.built_at <= chrono::Utc::now().timestamp()
        {
            return Some(hit.row.clone());
        }
        let snapshot =
            Snapshot::<MixesResponse>::read(self.persistent.as_ref()?, &session.key(SHELF))?;
        if !snapshot.valid(session, SHELF)
            || snapshot.row.date != session.date.to_string()
            || snapshot.row.mixes.len() > daily::DAILY_MIX_COUNT
        {
            return None;
        }
        let mut restored = snapshot.row;
        self.fill_missing_art(&mut restored);
        let row = Arc::new(restored);
        *cache = Some(CachedMixes {
            session: session.clone(),
            built_at: snapshot.built_at,
            row: row.clone(),
        });
        Some(row)
    }

    pub(crate) async fn cached(&self) -> Option<Arc<MixesResponse>> {
        let mut cache = self.daily_cache.try_lock().ok()?;
        let session = HomeSession::capture(&self.recommend)?;
        let row = self.lookup(&mut cache, &session)?;
        session.current(&self.recommend).then_some(row)
    }

    /// A completed evaluation, even with zero matching artists, is frozen for
    /// the local day. Only a missing edition needs the heavy artist pass.
    pub async fn list(&self) -> Arc<MixesResponse> {
        let empty = || {
            Arc::new(MixesResponse {
                date: Local::now().date_naive().to_string(),
                mixes: vec![],
            })
        };
        let Some(session) = HomeSession::capture(&self.recommend).filter(HomeSession::ready) else {
            return empty();
        };
        let mut cache = self.daily_cache.lock().await;
        if !session.current(&self.recommend) {
            return empty();
        }
        if let Some(row) = self.lookup(&mut cache, &session) {
            return if session.current(&self.recommend) {
                row
            } else {
                empty()
            };
        }
        let catalog = &self.recommend.catalog;
        let generation = catalog.catalog_generation();
        if catalog.status().scanning {
            return empty();
        }
        let Some(seeds) = daily::complete(&self.recommend, &session).await else {
            return empty();
        };
        let mixes = seeds
            .into_iter()
            .map(|seed| MixSummary {
                id: mix_id_for(
                    &seed.artist_name,
                    daily_variation(session.date, seed.mix_number),
                ),
                source: "daily".to_string(),
                mix_number: seed.mix_number,
                artist_name: seed.artist_name,
                artwork_url: seed.artwork_url,
            })
            .collect();
        let mut shelf = MixesResponse {
            date: session.date.to_string(),
            mixes,
        };
        self.fill_missing_art(&mut shelf);
        tokio::task::yield_now().await;
        if !session.current(&self.recommend) || generation != catalog.catalog_generation() {
            return empty();
        }
        let snapshot = Snapshot::new(&session, SHELF, generation, shelf, false);
        snapshot.save(self.persistent.as_ref());
        let row = Arc::new(snapshot.row);
        *cache = Some(CachedMixes {
            session: session.clone(),
            built_at: snapshot.built_at,
            row: row.clone(),
        });
        if session.current(&self.recommend) {
            row
        } else {
            empty()
        }
    }

    fn detail_key(&self) -> Option<DetailKey> {
        Some(DetailKey {
            session: HomeSession::capture(&self.recommend)?,
            generation: self.recommend.catalog.catalog_generation(),
        })
    }

    fn detail_state(&self) -> Result<Arc<DetailState>, MixError> {
        let mut slot = self.details.lock().unwrap();
        let key = self
            .detail_key()
            .ok_or_else(|| MixError::Unavailable("mix inputs unavailable".into()))?;
        if let Some(state) = slot.as_ref()
            && state.key == key
        {
            return Ok(state.clone());
        }
        let state = Arc::new(DetailState {
            key,
            cache: Default::default(),
            artist_names: Default::default(),
        });
        *slot = Some(state.clone());
        Ok(state)
    }

    fn check_detail(&self, state: &DetailState) -> Result<(), MixError> {
        if Some(&state.key) != self.detail_key().as_ref() {
            return Err(MixError::Unavailable("mix inputs changed".into()));
        }
        Ok(())
    }

    /// Resolve from the id alone, without relying on a preceding shelf request.
    pub async fn detail(&self, id: &str, radio: &RadioEngine) -> DetailResult {
        let (slug, variation) = parse_mix_id(id).ok_or_else(|| MixError::NotFound(id.into()))?;
        let state = self.detail_state()?;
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
        let shelf = self.cached().await;
        self.check_detail(state)?;
        let summary = shelf
            .as_ref()
            .and_then(|row| row.mixes.iter().find(|m| m.id == id));
        let artist_name = match &summary {
            Some(s) => s.artist_name.clone(),
            None => self.artist_name_for_slug(state, slug),
        };
        let req = RadioRequest {
            seed: RadioSeed::Artist {
                id: artist_name.clone(),
            },
            limit: MIX_TRACK_LIMIT,
            scope: if state.key.session.authenticated {
                RadioScope::All
            } else {
                RadioScope::Local
            },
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
    async fn account_switch_and_opt_out_fence_deep_links() {
        let dir = tempfile::tempdir().unwrap();
        let qb = crate::qobuz::Client::new(crate::qobuz::Config {
            app_id: "app".into(),
            auth_token: "first".into(),
            ..Default::default()
        });
        let svc = MixService::new(
            RecommendService::new(
                crate::library::Catalog::new_in_memory(vec![]),
                Some(qb.clone()),
                dir.path().into(),
                Default::default(),
            ),
            None,
        );
        let old = svc.detail_state().unwrap();
        old.cache
            .get_or_build("artist:1", async { Ok(detail("artist:1")) })
            .await
            .unwrap();
        let radio = RadioEngine::new(svc.recommend.catalog.clone(), None, None);
        assert!(svc.detail("artist:1", &radio).await.is_ok());
        qb.set_credentials("", "", "second");
        assert!(svc.check_detail(&old).is_err());
        assert!(!Arc::ptr_eq(&old, &svc.detail_state().unwrap()));
        svc.recommend.set_config(false, None);
        assert!(svc.detail_state().is_err());
    }

    #[tokio::test]
    async fn broken_mix_cover_uses_another_album_without_changing_the_edition() {
        let dir = tempfile::tempdir().unwrap();
        let home = mem_cache().namespace("home");
        let svc = mix_service(dir.path(), Some(home.clone()));
        let albums = ["/media/art/local:broken", "/media/art/1234567890abcdef"].map(|art| {
            crate::library::Album {
                id: format!("local:{}", art.rsplit('/').next().unwrap()),
                title: art.into(),
                artist: "Tonic".into(),
                artwork_url: art.into(),
                available: true,
                ..Default::default()
            }
        });
        svc.recommend
            .catalog
            .store()
            .replace_provider("local", "local", &albums, &[], false)
            .unwrap();
        let _engine = svc.recommend.install_fixture_engine();
        let session = HomeSession::capture(&svc.recommend).unwrap();
        let row = MixesResponse {
            date: session.date.to_string(),
            mixes: vec![MixSummary {
                id: "tonic:2".into(),
                artist_name: "Tonic".into(),
                source: "daily".into(),
                mix_number: 2,
                artwork_url: albums[0].artwork_url.clone(),
            }],
        };
        Snapshot::new(&session, SHELF, 1, row, false).save(Some(&home));
        let restored = svc.cached().await.unwrap();
        assert_eq!(restored.mixes[0].id, "tonic:2");
        assert_eq!(restored.mixes[0].artwork_url, albums[1].artwork_url);
    }

    #[tokio::test]
    async fn stable_summaries_including_empty_survive_restart_and_rescan() {
        let dir = tempfile::tempdir().unwrap();
        for count in [0, 2] {
            let cache = mem_cache();
            let home = cache.namespace("home");
            let svc = mix_service(dir.path(), Some(home.clone()));
            let albums: Vec<_> = (0..count)
                .map(|i| crate::library::Album {
                    id: format!("local:{i}"),
                    title: format!("Album {i}"),
                    artist: format!("Artist {i}"),
                    mb_release_group_id: if i == 0 { "alb-a" } else { "alb-b" }.into(),
                    available: true,
                    ..Default::default()
                })
                .collect();
            let catalog = &svc.recommend.catalog;
            catalog
                .store()
                .replace_provider("local", "local", &albums, &[], false)
                .unwrap();
            let _engine = svc.recommend.install_fixture_engine();
            let slot = svc.daily_cache.lock().await;
            assert!(svc.cached().await.is_none());
            drop(slot);
            let row = svc.list().await;
            assert_eq!(row.mixes.len(), count);
            let old = svc.detail_state().unwrap();
            catalog
                .store()
                .replace_provider("local", "local", &[], &[], false)
                .unwrap();
            assert!(svc.check_detail(&old).is_err());
            assert!(Arc::ptr_eq(&row, &svc.cached().await.unwrap()));
            let reader = mix_service(dir.path(), Some(home));
            assert!(reader.cached().await.is_none(), "no verified engine loaded");
            let _model = reader.recommend.install_fixture_engine();
            let restored = reader.cached().await.unwrap();
            assert_eq!(
                serde_json::to_value(&*row).unwrap(),
                serde_json::to_value(&*restored).unwrap()
            );
        }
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
