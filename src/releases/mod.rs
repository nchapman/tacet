//! "Recent releases for you" — Qobuz's new-releases feed filtered through the user's taste.
//!
//! The feed itself is editorial and broad; this module turns it into a personal row by
//! scoring every candidate against the cached [`TasteProfile`] (album embedding first,
//! artist embedding as fallback, z-scored against the catalog background — the same
//! machinery as Discover reranking) and keeping only the releases whose affinity is
//! clearly above the user's baseline, presented newest-first by release date.
//! Nothing weak is shown: an empty shelf hides the home row rather than diluting it
//! with generic new releases.
//!
//! Results are cached in memory per library generation / engine / Qobuz state and
//! rebuilt at most every [`RELEASES_CACHE_TTL`]; failed or timed-out rebuilds back
//! off for [`RETRY_BACKOFF`] before the next attempt. The underlying feed pages
//! ride Qobuz's own request cache, so repeat calls are cheap.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::Mutex;

use crate::library::Album;
use crate::qobuz::Client as QobuzClient;
use crate::recommend::RecommendService;
use crate::recommend::profile::score_albums_by_profile;

/// How long a filtered feed stays fresh before the next request rebuilds it.
const RELEASES_CACHE_TTL: Duration = Duration::from_secs(3 * 3600);
/// Feed pages fetched per rebuild (Qobuz caps a page at 100).
const FEED_PAGES: usize = 3;
const FEED_PAGE_SIZE: i32 = 100;
/// Minimum personalized z-score for a release to survive the filter. Z-scores are
/// standardized against the library background; ~1 is "clearly above average
/// affinity" and the observed top-of-feed scores run 3-6, so a bar of 3 keeps only
/// releases that are strong matches for the user's taste clusters.
const MIN_PERSONAL_Z: f32 = 3.0;
/// Per-request bound on the whole fetch+score pipeline (several Qobuz calls).
const BUILDER_TIMEOUT: Duration = Duration::from_secs(12);
/// After a failed or timed-out rebuild, wait this long before retrying so repeated
/// requests during a Qobuz outage don't each launch a full fetch+score pipeline.
const RETRY_BACKOFF: Duration = Duration::from_secs(10 * 60);

/// Default and maximum row counts for the home shelf.
pub const RELEASES_DEFAULT_LIMIT: i32 = 10;
pub const RELEASES_MAX_LIMIT: i32 = 50;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentReleasesResponse {
    pub items: Vec<Album>,
    /// When the filtered feed was last rebuilt (RFC 3339), empty if never built.
    pub updated_at: String,
}

impl RecentReleasesResponse {
    pub fn empty() -> Self {
        Self {
            items: Vec::new(),
            updated_at: String::new(),
        }
    }
}

/// Pure selection step: keep the releases scoring at or above `min_z`, best first,
/// capped at `limit`. Ties break on original feed order for determinism; sorting
/// happens before the cap so the limit always keeps the highest scores.
fn select_for_you(albums: &[Album], scores: &[f32], min_z: f32, limit: usize) -> Vec<Album> {
    let mut kept: Vec<(usize, f32)> = scores
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, s)| s.is_finite() && *s >= min_z)
        .collect();
    // Best score first, so releases sharing a date order by affinity.
    kept.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    // Then release order, newest first. ISO "YYYY-MM-DD" strings sort lexicographically;
    // empty dates sink to the end, and the stable sort keeps score order for ties.
    // Newest first: b.date.cmp(a.date) places the later date before the earlier one.
    kept.sort_by(|a, b| albums[b.0].release_date.cmp(&albums[a.0].release_date));
    kept.truncate(limit);
    kept.into_iter().map(|(i, _)| albums[i].clone()).collect()
}

/// Highest z-scores first, for logging and calibration.
fn score_snapshot(scores: &[f32], top: usize) -> Vec<f32> {
    let mut finite: Vec<f32> = scores.iter().copied().filter(|s| s.is_finite()).collect();
    finite.sort_by(|a, b| b.total_cmp(a));
    finite.truncate(top);
    finite
}

/// What the cache entry was built from; a mismatch forces a rebuild.
#[derive(PartialEq)]
struct CacheKey {
    generation: u64,
    /// Whether the recommender bundle was loaded; a row built without embeddings
    /// must not persist once the engine is ready.
    engine_ready: bool,
    /// Whether Qobuz was connected at build time; connecting or disconnecting
    /// invalidates the entry instead of pinning its emptiness.
    qobuz_connected: bool,
    limit: usize,
}

struct CachedReleases {
    built_at: Instant,
    generation: u64,
    engine_ready: bool,
    qobuz_connected: bool,
    limit: usize,
    resp: Arc<RecentReleasesResponse>,
}

impl CachedReleases {
    fn matches(&self, key: &CacheKey) -> bool {
        self.generation == key.generation
            && self.engine_ready == key.engine_ready
            && self.qobuz_connected == key.qobuz_connected
            && self.limit == key.limit
    }
}

/// Fetches and filters Qobuz's new-releases feed for the signed-in user.
pub struct RecentReleasesService {
    recommend: Arc<RecommendService>,
    qobuz: Option<Arc<QobuzClient>>,
    cache: Mutex<Option<CachedReleases>>,
    /// When the last rebuild attempt failed or timed out; backs off retries so an
    /// outage isn't hammered by concurrent home loads.
    failed_at: Mutex<Option<Instant>>,
}

impl RecentReleasesService {
    pub fn new(recommend: Arc<RecommendService>, qobuz: Option<Arc<QobuzClient>>) -> Self {
        Self {
            recommend,
            qobuz,
            cache: Mutex::new(None),
            failed_at: Mutex::new(None),
        }
    }

    /// Filtered releases, cached per `(generation, engine_ready, qobuz_connected,
    /// limit)` and TTL. Returns an empty row (UI hides the shelf) when Qobuz is
    /// disconnected, the recommender bundle is still loading, or nothing clears
    /// the relevance bar.
    pub async fn for_you(&self, limit: usize) -> Arc<RecentReleasesResponse> {
        let key = CacheKey {
            generation: self.recommend.catalog.catalog_generation(),
            engine_ready: self.recommend.engine().is_some(),
            qobuz_connected: self.qobuz.as_ref().is_some_and(|q| q.is_connected()),
            limit,
        };

        // Serve a fresh entry, or back off after a recent failed attempt.
        if let Some(hit) = self.cache.lock().await.as_ref()
            && hit.matches(&key)
            && (hit.built_at.elapsed() < RELEASES_CACHE_TTL || self.within_retry_backoff().await)
        {
            return Arc::clone(&hit.resp);
        }
        if self.cache.lock().await.is_none() && self.within_retry_backoff().await {
            return Arc::new(RecentReleasesResponse::empty());
        }

        match tokio::time::timeout(BUILDER_TIMEOUT, self.build(limit)).await {
            Ok((resp, feed_reachable)) => self.record_success(resp, feed_reachable, &key).await,
            Err(_) => {
                tracing::warn!("recent releases build timed out; serving stale or empty");
                *self.failed_at.lock().await = Some(Instant::now());
                self.best_available(&key)
                    .unwrap_or_else(|| Arc::new(RecentReleasesResponse::empty()))
            }
        }
    }

    /// Cache a successful rebuild. A genuine feed (Qobuz up, engine ready) that
    /// yields nothing may mean a broken fetch or simply a week with nothing
    /// above the bar: don't cache the emptiness for the full TTL — back off and
    /// prefer any prior row.
    async fn record_success(
        &self,
        resp: RecentReleasesResponse,
        feed_reachable: bool,
        key: &CacheKey,
    ) -> Arc<RecentReleasesResponse> {
        if resp.items.is_empty() && key.qobuz_connected && key.engine_ready && !feed_reachable {
            *self.failed_at.lock().await = Some(Instant::now());
            tracing::warn!("recent releases build produced no items; backing off");
            return self
                .best_available(key)
                .unwrap_or_else(|| Arc::new(RecentReleasesResponse::empty()));
        }
        let resp = Arc::new(resp);
        *self.cache.lock().await = Some(CachedReleases {
            built_at: Instant::now(),
            generation: key.generation,
            engine_ready: key.engine_ready,
            qobuz_connected: key.qobuz_connected,
            limit: key.limit,
            resp: Arc::clone(&resp),
        });
        *self.failed_at.lock().await = None;
        resp
    }

    /// The most recent cached row matching `key`, if any.
    fn best_available(&self, key: &CacheKey) -> Option<Arc<RecentReleasesResponse>> {
        // Sync-safe because the only caller holds no other locks; uses try_lock to
        // stay callable from both success and failure paths without re-entrancy.
        let guard = self.cache.try_lock().ok()?;
        let hit = guard.as_ref()?;
        if hit.matches(key) {
            Some(Arc::clone(&hit.resp))
        } else {
            None
        }
    }

    async fn within_retry_backoff(&self) -> bool {
        self.failed_at
            .lock()
            .await
            .is_some_and(|t| t.elapsed() < RETRY_BACKOFF)
    }

    async fn build(&self, limit: usize) -> (RecentReleasesResponse, bool) {
        let Some(qobuz) = self.qobuz.as_ref().filter(|q| q.is_connected()) else {
            return (RecentReleasesResponse::empty(), true);
        };
        let (Some(engine), Some(profile)) =
            (self.recommend.engine(), self.recommend.taste_profile())
        else {
            // No embeddings yet (bundle loading or empty library): no honest
            // personalization is possible, so show nothing rather than generic releases.
            return (RecentReleasesResponse::empty(), true);
        };

        // Gather the feed: several pages of Qobuz's new-releases shelf. Pages are
        // fetched concurrently; a failed page just narrows the candidate pool.
        let mut pages = Vec::with_capacity(FEED_PAGES);
        for page in 0..FEED_PAGES {
            pages.push(qobuz.discover_shelf(
                "new-releases",
                &[],
                FEED_PAGE_SIZE,
                (page as i32) * FEED_PAGE_SIZE,
            ));
        }
        let fetched = futures_util::future::join_all(pages).await;

        let mut albums: Vec<Album> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        for page in fetched.into_iter().flatten() {
            for album in page.items {
                // Skip malformed/duplicate entries; ids are stable across pages.
                if album.id.is_empty() || !seen.insert(album.id.clone()) {
                    continue;
                }
                albums.push(album);
            }
        }
        let feed_reachable = !albums.is_empty();

        let scores = score_albums_by_profile(&albums, &engine, &profile);
        let items = select_for_you(&albums, &scores, MIN_PERSONAL_Z, limit);
        tracing::debug!(
            candidates = albums.len(),
            mapped = scores.iter().filter(|s| s.is_finite()).count(),
            kept = items.len(),
            threshold = MIN_PERSONAL_Z,
            top_scores = ?score_snapshot(&scores, 16),
            "scored recent releases feed"
        );

        (
            RecentReleasesResponse {
                items,
                updated_at: chrono::Utc::now().to_rfc3339(),
            },
            feed_reachable,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_album(id: &str) -> Album {
        Album {
            id: id.to_string(),
            ..Default::default()
        }
    }

    fn mk_dated(id: &str, date: &str) -> Album {
        Album {
            id: id.to_string(),
            release_date: date.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn select_for_you_keeps_only_relevant_releases_newest_first() {
        let albums = vec![
            mk_dated("a", "2026-11-01"), // z 0.4 -> below bar
            mk_dated("b", "2026-10-01"), // z 2.1
            mk_dated("c", "2026-12-31"), // unmapped
            mk_dated("d", "2026-12-01"), // z 2.0 -> exactly at bar
            mk_dated("e", "2026-09-15"), // z 1.5
        ];
        let scores = [0.4, 2.1, f32::NEG_INFINITY, 2.0, 1.5];
        let picked = select_for_you(&albums, &scores, 2.0, 10);
        // Both survivors clear the bar; release order puts d (Dec) before b (Oct).
        assert_eq!(
            picked.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["d", "b"]
        );
    }

    #[test]
    fn select_for_you_orders_same_date_by_score_and_sinks_undated() {
        let albums = vec![
            mk_dated("a", "2026-11-01"), // z 2.2
            mk_dated("b", ""),           // z 2.9, no date -> last
            mk_dated("c", "2026-11-01"), // z 3.5 -> first of the pair
        ];
        let scores = [2.2, 2.9, 3.5];
        let picked = select_for_you(&albums, &scores, 2.0, 10);
        assert_eq!(
            picked.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["c", "a", "b"]
        );
    }

    #[test]
    fn select_for_you_caps_at_limit_and_orders_ties_by_feed_position() {
        let albums: Vec<Album> = (0..6).map(|i| mk_album(&i.to_string())).collect();
        let scores = [1.2, 3.0, 2.0, 3.0, f32::NEG_INFINITY, 1.0];
        let picked = select_for_you(&albums, &scores, 1.0, 3);
        // Undated albums: score order decides the cut and the sequence ->
        // b(3.0), d(3.0) tie broken by feed position, then c(2.0).
        assert_eq!(
            picked.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["1", "3", "2"]
        );
    }

    #[test]
    fn select_for_you_returns_empty_when_nothing_is_relevant() {
        let albums = vec![mk_album("a"), mk_album("b")];
        let scores = [0.1, f32::NEG_INFINITY];
        assert!(select_for_you(&albums, &scores, 2.0, 10).is_empty());
    }

    #[test]
    fn score_snapshot_lists_highest_finite_scores_desc() {
        let scores = [0.5, f32::NEG_INFINITY, 2.5, 1.5, f32::NAN];
        assert_eq!(score_snapshot(&scores, 3), vec![2.5, 1.5, 0.5]);
        assert_eq!(score_snapshot(&scores, 0).len(), 0);
    }
}
