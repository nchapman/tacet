//! Taste-filtered Qobuz release shelves: the new-releases and most-streamed feeds
//! narrowed through the user's taste.
//!
//! Both feeds are editorial or chart-driven and broad; this module turns them into
//! personal rows by scoring every candidate against the cached [`tacet_rec::TasteProfile`]
//! (album embedding first, artist embedding as fallback, z-scored against the catalog
//! background — the same machinery as Discover reranking) and keeping only the
//! releases whose affinity is clearly above the user's baseline. New releases are
//! presented newest-first; popular picks stay in Qobuz's chart order — the ranking is
//! theirs, the relevance filter is ours. Nothing weak is shown: an
//! empty shelf hides the home row rather than diluting it with generic lists.
//!
//! The scheduler owns retries and deadlines. A completed daily ranking, including
//! a healthy empty selection, survives provider expiry and library changes.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::cache::{Namespaced, Ttl};
use crate::library::Album;
use crate::qobuz::Client as QobuzClient;
use crate::recommend::RecommendService;
use crate::recommend::profile::{ReleaseProfile, score_albums_for_query};

/// Feed pages fetched per rebuild (Qobuz caps a page at 100).
const FEED_PAGES: usize = 3;
/// Minimum personalized z-score for a release to survive the filter. Z-scores are
/// standardized against the library background; ~1 is "clearly above average
/// affinity" and the observed top-of-feed scores run 3-6, so a bar of 3 keeps only
/// releases that are strong matches for the user's taste clusters.
const MIN_PERSONAL_Z: f32 = 3.0;
/// Which Qobuz feed a filtered shelf is built from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

/// Only durable scope participates in disk identity. The process counters fence
/// in-flight operations and RAM hits but start over on a warm restart.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct Scope {
    feed: Feed,
    epoch: String,
    variant: String,
    model: String,
}

impl Scope {
    fn key(&self) -> String {
        format!(
            "releases:v1:{}:{}:{}:{}",
            self.feed.slug(),
            self.epoch,
            self.variant,
            self.model
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Session {
    scope: Scope,
    date: NaiveDate,
    auth_gen: u64,
    operation: u64,
}

#[derive(Serialize, Deserialize)]
struct Edition {
    scope: Scope,
    date: NaiveDate,
    generation: u64,
    page_checks: Vec<DateTime<Utc>>,
    built_at: DateTime<Utc>,
    next_boundary: DateTime<Utc>,
    revision: String,
    items: Vec<Album>,
}

impl Edition {
    fn revision(items: &[Album]) -> String {
        hex::encode(Sha256::digest(
            serde_json::to_vec(items).expect("serializable albums"),
        ))
    }

    fn new(
        session: &Session,
        generation: u64,
        page_checks: Vec<DateTime<Utc>>,
        items: Vec<Album>,
    ) -> Self {
        let built_at = Utc::now();
        let local = built_at.with_timezone(&Local);
        let next_boundary = crate::warmup::next_midnight(local).with_timezone(&Utc);
        Self {
            scope: session.scope.clone(),
            date: session.date,
            generation,
            page_checks,
            built_at,
            next_boundary,
            revision: Self::revision(&items),
            items,
        }
    }

    fn valid(&self, session: &Session, now: DateTime<Utc>) -> bool {
        self.scope == session.scope
            && self.date == session.date
            && self.date == now.with_timezone(&Local).date_naive()
            && self.date == self.built_at.with_timezone(&Local).date_naive()
            && self.built_at <= now
            && self.next_boundary > self.built_at
            && (1..=FEED_PAGES).contains(&self.page_checks.len())
            && self.page_checks.iter().all(|t| *t <= self.built_at)
            && self.items.len() <= RELEASES_MAX_LIMIT as usize
            && self.revision == Self::revision(&self.items)
    }

    fn prefix(&self, limit: usize) -> Arc<RecentReleasesResponse> {
        Arc::new(RecentReleasesResponse {
            items: self.items.iter().take(limit).cloned().collect(),
            updated_at: self.built_at.to_rfc3339(),
        })
    }
}

struct Editions {
    ram: Mutex<HashMap<Feed, (Session, Arc<Edition>)>>,
    persistent: Option<Namespaced>,
}

impl Editions {
    async fn read(&self, session: &Session) -> Option<Arc<Edition>> {
        let mut ram = self.ram.lock().await;
        if let Some((owner, row)) = ram.get(&session.scope.feed)
            && owner == session
            && row.built_at <= Utc::now()
        {
            return Some(row.clone());
        }
        let ns = self.persistent.clone()?;
        let key = session.scope.key();
        // The blocking portion is read-only. A cancelled lookup cannot even
        // hydrate RAM, much less start acquisition or publish a new result.
        let row: Edition = tokio::task::spawn_blocking(move || ns.get_json(&key))
            .await
            .ok()?
            .ok()??;
        if !row.valid(session, Utc::now()) {
            return None;
        }
        let row = Arc::new(row);
        ram.insert(session.scope.feed, (session.clone(), row.clone()));
        Some(row)
    }

    async fn publish(
        &self,
        session: &Session,
        row: Arc<Edition>,
        current: impl Fn() -> bool,
    ) -> Option<Arc<Edition>> {
        let mut ram = self.ram.lock().await;
        if !row.valid(session, Utc::now()) || !current() {
            return None;
        }
        if let Some(ns) = &self.persistent
            && ns
                .set_json(
                    &session.scope.key(),
                    row.as_ref(),
                    Ttl::After(Duration::from_secs(36 * 3600)),
                )
                .is_err()
        {
            tracing::warn!(feed = ?session.scope.feed, "release shelf persistence degraded");
        }
        ram.insert(session.scope.feed, (session.clone(), row.clone()));
        Some(row)
    }
}

struct Candidates {
    albums: Vec<Album>,
    page_checks: Vec<DateTime<Utc>>,
}

async fn acquire(
    qobuz: &QobuzClient,
    feed: Feed,
    current: impl Fn() -> bool,
) -> Option<Candidates> {
    let mut albums = Vec::new();
    let mut seen = HashSet::new();
    let mut page_checks = Vec::new();
    let mut offset = 0;
    let mut total = None;
    for _ in 0..FEED_PAGES {
        if !current() {
            return None;
        }
        let page = qobuz.release_page(feed.slug(), offset, total).await.ok()?;
        page_checks.push(Utc::now());
        albums.extend(
            page.items
                .into_iter()
                .filter(|a| !a.id.is_empty() && seen.insert(a.id.clone())),
        );
        let Some(next) = page.next_offset else { break };
        offset = next;
        total = page.total;
    }
    Some(Candidates {
        albums,
        page_checks,
    })
}

/// One completed ranking per feed. Only acquisition is serialized across feeds;
/// readers never wait on the provider or a profile rebuild.
pub struct RecentReleasesService {
    recommend: Arc<RecommendService>,
    qobuz: Option<Arc<QobuzClient>>,
    editions: Editions,
    acquisition: Mutex<()>,
    pending: crate::singleflight::SingleFlight<Session, Arc<Edition>, ()>,
}

impl RecentReleasesService {
    pub fn new(recommend: Arc<RecommendService>, qobuz: Option<Arc<QobuzClient>>) -> Self {
        Self::with_cache(recommend, qobuz, None)
    }

    pub fn with_cache(
        recommend: Arc<RecommendService>,
        qobuz: Option<Arc<QobuzClient>>,
        persistent: Option<Namespaced>,
    ) -> Self {
        Self {
            recommend,
            qobuz,
            editions: Editions {
                ram: Mutex::default(),
                persistent,
            },
            acquisition: Default::default(),
            pending: Default::default(),
        }
    }

    fn capture(&self, feed: Feed) -> Option<(Session, ReleaseProfile)> {
        let status = self.qobuz.as_ref()?.status();
        if !status.authenticated {
            return None;
        }
        let input = self.recommend.release_profile()?;
        let session = Session {
            scope: Scope {
                feed,
                epoch: status.cache_epoch,
                variant: input.variant.as_str().into(),
                model: input.engine.model_version.clone(),
            },
            date: Local::now().date_naive(),
            auth_gen: status.auth_gen,
            operation: input.operation,
        };
        Some((session, input))
    }

    fn current(&self, session: &Session) -> bool {
        self.capture(session.scope.feed)
            .is_some_and(|(s, _)| s == *session)
    }

    pub(crate) async fn cached(
        &self,
        feed: Feed,
        limit: usize,
    ) -> Option<Arc<RecentReleasesResponse>> {
        let (session, _) = self.capture(feed)?;
        let row = tokio::time::timeout(Duration::from_millis(100), self.editions.read(&session))
            .await
            .ok()??;
        let response = row.prefix(limit);
        self.current(&session).then_some(response)
    }

    pub async fn new_releases(&self, limit: usize) -> Arc<RecentReleasesResponse> {
        self.filtered(Feed::NewReleases, limit).await
    }

    pub async fn popular(&self, limit: usize) -> Arc<RecentReleasesResponse> {
        self.filtered(Feed::Popular, limit).await
    }

    async fn filtered(&self, feed: Feed, limit: usize) -> Arc<RecentReleasesResponse> {
        let cold = || Arc::new(RecentReleasesResponse::empty());
        let Some((session, input)) = self.capture(feed) else {
            return cold();
        };
        // Inline leadership preserves scheduler prewarm admission and cancellation.
        let result = self
            .pending
            .work_inline(session.clone(), async {
                if let Some(row) = self.editions.read(&session).await {
                    return Ok(row);
                }
                self.build(&session, input).await.ok_or(())
            })
            .await;
        let Ok(row) = result else { return cold() };
        let response = row.prefix(limit);
        if self.current(&session) {
            response
        } else {
            cold()
        }
    }

    async fn build(&self, session: &Session, input: ReleaseProfile) -> Option<Arc<Edition>> {
        let feed = session.scope.feed;
        let current = || {
            self.recommend.catalog.catalog_generation() == input.generation
                && self.capture(feed).is_some_and(|(s, p)| {
                    s == *session
                        && Arc::ptr_eq(&p.engine, &input.engine)
                        && Arc::ptr_eq(&p.profile, &input.profile)
                })
        };
        let qobuz = self.qobuz.as_ref()?;
        let permit = self.acquisition.lock().await;
        if !current() {
            return None;
        }
        let query = input
            .engine
            .resolve_profile_query(&input.profile, &[])
            .ok()??;
        // The engine returns a zero-filled batch on a dimension mismatch.
        // Reject it as an unusable query, not a confirmed empty shelf.
        if query.query_vector.len() != input.engine.dim
            || query.query_vector.iter().any(|v| !v.is_finite())
        {
            return None;
        }
        let Candidates {
            albums,
            page_checks,
        } = acquire(qobuz, feed, current).await?;
        drop(permit);
        if !current() {
            return None;
        }
        // A bounded batch (at most 300 rows). Keep ownership in the job rather
        // than leaving a detached scoring worker on timeout or shutdown.
        let score = || score_albums_for_query(&albums, &input.engine, &query);
        let scores = match tokio::runtime::Handle::current().runtime_flavor() {
            tokio::runtime::RuntimeFlavor::MultiThread => tokio::task::block_in_place(score),
            _ => score(),
        };
        // NEG_INFINITY is the intentional unmapped sentinel.
        if scores.iter().any(|s| s.is_nan() || *s == f32::INFINITY) {
            return None;
        }
        let items = select_for_you(
            &albums,
            &scores,
            MIN_PERSONAL_Z,
            RELEASES_MAX_LIMIT as usize,
            feed == Feed::NewReleases,
        );
        tracing::debug!(?feed, candidates = albums.len(), kept = items.len(), top_scores = ?score_snapshot(&scores, 16), "scored release feed");
        tokio::task::yield_now().await;
        let row = Arc::new(Edition::new(session, input.generation, page_checks, items));
        self.editions.publish(session, row, current).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::cache::{Cache, CacheOptions};
    use crate::qobuz::{Config, client::prewarm};
    use axum::{Json, Router, extract::Query, routing::get};
    use serde_json::json;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    fn session(feed: Feed) -> Session {
        Session {
            scope: Scope {
                feed,
                epoch: "account".into(),
                variant: "mini".into(),
                model: "v1".into(),
            },
            auth_gen: 1,
            operation: 2,
            date: Local::now().date_naive(),
        }
    }

    #[tokio::test]
    async fn restart_restores_full_ranking_and_confirmed_empty_but_not_other_scopes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("home.db");
        let open = || Editions {
            ram: Mutex::default(),
            persistent: Some(
                Cache::open(path.to_str().unwrap(), CacheOptions::default())
                    .unwrap()
                    .namespace("home"),
            ),
        };
        let mut releases = session(Feed::NewReleases);
        let popular = session(Feed::Popular);
        let items = (0..50).map(|i| mk_album(&format!("qobuz:{i}"))).collect();
        let full = Arc::new(Edition::new(&releases, 999, vec![Utc::now()], items));
        let empty = Arc::new(Edition::new(&popular, 999, vec![Utc::now()], vec![]));
        let store = open();
        store
            .publish(&releases, full.clone(), || true)
            .await
            .unwrap();
        store.publish(&popular, empty, || true).await.unwrap();
        drop(store);
        let store = open();
        releases.auth_gen = 0;
        releases.operation = 0;
        let row = store.read(&releases).await.unwrap();
        assert_eq!(row.prefix(6).items[5].id, "qobuz:5");
        assert_eq!(row.prefix(24).items.len(), 24);
        assert_eq!(row.prefix(100).items.len(), 50);
        assert_eq!(row.prefix(1).updated_at, full.built_at.to_rfc3339());
        let hit = store.read(&popular).await.unwrap().prefix(24);
        assert!(hit.items.is_empty() && !hit.updated_at.is_empty());
        let mut changed = releases.clone();
        changed.scope.epoch = "other".into();
        assert!(store.read(&changed).await.is_none());
        changed = releases.clone();
        changed.scope.variant = "full".into();
        assert!(store.read(&changed).await.is_none());
        changed = releases.clone();
        changed.scope.model = "v2".into();
        assert!(store.read(&changed).await.is_none());
        changed = releases.clone();
        changed.date = changed.date.succ_opt().unwrap();
        assert!(store.read(&changed).await.is_none());
        assert!(store.read(&releases).await.is_some());
    }

    #[test]
    fn invalid_or_future_snapshots_are_misses() {
        let s = session(Feed::NewReleases);
        let mut row = Edition::new(&s, 1, vec![Utc::now()], vec![mk_album("qobuz:1")]);
        assert!(row.valid(&s, Utc::now()));
        assert!(!row.valid(&s, row.built_at - chrono::Duration::seconds(1)));
        row.items.clear();
        assert!(!row.valid(&s, Utc::now()));
        row.revision = Edition::revision(&row.items);
        row.page_checks.clear();
        assert!(!row.valid(&s, Utc::now()));
    }

    async fn mock(
        app: Router,
        cache: Option<Arc<Cache>>,
    ) -> (Arc<QobuzClient>, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (
            QobuzClient::new(Config {
                base_url,
                cache,
                app_id: "app".into(),
                auth_token: "token".into(),
                ..Default::default()
            }),
            server,
        )
    }

    #[tokio::test]
    async fn release_acquisition_obeys_raw_offsets_depth_and_prewarm_admission() {
        let app = Router::new()
            .route(
                "/discover/newReleases",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q["limit"], "100");
                    let items = match q["offset"].as_str() {
                        "0" => json!([{"id":"filtered", "rights":{"streamable":false}}]),
                        "1" => json!([{"id":"a"}, {"id":"a"}]),
                        "3" => json!([{"id":"a"}, {"id":"b"}]),
                        _ => panic!("unexpected page"),
                    };
                    Json(json!({"items":items, "has_more":true}))
                }),
            )
            .route(
                "/album/getFeatured",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q["type"], "most-streamed");
                    let items = match q["offset"].as_str() {
                        "0" => {
                            json!([{"id":"1", "streamable":false}, {"id":"2", "streamable":false}])
                        }
                        "2" => json!([{"id":"3"}]),
                        _ => panic!("unexpected page"),
                    };
                    Json(json!({"albums":{"items":items, "total":3}}))
                }),
            );
        let (qb, srv) = mock(app, None).await;
        let new = prewarm(acquire(&qb, Feed::NewReleases, || true))
            .await
            .unwrap();
        assert_eq!(
            new.albums.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            ["qobuz:a", "qobuz:b"]
        );
        let chart = prewarm(acquire(&qb, Feed::Popular, || true)).await.unwrap();
        assert_eq!(chart.albums.len(), 1);
        assert_eq!(chart.albums[0].id, "qobuz:3");
        let stats = qb.metadata_cache_stats();
        assert_eq!(stats["operations"]["discover"]["prewarm"], 5);
        assert_eq!(stats["operations"]["discover"]["upstreamAttempts"], 5);
        srv.abort();
    }

    #[tokio::test]
    async fn cancelled_build_cannot_publish_and_retry_is_shared_across_limits_and_profile_changes()
    {
        let started = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new(tokio::sync::Notify::new());
        let signal = started.clone();
        let resume = gate.clone();
        let app = Router::new().route(
            "/album/getFeatured",
            get(move || {
                let signal = signal.clone();
                let resume = resume.clone();
                async move {
                    signal.notify_one();
                    resume.notified().await;
                    Json(
                        json!({"albums":{"total":1,"items":[{"id":"unmapped","title":"Unknown"}]}}),
                    )
                }
            }),
        );
        let (qb, srv) = mock(app, None).await;
        let catalog = crate::library::Catalog::new_in_memory(vec![]);
        let seed = |name: &str| {
            let album = Album {
                id: format!("local:{name}"),
                source: crate::library::SOURCE_LOCAL.into(),
                artist: format!("Artist {name}"),
                title: format!("Album {name}"),
                available: true,
                ..Default::default()
            };
            catalog
                .store()
                .upsert_album_with_tracks(&album, &[])
                .unwrap();
        };
        seed("A");
        let rec = RecommendService::new(
            catalog.clone(),
            Some(qb.clone()),
            Default::default(),
            Default::default(),
        );
        let _dir = rec.install_fixture_engine();
        let first_profile = rec.taste_profile().unwrap();
        let ns = Cache::open(":memory:", CacheOptions::default())
            .unwrap()
            .namespace("home");
        let service =
            || RecentReleasesService::with_cache(rec.clone(), Some(qb.clone()), Some(ns.clone()));
        let svc = service();
        tokio::select! {
            _ = started.notified() => (),
            _ = prewarm(svc.popular(6)) => panic!("should be waiting for provider"),
        }
        assert!(svc.cached(Feed::Popular, 6).await.is_none());
        // Shared metadata may finish after the owner is dropped, but shelf
        // publication must require another explicit job.
        gate.notify_one();
        assert!(ns.keys("*").unwrap().is_empty());
        let (a, b, c, d) = Box::pin(prewarm(async {
            tokio::join!(
                svc.popular(6),
                svc.popular(24),
                svc.popular(10),
                svc.popular(50)
            )
        }))
        .await;
        assert!(!a.updated_at.is_empty());
        for row in [b, c, d] {
            assert_eq!(row.updated_at, a.updated_at);
        }
        seed("B");
        assert!(!Arc::ptr_eq(&first_profile, &rec.taste_profile().unwrap()));
        assert_eq!(svc.popular(24).await.updated_at, a.updated_at);
        let fresh = service();
        assert_eq!(
            fresh.cached(Feed::Popular, 24).await.unwrap().updated_at,
            a.updated_at
        );
        let stats = qb.metadata_cache_stats();
        assert_eq!(stats["operations"]["discover"]["upstreamAttempts"], 1);
        assert_eq!(stats["operations"]["discover"]["prewarm"], 2);
        qb.set_credentials("", "", "second");
        assert!(svc.cached(Feed::Popular, 6).await.is_none());
        assert!(fresh.cached(Feed::Popular, 6).await.is_none());
        srv.abort();
    }

    #[tokio::test]
    async fn switching_accounts_during_a_page_discards_the_old_feed() {
        let entered = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        let started = entered.clone();
        let gate = resume.clone();
        let app = Router::new().route(
            "/discover/newReleases",
            get(move || {
                let started = started.clone();
                let gate = gate.clone();
                async move {
                    started.notify_one();
                    gate.notified().await;
                    Json(json!({"items":[{"id":"old"}], "has_more":true}))
                }
            }),
        );
        let (qb, srv) = mock(app, None).await;
        let generation = qb.auth_gen();
        let (result, _) = tokio::join!(
            acquire(&qb, Feed::NewReleases, || qb.auth_gen() == generation),
            async {
                entered.notified().await;
                qb.set_credentials("", "", "second");
                resume.notify_one();
            }
        );
        assert!(result.is_none());
        assert_eq!(
            qb.metadata_cache_stats()["operations"]["discover"]["upstreamAttempts"],
            1
        );
        srv.abort();
    }

    #[tokio::test]
    async fn superseded_publication_cannot_displace_a_valid_edition() {
        let session = session(Feed::Popular);
        let ns = Cache::open(":memory:", CacheOptions::default())
            .unwrap()
            .namespace("home");
        let store = Editions {
            ram: Mutex::default(),
            persistent: Some(ns),
        };
        let good = Arc::new(Edition::new(
            &session,
            2,
            vec![Utc::now()],
            vec![mk_album("qobuz:current")],
        ));
        store.publish(&session, good, || true).await.unwrap();
        let late = Arc::new(Edition::new(&session, 1, vec![Utc::now()], vec![]));
        assert!(store.publish(&session, late, || false).await.is_none());
        store.ram.lock().await.clear();
        assert_eq!(
            store.read(&session).await.unwrap().items[0].id,
            "qobuz:current"
        );
    }

    #[tokio::test]
    async fn incomplete_successor_discards_first_page_and_no_profile_reads_nothing() {
        let app = Router::new().route(
            "/discover/newReleases",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                if q["offset"] == "0" {
                    Json(json!({"has_more":true, "items":[{"id":"a"}]}))
                } else {
                    Json(json!({"items":[]}))
                }
            }),
        );
        let (qb, srv) = mock(app, None).await;
        let rec = RecommendService::new(
            crate::library::Catalog::new_in_memory(vec![]),
            Some(qb.clone()),
            Default::default(),
            Default::default(),
        );
        let service = RecentReleasesService::new(rec, Some(qb.clone()));
        assert!(service.cached(Feed::NewReleases, 24).await.is_none());
        assert!(service.new_releases(24).await.updated_at.is_empty());
        assert!(service.popular(24).await.updated_at.is_empty());
        assert!(qb.metadata_cache_stats()["operations"]["discover"].is_null());
        assert!(acquire(&qb, Feed::NewReleases, || true).await.is_none());
        assert_eq!(
            qb.metadata_cache_stats()["operations"]["discover"]["upstreamAttempts"],
            2
        );
        srv.abort();
    }

    #[tokio::test]
    async fn acquisition_reuses_fresh_browsing_page_but_never_stale_on_failure() {
        let now = Arc::new(AtomicI64::new(Utc::now().timestamp_millis()));
        let clock = now.clone();
        let cache = Cache::open(
            ":memory:",
            CacheOptions {
                now_fn: Some(Arc::new(move || clock.load(Ordering::SeqCst))),
                ..Default::default()
            },
        )
        .unwrap();
        let calls = Arc::new(AtomicUsize::default());
        let count = calls.clone();
        let app = Router::new().route(
            "/discover/newReleases",
            get(move || {
                let n = count.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n == 0 {
                        Json(json!({"items":[], "has_more":false}))
                    } else {
                        Json(json!({"items":[], "has_more":true}))
                    }
                }
            }),
        );
        let (qb, srv) = mock(app, Some(cache)).await;
        qb.discover_shelf("new-releases", &[], 100, 0)
            .await
            .unwrap();
        assert!(
            acquire(&qb, Feed::NewReleases, || true)
                .await
                .unwrap()
                .albums
                .is_empty()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        now.fetch_add(16 * 60 * 1000, Ordering::SeqCst);
        assert!(acquire(&qb, Feed::NewReleases, || true).await.is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        srv.abort();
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
