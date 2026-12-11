//! "Recent releases for you" — Qobuz's new-releases feed narrowed to artists
//! the user already has in their library.
//!
//! The filter is deliberately simple and predictable: a release survives when its
//! primary artist matches an artist among the user's available albums (local
//! library plus synced Qobuz favorites, the same source the taste profile uses),
//! matched case-insensitively. No embeddings, no scoring thresholds — a row is
//! either "your artist released something new" or it isn't. Weeks with no such
//! releases yield an empty shelf, which hides the home row rather than padding
//! it with generic releases.
//!
//! Results are cached in memory per library generation / Qobuz state and rebuilt
//! at most every [`RELEASES_CACHE_TTL`]; failed or timed-out rebuilds back off
//! for [`RETRY_BACKOFF`] before the next attempt. The underlying feed pages ride
//! Qobuz's own request cache, so repeat calls are cheap.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::Mutex;

use crate::library::{Album, AlbumFilter, Catalog};
use crate::qobuz::Client as QobuzClient;
use crate::recommend::RecommendService;

/// How long a filtered feed stays fresh before the next request rebuilds it.
const RELEASES_CACHE_TTL: Duration = Duration::from_secs(3 * 3600);
/// Feed pages fetched per rebuild (Qobuz caps a page at 100).
const FEED_PAGES: usize = 3;
const FEED_PAGE_SIZE: i32 = 100;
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

/// Pure selection step: keep the releases whose primary artist is among the
/// user's library artists, in feed order (editorial, newest-ish first), capped
/// at `limit`. Matching is case-insensitive on trimmed names.
fn select_by_known_artists(
    albums: &[Album],
    known_artists: &std::collections::HashSet<String>,
    limit: usize,
) -> Vec<Album> {
    albums
        .iter()
        .filter(|a| {
            let key = normalize_artist(&a.artist);
            !key.is_empty() && known_artists.contains(&key)
        })
        .take(limit)
        .cloned()
        .collect()
}

/// Normalizes an artist name for matching: trimmed and lowercased.
fn normalize_artist(name: &str) -> String {
    name.trim().to_lowercase()
}

/// What the cache entry was built from; a mismatch forces a rebuild.
#[derive(PartialEq)]
struct CacheKey {
    /// Library generation: adding/removing albums changes the known-artist set.
    generation: u64,
    /// Whether Qobuz was connected at build time; connecting or disconnecting
    /// invalidates the entry instead of pinning its emptiness.
    qobuz_connected: bool,
    limit: usize,
}

struct CachedReleases {
    built_at: Instant,
    generation: u64,
    qobuz_connected: bool,
    limit: usize,
    resp: Arc<RecentReleasesResponse>,
}

impl CachedReleases {
    fn matches(&self, key: &CacheKey) -> bool {
        self.generation == key.generation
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

    /// Filtered releases, cached per `(generation, qobuz_connected, limit)` and
    /// TTL. Returns an empty row (UI hides the shelf) when Qobuz is disconnected
    /// or none of the user's artists released anything in the feed window.
    pub async fn for_you(&self, limit: usize) -> Arc<RecentReleasesResponse> {
        let key = CacheKey {
            generation: self.recommend.catalog.catalog_generation(),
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

    /// Cache a successful rebuild. `feed_reachable == false` means the raw fetch
    /// yielded nothing while Qobuz was connected — a broken feed rather than a
    /// genuinely quiet week: back off instead of caching that emptiness, and
    /// prefer any prior row.
    async fn record_success(
        &self,
        resp: RecentReleasesResponse,
        feed_reachable: bool,
        key: &CacheKey,
    ) -> Arc<RecentReleasesResponse> {
        if resp.items.is_empty() && key.qobuz_connected && !feed_reachable {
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

        // The user's artists: primary artist names across all available albums
        // (local library + synced Qobuz favorites).
        let known = known_artist_names(&self.recommend.catalog);
        if known.is_empty() {
            return (RecentReleasesResponse::empty(), true);
        }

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

        let items = select_by_known_artists(&albums, &known, limit);
        tracing::debug!(
            candidates = albums.len(),
            matched = items.len(),
            known_artists = known.len(),
            "filtered recent releases by library artists"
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

/// Normalized primary-artist names across the user's available albums.
fn known_artist_names(catalog: &Catalog) -> std::collections::HashSet<String> {
    let albums = catalog
        .query_albums(&AlbumFilter {
            group_versions: true,
            limit: 100_000,
            ..Default::default()
        })
        .map(|(v, _)| v)
        .unwrap_or_default();
    albums
        .iter()
        .filter(|a| a.available)
        .filter_map(|a| {
            let key = normalize_artist(&a.artist);
            if key.is_empty() { None } else { Some(key) }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_album(id: &str, artist: &str) -> Album {
        Album {
            id: id.to_string(),
            artist: artist.to_string(),
            ..Default::default()
        }
    }

    fn known(names: &[&str]) -> std::collections::HashSet<String> {
        names.iter().map(|n| normalize_artist(n)).collect()
    }

    #[test]
    fn keeps_only_releases_by_known_library_artists() {
        let albums = vec![
            mk_album("a", "Fiona Apple"),
            mk_album("b", "Unknown Artist"),
            mk_album("c", "Björk"),
        ];
        let set = known(&["fiona apple", "björk"]);
        let picked = select_by_known_artists(&albums, &set, 10);
        assert_eq!(
            picked.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["a", "c"]
        );
    }

    #[test]
    fn matching_is_case_insensitive_and_trimmed() {
        let albums = vec![mk_album("a", "  The National ")];
        assert_eq!(
            select_by_known_artists(&albums, &known(&["the national"]), 10).len(),
            1
        );
        assert!(select_by_known_artists(&albums, &known(&["national"]), 10).is_empty());
    }

    #[test]
    fn respects_limit_and_feed_order() {
        let albums = vec![
            mk_album("a", "A"),
            mk_album("b", "B"),
            mk_album("c", "C"),
            mk_album("d", "D"),
        ];
        let set = known(&["a", "b", "c", "d"]);
        let picked = select_by_known_artists(&albums, &set, 2);
        assert_eq!(
            picked.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["a", "b"]
        );
    }

    #[test]
    fn quiet_weeks_yield_empty_without_padding() {
        let albums = vec![mk_album("a", "Somebody Else")];
        assert!(select_by_known_artists(&albums, &known(&["Fiona Apple"]), 10).is_empty());
    }

    #[test]
    fn empty_library_matches_nothing() {
        let albums = vec![mk_album("a", "Fiona Apple")];
        assert!(select_by_known_artists(&albums, &known(&[]), 10).is_empty());
    }
}
