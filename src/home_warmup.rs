//! One server-local edition for each personalized Home shelf. Only the
//! scheduler starts builds; a section GET can wake it and read the result.

use std::sync::{Arc, Mutex};

use chrono::Local;
use serde_json::json;
use tokio::sync::Semaphore;

use crate::api::AppState;
use crate::releases::Feed;
use crate::warmup::{Outcome, Schedule, WarmTask};

pub const HOME_SHELF_LIMIT: usize = 24;

#[derive(Clone, Copy)]
pub(crate) enum Shelf {
    Picks,
    Mixes,
    Releases(Feed),
}

const SHELVES: [Shelf; 4] = [
    Shelf::Picks,
    Shelf::Mixes,
    Shelf::Releases(Feed::NewReleases),
    Shelf::Releases(Feed::Popular),
];

impl Shelf {
    fn id(self) -> &'static str {
        match self {
            Self::Picks => "daily-picks",
            Self::Mixes => "mixes",
            Self::Releases(Feed::NewReleases) => "new-releases",
            Self::Releases(Feed::Popular) => "popular",
        }
    }

    fn job(self) -> &'static str {
        match self {
            Self::Picks => "home.daily-picks",
            Self::Mixes => "home.mixes",
            Self::Releases(Feed::NewReleases) => "home.new-releases",
            Self::Releases(Feed::Popular) => "home.popular",
        }
    }

    /// Retry ownership lasts only for this edition, model and provider scope.
    fn scope(self, st: &AppState) -> Option<String> {
        let (_, variant, engine) = st.recommend()?.home_model();
        let engine = engine?;
        let qb = st.qobuz.as_ref().map(|q| q.status());
        let connected = qb.as_ref().is_some_and(|q| q.authenticated);
        if !connected && matches!(self, Self::Releases(_)) {
            return None;
        }
        let status = st.catalog.status();
        if status.scanning
            || status.albums == 0
            // The recovery job and Home start concurrently. Don't publish
            // today's edition from a reset mirror before its first attempt.
            || status.providers.iter().any(|p| {
                p.provider == crate::library::SOURCE_QOBUZ && p.connected && p.last_sync_at.is_none()
            })
            || (!connected && status.remote_albums > 0)
        {
            return None;
        }
        Some(format!(
            "{}:{}:{}:{}:{}",
            Local::now().date_naive(),
            variant.as_str(),
            engine.model_version,
            connected,
            qb.map(|q| q.cache_epoch).unwrap_or_default()
        ))
    }

    async fn item_count(self, st: &AppState) -> Option<usize> {
        match self {
            Self::Picks => Some(
                st.daily_picks()?
                    .cached(HOME_SHELF_LIMIT)
                    .await?
                    .items
                    .len(),
            ),
            Self::Mixes => Some(st.mixes()?.cached().await?.mixes.len()),
            Self::Releases(feed) => Some(
                st.releases()?
                    .cached(feed, HOME_SHELF_LIMIT)
                    .await?
                    .items
                    .len(),
            ),
        }
    }

    async fn reconcile(self, st: &AppState, provider: &Semaphore) -> (Outcome, usize) {
        if let Some(n) = self.item_count(st).await {
            return (Outcome::Unchanged, n);
        }
        // The metadata prewarm lane admits one producer at a time. Queue only
        // these fixed jobs, never individual clients or candidate albums.
        let _permit = if matches!(self, Self::Mixes) {
            None
        } else {
            Some(
                provider
                    .acquire()
                    .await
                    .expect("Home semaphore is never closed"),
            )
        };
        let Some(scope) = self.scope(st) else {
            return (Outcome::NotReady, 0);
        };
        match self {
            Self::Picks => {
                if let Some(picks) = st.daily_picks() {
                    picks.picks(HOME_SHELF_LIMIT).await;
                }
            }
            Self::Mixes => {
                if let Some(mixes) = st.mixes() {
                    mixes.list().await;
                }
            }
            Self::Releases(feed) => {
                let Some(rec) = st.recommend() else {
                    return (Outcome::NotReady, 0);
                };
                if !tokio::task::spawn_blocking(move || rec.taste_profile().is_some())
                    .await
                    .unwrap_or(false)
                {
                    return (Outcome::NotReady, 0);
                }
                if let Some(releases) = st.releases() {
                    match feed {
                        Feed::NewReleases => releases.new_releases(HOME_SHELF_LIMIT).await,
                        Feed::Popular => releases.popular(HOME_SHELF_LIMIT).await,
                    };
                }
            }
        }
        if self.scope(st).as_ref() != Some(&scope) {
            return (Outcome::NotReady, 0);
        }
        match self.item_count(st).await {
            Some(n) => {
                st.manager
                    .broadcast("home.updated", &json!({"sections": [self.id()]}));
                (Outcome::Published, n)
            }
            None => (Outcome::Failed, 0),
        }
    }

    /// Don't hold a request open for the duration of a provider timeout.
    pub(crate) async fn read<T, F: Future<Output = Option<T>>>(
        self,
        st: &AppState,
        cached: impl Fn() -> F,
    ) -> Option<T> {
        if !st
            .recommend()
            .is_some_and(|rec| rec.enabled() && rec.engine().is_some())
        {
            return None;
        }
        if let Some(row) = cached().await {
            return Some(row);
        }
        st.jobs.request(self.job()).await;
        cached().await
    }
}

pub fn invalidate(st: &AppState) {
    st.manager
        .broadcast("home.updated", &json!({"sections": SHELVES.map(Shelf::id)}));
    st.jobs.invalidate();
}

/// Called once, after attaching the services and before starting the runner.
pub fn register_home_shelves(state: &Arc<AppState>) {
    // Only releases wait on a nonempty taste profile. Matched enrichment
    // advances catalog generation, so reconcile will rebuild a cached miss.
    if let Some(worker) = state.enrichment() {
        let jobs = Arc::downgrade(&state.jobs);
        worker.set_on_enriched(move || {
            if let Some(jobs) = jobs.upgrade() {
                jobs.wake_blocked(Shelf::Releases(Feed::NewReleases).job());
                jobs.wake_blocked(Shelf::Releases(Feed::Popular).job());
            }
        });
    }
    let provider = Arc::new(Semaphore::new(1));
    let date = Arc::new(Mutex::new(Local::now().date_naive()));
    let store = state
        .cache
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|c| c.namespace("jobs"));
    for shelf in SHELVES {
        let gate = Arc::downgrade(state);
        let work = gate.clone();
        let provider = provider.clone();
        let date = date.clone();
        state.jobs.add(
            WarmTask::new(
                shelf.job(),
                Schedule::DailyLocalMidnight,
                move || {
                    let st = gate.upgrade()?;
                    // Remove yesterday's rows even if no replacement is ready.
                    let today = Local::now().date_naive();
                    let previous = std::mem::replace(
                        &mut *date.lock().unwrap_or_else(|e| e.into_inner()),
                        today,
                    );
                    if previous != today {
                        st.manager.broadcast(
                            "home.updated",
                            &json!({"sections": SHELVES.map(Shelf::id)}),
                        );
                    }
                    shelf.scope(&st)
                },
                move || {
                    let st = work.upgrade();
                    let provider = provider.clone();
                    Box::pin(async move {
                        let Some(st) = st else {
                            return (Outcome::Cancelled, 0);
                        };
                        crate::qobuz::client::prewarm(shelf.reconcile(&st, &provider)).await
                    })
                },
            )
            .with_store(store.clone()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{Album, Catalog, SOURCE_LOCAL, SOURCE_TYPE_LOCAL, Track};
    use crate::queue::{Manager, StreamMode};
    use crate::resolver::{EnrichmentWorker, ResolverConfig};
    use crate::{qobuz, recommend::RecommendService, warmup};
    use axum::{
        Json, Router,
        routing::{get, post},
    };
    use std::time::Duration;

    #[tokio::test]
    async fn enrichment_unblocks_release_jobs_without_a_home_request() {
        let app = Router::new()
            .route(
                "/v1/resolve/release",
                post(|| async {
                    Json(json!({"matched":true,"release":{"release_group_mbid":"alb-a"}}))
                }),
            )
            .route(
                "/discover/newReleases",
                get(|| async { Json(json!({"items":[{"id":"a"}],"has_more":false})) }),
            )
            .route(
                "/album/getFeatured",
                get(|| async { Json(json!({"albums":{"items":[{"id":"a"}],"total":1}})) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let qb = qobuz::Client::new(qobuz::Config {
            base_url: base_url.clone(),
            app_id: "app".into(),
            auth_token: "token".into(),
            ..Default::default()
        });
        let cat = Catalog::new_in_memory(vec![]);
        let album = Album {
            id: "local:x".into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            artist: "Nobody".into(),
            title: "Nothing".into(),
            available: true,
            ..Default::default()
        };
        let track = Track {
            id: "local:t".into(),
            album_id: album.id.clone(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            available: true,
            ..Default::default()
        };
        cat.store()
            .upsert_album_with_tracks(&album, &[track])
            .unwrap();
        let mgr = Manager::new(cat.clone(), Some(qb.clone()), 4320, StreamMode::Relay);
        let st = AppState::new(cat.clone(), Some(qb.clone()), mgr, None, String::new());
        let rec = RecommendService::new(
            cat.clone(),
            Some(qb),
            Default::default(),
            st.shutdown.clone(),
        );
        let _dir = rec.install_fixture_engine();
        assert!(rec.taste_profile().is_none());
        st.set_recommend(rec.clone());
        let worker = EnrichmentWorker::new(
            cat,
            ResolverConfig {
                base_url,
                api_key: "test".into(),
                enabled: true,
                min_request_gap: Duration::ZERO,
                ..Default::default()
            },
            st.shutdown.clone(),
        );
        st.set_enrichment(worker.clone());
        register_home_shelves(&st);
        let runner = warmup::spawn(st.jobs.clone(), st.shutdown.clone());
        wait_for_releases(&st, "notReady").await;
        let before = st.jobs.diagnostics();
        assert_eq!(worker.run_once().await, 1);
        assert_eq!(worker.status().stats.partial_albums, 1);
        wait_for_releases(&st, "published").await;
        assert!(rec.taste_profile().is_some());
        let after = st.jobs.diagnostics();
        for shelf in [Shelf::Picks, Shelf::Mixes] {
            assert_eq!(
                job(&before, shelf)["lastAttempt"],
                job(&after, shelf)["lastAttempt"]
            );
        }
        st.shutdown.cancel();
        runner.await.unwrap();
        server.abort();
    }

    fn job(jobs: &serde_json::Value, shelf: Shelf) -> &serde_json::Value {
        jobs["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["id"] == shelf.job())
            .unwrap()
    }

    async fn wait_for_releases(st: &AppState, outcome: &str) {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let jobs = st.jobs.diagnostics();
                if SHELVES.into_iter().all(|shelf| {
                    let expected = match shelf {
                        Shelf::Releases(_) => outcome,
                        Shelf::Picks | Shelf::Mixes => "published",
                    };
                    job(&jobs, shelf)["outcome"] == expected
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("expected {outcome}: {}", st.jobs.diagnostics()));
    }
}
