//! Home shelf warm tasks: daily picks and today's mixes, registered with the
//! generic [`crate::warmup`] runner.
//!
//! Both shelves rotate at local midnight and persist their day's row to the
//! app's SQLite cache (see [`DailyPicksService`] and [`MixService`]), so the
//! runner's job is narrow: warm as soon as the recommender engine is ready
//! (startup) and again at each midnight, keeping home loads off the cold
//! build path. Warming before the engine is ready would only produce
//! non-durable fallback rows, so engine readiness gates both tasks; the
//! runner still warms after its bounded wait so a missing engine degrades
//! to today's behavior instead of stalling the loop.

use std::sync::Arc;

use crate::api::AppState;
use crate::warmup::{BoxFuture, Schedule, WarmRegistry, WarmTask};

/// Row size the web home view requests (mirrors `HOME_ALBUM_LIMIT` in
/// `web/src/components/HomeView.tsx`). Warming other limits still works:
/// those requests fall through to the persisted shelf, then to an on-demand
/// build that persists its own row.
pub const HOME_SHELF_LIMIT: usize = 24;

/// Ready gate for both shelves: embeddings must be loaded for a durable row.
fn engine_ready(state: &Arc<AppState>) -> impl Fn() -> bool + Send + Sync + 'static {
    let st = Arc::clone(state);
    move || st.recommend().and_then(|r| r.engine()).is_some()
}

/// Register the home shelf tasks with `registry`; call before
/// [`crate::warmup::spawn`].
pub fn register_home_shelves(registry: &WarmRegistry, state: Arc<AppState>) {
    registry.add(WarmTask::new(
        "daily-picks",
        Schedule::DailyLocalMidnight,
        engine_ready(&state),
        {
            let st = Arc::clone(&state);
            move || -> BoxFuture<'static> {
                let st = Arc::clone(&st);
                Box::pin(async move {
                    if let Some(picks) = st.daily_picks() {
                        let resp = picks.picks(HOME_SHELF_LIMIT).await;
                        tracing::info!(items = resp.items.len(), "home warm-up: daily picks ready");
                    }
                })
            }
        },
    ));

    registry.add(WarmTask::new(
        "today-mixes",
        Schedule::DailyLocalMidnight,
        engine_ready(&state),
        {
            let st = Arc::clone(&state);
            move || -> BoxFuture<'static> {
                let st = Arc::clone(&st);
                Box::pin(async move {
                    if let Some(mixes) = st.mixes() {
                        let resp = mixes.list().await;
                        tracing::info!(
                            mixes = resp.mixes.len(),
                            "home warm-up: today's mixes ready"
                        );
                    }
                })
            }
        },
    ));
}
