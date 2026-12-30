//! Taste-filtered Qobuz release shelves: the new-releases and most-streamed feeds
//! narrowed through the user's taste.
//!
//! Both feeds are editorial or chart-driven and broad; this module turns them into
//! personal rows by scoring every candidate against the cached [`TasteProfile`]
//! (album embedding first, artist embedding as fallback, z-scored against the catalog
//! background — the same machinery as Discover reranking) and keeping only the
//! releases whose affinity is clearly above the user's baseline. New releases are
//! presented newest-first; popular picks stay in Qobuz's chart order — the ranking is
//! theirs, the relevance filter is ours. Nothing weak is shown: an
//! empty shelf hides the home row rather than diluting it with generic lists.
//!
//! Results are cached in memory per feed / library generation / engine / Qobuz state
//! and rebuilt at most every [`RELEASES_CACHE_TTL`]; failed or timed-out rebuilds
//! back off for [`RETRY_BACKOFF`] before the next attempt. The underlying feed pages
//! ride Qobuz's own request cache, so repeat calls are cheap.

use std::collections::HashMap;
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
/// Which Qobuz feed a filtered shelf is built from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Feed {
    /// Qobuz "new releases" — this week's arrivals, ordered newest-first.
    NewReleases,
    /// Qobuz "most streamed" — what listeners are spinning now; survivors keep the
    /// chart's own order.
    Popular,
}

impl Feed {
    /// The Qobuz discover shelf slug backing this feed.
    fn slug(self) -> &'static str {
        match self {
            Feed::NewReleases => "new-releases",
            Feed::Popular => "most-streamed",
        }
    }
}

/// Hard cap on cached shelves so client-supplied limits and old library generations
/// cannot grow the map without bound.
const MAX_CACHE_ENTRIES: usize = 16;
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

/// Pure selection step: keep the releases scoring at or above `min_z`, capped at
/// `limit`. With `by_date`, newest first (ISO "YYYY-MM-DD" strings sort
/// lexicographically, undated sinks to the end) with affinity breaking date ties;
/// otherwise the feed's own chart order is preserved. Either way the limit keeps
/// the earliest-ranked survivors.
fn select_for_you(
    albums: &[Album],
    scores: &[f32],
    min_z: f32,
    limit: usize,
    by_date: bool,
) -> Vec<Album> {
    let mut kept: Vec<(usize, f32)> = scores
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, s)| s.is_finite() && *s >= min_z)
        .collect();
    if by_date {
        // Best score first so the stable date sort keeps affinity order within a date.
        kept.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        // Newest first: b.date.cmp(a.date) places the later date before the earlier one.
        kept.sort_by(|a, b| albums[b.0].release_date.cmp(&albums[a.0].release_date));
    } else {
        // Chart order: the feed already ranks by popularity; keep that sequence.
        kept.sort_by_key(|(i, _)| *i);
    }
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

/// What a cache entry was built from; a mismatch forces a rebuild.
#[derive(Debug, PartialEq, Eq, Hash, Clone)]
struct CacheKey {
    feed: Feed,
    generation: u64,
    model_version: Option<String>,
    auth_gen: u64,
    limit: usize,
}

struct CachedReleases {
    built_at: Instant,
    resp: Arc<RecentReleasesResponse>,
}

/// Fetches and filters Qobuz release feeds for the signed-in user.
pub struct RecentReleasesService {
    recommend: Arc<RecommendService>,
    qobuz: Option<Arc<QobuzClient>>,
    /// Filtered shelves keyed by the state they were built from; entries older
    /// than the TTL are rebuilt on demand.
    cache: Mutex<HashMap<CacheKey, CachedReleases>>,
    pending: crate::singleflight::SingleFlight<
        CacheKey,
        Arc<RecentReleasesResponse>,
        std::convert::Infallible,
    >,
    /// When the last rebuild attempt failed or timed out, per feed; backs off
    /// retries so an outage isn't hammered by concurrent home loads.
    failed_at: Mutex<HashMap<Feed, (u64, Instant)>>,
}

impl RecentReleasesService {
    pub fn new(recommend: Arc<RecommendService>, qobuz: Option<Arc<QobuzClient>>) -> Self {
        Self {
            recommend,
            qobuz,
            cache: Mutex::new(HashMap::new()),
            pending: Default::default(),
            failed_at: Mutex::new(HashMap::new()),
        }
    }

    /// New-releases shelf, newest first (see the module docs for the pipeline).
    pub async fn new_releases(&self, limit: usize) -> Arc<RecentReleasesResponse> {
        self.filtered(Feed::NewReleases, limit).await
    }

    /// Popular picks shelf: the most-streamed chart filtered to strong taste
    /// matches, keeping the chart's own order.
    pub async fn popular(&self, limit: usize) -> Arc<RecentReleasesResponse> {
        self.filtered(Feed::Popular, limit).await
    }

    /// Filtered releases for `feed`, cached per `(feed, generation, model_version,
    /// auth_gen, limit)` and TTL. Returns an empty row (UI hides the shelf)
    /// when Qobuz is disconnected, the recommender bundle is still loading, or
    /// nothing clears the relevance bar.
    async fn filtered(&self, feed: Feed, limit: usize) -> Arc<RecentReleasesResponse> {
        let Some(qobuz) = &self.qobuz else {
            return Arc::new(RecentReleasesResponse::empty());
        };
        let auth_gen = qobuz.auth_gen();
        if !qobuz.is_connected() {
            return Arc::new(RecentReleasesResponse::empty());
        }
        let key = CacheKey {
            feed,
            generation: self.recommend.catalog.catalog_generation(),
            model_version: self
                .recommend
                .engine()
                .map(|engine| engine.model_version.clone()),
            auth_gen,
            limit,
        };

        let Ok(row) = self
            .pending
            .work_inline(key.clone(), async {
                Ok(self.filtered_for_session(key).await)
            })
            .await;
        if !qobuz.is_connected() || qobuz.auth_gen() != auth_gen {
            return Arc::new(RecentReleasesResponse::empty());
        }
        row
    }

    async fn filtered_for_session(&self, key: CacheKey) -> Arc<RecentReleasesResponse> {
        let feed = key.feed;
        // Serve a fresh entry, or back off after a recent failed attempt.
        let backoff = self.within_retry_backoff(feed, key.auth_gen).await;
        if let Some(hit) = self.cache.lock().await.get(&key)
            && (hit.built_at.elapsed() < RELEASES_CACHE_TTL || backoff)
        {
            return Arc::clone(&hit.resp);
        }
        if !self.cache.lock().await.contains_key(&key) && backoff {
            return Arc::new(RecentReleasesResponse::empty());
        }

        if !self.session_active(&key) {
            return Arc::new(RecentReleasesResponse::empty());
        }
        match tokio::time::timeout(BUILDER_TIMEOUT, self.build(feed, key.limit)).await {
            Ok((resp, feed_reachable)) => self.record_success(resp, feed_reachable, &key).await,
            Err(_) => {
                tracing::warn!(
                    ?feed,
                    "release shelf build timed out; serving stale or empty"
                );
                self.record_failure(&key).await;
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
        if resp.items.is_empty() && key.model_version.is_some() && !feed_reachable {
            self.record_failure(key).await;
            tracing::warn!(feed = ?key.feed, "release shelf build produced no items; backing off");
            return self
                .best_available(key)
                .unwrap_or_else(|| Arc::new(RecentReleasesResponse::empty()));
        }
        let resp = Arc::new(resp);
        let mut cache = self.cache.lock().await;
        // A late completion must not evict the new account's rows or reset its backoff.
        if !self.session_active(key) {
            return Arc::new(RecentReleasesResponse::empty());
        }
        // Entries keyed to an older library generation can never match a future
        // lookup again; drop them, then keep the map bounded by evicting the
        // least-recently-built entries when limits churn the key space.
        cache.retain(|k, _| k.generation == key.generation && k.auth_gen == key.auth_gen);
        while cache.len() >= MAX_CACHE_ENTRIES {
            match cache
                .iter()
                .min_by_key(|(_, v)| v.built_at)
                .map(|(k, _)| k.clone())
            {
                Some(oldest) => {
                    cache.remove(&oldest);
                }
                None => break,
            }
        }
        cache.insert(
            key.clone(),
            CachedReleases {
                built_at: Instant::now(),
                resp: Arc::clone(&resp),
            },
        );
        self.failed_at
            .lock()
            .await
            .retain(|feed, (generation, _)| *feed != key.feed || *generation != key.auth_gen);
        resp
    }

    /// The cached row for `key`, if any.
    fn best_available(&self, key: &CacheKey) -> Option<Arc<RecentReleasesResponse>> {
        // Sync-safe because the only caller holds no other locks; uses try_lock to
        // stay callable from both success and failure paths without re-entrancy.
        let guard = self.cache.try_lock().ok()?;
        guard.get(key).map(|hit| Arc::clone(&hit.resp))
    }

    fn session_active(&self, key: &CacheKey) -> bool {
        self.qobuz
            .as_ref()
            .is_some_and(|q| q.is_connected() && q.auth_gen() == key.auth_gen)
    }

    async fn record_failure(&self, key: &CacheKey) {
        let mut failures = self.failed_at.lock().await;
        if self.session_active(key) {
            failures.insert(key.feed, (key.auth_gen, Instant::now()));
        }
    }

    async fn within_retry_backoff(&self, feed: Feed, auth_gen: u64) -> bool {
        self.failed_at
            .lock()
            .await
            .get(&feed)
            .is_some_and(|(generation, t)| *generation == auth_gen && t.elapsed() < RETRY_BACKOFF)
    }

    async fn build(&self, feed: Feed, limit: usize) -> (RecentReleasesResponse, bool) {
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
                feed.slug(),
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
        let items = select_for_you(
            &albums,
            &scores,
            MIN_PERSONAL_Z,
            limit,
            feed == Feed::NewReleases,
        );
        tracing::debug!(
            ?feed,
            candidates = albums.len(),
            mapped = scores.iter().filter(|s| s.is_finite()).count(),
            kept = items.len(),
            threshold = MIN_PERSONAL_Z,
            top_scores = ?score_snapshot(&scores, 16),
            "scored release feed"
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

    #[tokio::test]
    async fn account_switch_does_not_reuse_a_fresh_release_row() {
        let qb = QobuzClient::new(crate::qobuz::Config {
            app_id: "app".into(),
            auth_token: "first".into(),
            ..Default::default()
        });
        let rec = RecommendService::new(
            crate::library::Catalog::new_in_memory(vec![]),
            Some(qb.clone()),
            Default::default(),
            Default::default(),
        );
        let service = RecentReleasesService::new(rec, Some(qb.clone()));
        let _ = service.new_releases(6).await;
        let first = Arc::new(RecentReleasesResponse {
            items: vec![mk_album("first account only")],
            updated_at: String::new(),
        });
        let key = {
            let mut cache = service.cache.lock().await;
            let (key, entry) = cache.iter_mut().next().unwrap();
            entry.resp = first.clone();
            key.clone()
        };
        service.record_failure(&key).await;
        assert!(service.within_retry_backoff(key.feed, key.auth_gen).await);
        assert!(Arc::ptr_eq(&first, &service.new_releases(6).await));
        // Hold the lookup so that an old-account request is still in flight when
        // the two new-account requests arrive. Only the latter may share a row.
        let guard = service.cache.lock().await;
        let mut old = Box::pin(service.new_releases(6));
        assert!(futures_util::poll!(&mut old).is_pending());
        // Hold an old build's failure at the backoff write until the switch completes.
        let mut failures = service.failed_at.lock().await;
        failures.remove(&key.feed);
        let mut late_failure = Box::pin(service.record_failure(&key));
        assert!(futures_util::poll!(&mut late_failure).is_pending());
        qb.set_credentials("", "", "second");
        drop(failures);
        late_failure.await;
        assert!(!service.failed_at.lock().await.contains_key(&key.feed));
        let mut new_a = Box::pin(service.new_releases(6));
        let mut new_b = Box::pin(service.new_releases(6));
        assert!(futures_util::poll!(&mut new_a).is_pending());
        assert!(futures_util::poll!(&mut new_b).is_pending());
        drop(guard);
        let (old, new_a, new_b) = tokio::join!(old, new_a, new_b);
        assert!(old.items.is_empty());
        assert!(new_a.items.is_empty());
        assert!(Arc::ptr_eq(&new_a, &new_b));
        assert!(Arc::ptr_eq(&new_b, &service.new_releases(6).await));
        // A late success must not publish a stale entry or displace the current row.
        service
            .record_success(RecentReleasesResponse::empty(), true, &key)
            .await;
        assert!(!service.cache.lock().await.contains_key(&key));
    }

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
        let picked = select_for_you(&albums, &scores, 2.0, 10, true);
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
        let picked = select_for_you(&albums, &scores, 2.0, 10, true);
        assert_eq!(
            picked.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["c", "a", "b"]
        );
    }

    #[test]
    fn select_for_you_caps_at_limit_and_orders_ties_by_feed_position() {
        let albums: Vec<Album> = (0..6).map(|i| mk_album(&i.to_string())).collect();
        let scores = [1.2, 3.0, 2.0, 3.0, f32::NEG_INFINITY, 1.0];
        let picked = select_for_you(&albums, &scores, 1.0, 3, true);
        // Undated albums: score order decides the cut and the sequence ->
        // b(3.0), d(3.0) tie broken by feed position, then c(2.0).
        assert_eq!(
            picked.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["1", "3", "2"]
        );
    }

    #[test]
    fn select_for_you_without_dates_keeps_chart_order() {
        let albums = vec![
            mk_dated("a", "2026-11-01"), // chart rank 1, z 1.5
            mk_dated("b", "2026-10-01"), // chart rank 2, z 3.0
            mk_dated("c", "2026-12-01"), // chart rank 3, below the bar
            mk_dated("d", "2026-09-15"), // chart rank 4, z 2.2
        ];
        let scores = [1.5, 3.0, 0.5, 2.2];
        let picked = select_for_you(&albums, &scores, 1.0, 10, false);
        // c is filtered out; a, b, d keep their chart positions.
        assert_eq!(
            picked.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["a", "b", "d"]
        );
    }

    #[test]
    fn select_for_you_chart_order_truncates_to_highest_chart_ranks() {
        let albums: Vec<Album> = (0..5).map(|i| mk_album(&i.to_string())).collect();
        let scores = [0.5, 3.0, 2.0, 3.0, 2.5];
        let picked = select_for_you(&albums, &scores, 1.0, 2, false);
        // Survivors ranked 1, 2, 3, 4 -> the limit keeps the top two chart ranks.
        assert_eq!(
            picked.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["1", "2"]
        );
    }

    #[test]
    fn select_for_you_returns_empty_when_nothing_is_relevant() {
        let albums = vec![mk_album("a"), mk_album("b")];
        let scores = [0.1, f32::NEG_INFINITY];
        assert!(select_for_you(&albums, &scores, 2.0, 10, true).is_empty());
    }

    #[test]
    fn score_snapshot_lists_highest_finite_scores_desc() {
        let scores = [0.5, f32::NEG_INFINITY, 2.5, 1.5, f32::NAN];
        assert_eq!(score_snapshot(&scores, 3), vec![2.5, 1.5, 0.5]);
        assert_eq!(score_snapshot(&scores, 0).len(), 0);
    }
}
