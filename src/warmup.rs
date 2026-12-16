//! Generic background warm-up runner.
//!
//! A *warm task* pre-builds data that user-facing requests would otherwise
//! compute cold — the home shelves are the first example, but the registry is
//! data-agnostic (catalog feeds, artwork, recommendation bundles, …). Each
//! registered task gets two kinds of triggers:
//!
//! - **Startup**: once its ready gate passes (bounded by `ready_wait`), warm
//!   once so the first user request hits warm data.
//! - **Schedule**: [`Schedule::DailyLocalMidnight`] re-warms at each local
//!   midnight (in recomputed chunks, so clock jumps self-correct);
//!   [`Schedule::Every`] re-warms on a fixed interval; [`Schedule::Startup`]
//!   runs once and stops.
//!
//! The ready gate *delays* warming, it does not veto it: after `ready_wait`
//! elapses the task warms anyway, so warm functions must be safe — and
//! ideally idempotent — to run when their dependencies are not ready. Tasks
//! run concurrently, one subtask each; register everything before [`spawn`].

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Local;

/// Owned, spawnable future returned by a [`WarmTask`]'s warm function.
pub type BoxFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// When a task re-runs after its startup warm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schedule {
    /// Warm once at startup, then stop.
    Startup,
    /// Re-warm at each local midnight — the boundary the home shelves rotate on.
    DailyLocalMidnight,
    /// Re-warm on a fixed interval.
    Every(Duration),
}

/// Default bound on waiting for a task's ready gate before warming anyway.
const DEFAULT_READY_WAIT: Duration = Duration::from_secs(10 * 60);
/// Poll interval while a ready gate is false.
const READY_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Cap on one sleep segment so system-clock adjustments (NTP, DST) correct
/// themselves within the hour instead of drifting until the next trigger.
const SLEEP_CHUNK: Duration = Duration::from_secs(3600);

/// One warmable data set: a name for logs, when it re-runs, the gate that
/// says its dependencies are available, and the warm pass itself.
#[derive(Clone)]
pub struct WarmTask {
    name: &'static str,
    schedule: Schedule,
    ready: Arc<dyn Fn() -> bool + Send + Sync>,
    warm: Arc<dyn Fn() -> BoxFuture<'static> + Send + Sync>,
    ready_wait: Duration,
}

impl WarmTask {
    pub fn new(
        name: &'static str,
        schedule: Schedule,
        ready: impl Fn() -> bool + Send + Sync + 'static,
        warm: impl Fn() -> BoxFuture<'static> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name,
            schedule,
            ready: Arc::new(ready),
            warm: Arc::new(warm),
            ready_wait: DEFAULT_READY_WAIT,
        }
    }

    /// Bound on waiting for the ready gate before warming anyway.
    pub fn ready_wait(mut self, d: Duration) -> Self {
        self.ready_wait = d;
        self
    }
}

/// The tasks [`spawn`] runs. Register before spawning; the runner snapshots
/// the set when it starts.
#[derive(Default)]
pub struct WarmRegistry {
    tasks: Mutex<Vec<WarmTask>>,
}

impl WarmRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&self, task: WarmTask) {
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(task);
    }

    /// Names of the registered tasks, in registration order.
    pub fn task_names(&self) -> Vec<&'static str> {
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|t| t.name)
            .collect()
    }
}

/// Spawn the runner: each registered task gets a subtask that warms at
/// startup (after its ready gate, bounded) and then follows its schedule.
pub fn spawn(registry: Arc<WarmRegistry>) -> tokio::task::JoinHandle<()> {
    let tasks: Vec<WarmTask> = registry
        .tasks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    tokio::spawn(async move {
        let mut running = Vec::with_capacity(tasks.len());
        for task in tasks {
            running.push(tokio::spawn(run_task(task)));
        }
        for handle in running {
            let _ = handle.await;
        }
    })
}

/// One task's lifecycle: startup pass, then its schedule loop.
async fn run_task(task: WarmTask) {
    wait_for_ready(&task).await;
    run_pass(&task).await;

    match task.schedule {
        Schedule::Startup => {}
        Schedule::DailyLocalMidnight => loop {
            sleep_until_next_midnight().await;
            wait_for_ready(&task).await;
            run_pass(&task).await;
        },
        Schedule::Every(d) => loop {
            tokio::time::sleep(d).await;
            wait_for_ready(&task).await;
            run_pass(&task).await;
        },
    }
}

async fn run_pass(task: &WarmTask) {
    let started = std::time::Instant::now();
    (task.warm)().await;
    tracing::debug!(
        task = task.name,
        elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "warm-up pass complete"
    );
}

/// Wait until the task's ready gate passes, at most `ready_wait`; warming
/// proceeds regardless once the bound elapses.
async fn wait_for_ready(task: &WarmTask) {
    let deadline = tokio::time::Instant::now() + task.ready_wait;
    while !(task.ready)() {
        if tokio::time::Instant::now() >= deadline {
            tracing::info!(
                task = task.name,
                "warm-up: dependencies not ready after waiting; warming anyway"
            );
            return;
        }
        tokio::time::sleep(READY_POLL_INTERVAL).await;
    }
}

/// Sleep until the next local midnight, recomputing in chunks so clock jumps
/// self-correct.
async fn sleep_until_next_midnight() {
    loop {
        let remaining = secs_until_next_local_midnight(Local::now());
        if remaining == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_secs(remaining.min(SLEEP_CHUNK.as_secs()))).await;
    }
}

/// Seconds from `now` until the next local midnight, resolved with
/// `.earliest()` so a DST-ambiguous or non-existent midnight still resolves.
pub fn secs_until_next_local_midnight(now: chrono::DateTime<Local>) -> u64 {
    let next = (now.date_naive() + chrono::Duration::days(1))
        .and_hms_opt(0, 0, 0)
        .and_then(|dt| dt.and_local_timezone(Local).earliest())
        .unwrap_or_else(|| now + chrono::Duration::days(1));
    (next - now).num_seconds().max(0) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A task whose warm pass increments `count`; gate always open.
    fn counting_task(name: &'static str, schedule: Schedule, count: &Arc<AtomicUsize>) -> WarmTask {
        let c = Arc::clone(count);
        WarmTask::new(
            name,
            schedule,
            || true,
            move || -> BoxFuture<'static> {
                let c = Arc::clone(&c);
                Box::pin(async move {
                    c.fetch_add(1, Ordering::SeqCst);
                })
            },
        )
    }

    /// Poll until `pred` holds or the budget expires.
    async fn wait_until(budget: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = tokio::time::Instant::now() + budget;
        while tokio::time::Instant::now() < deadline {
            if pred() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        pred()
    }

    #[tokio::test]
    async fn startup_warms_each_task_once() {
        let registry = Arc::new(WarmRegistry::new());
        let a = Arc::new(AtomicUsize::new(0));
        let b = Arc::new(AtomicUsize::new(0));
        registry.add(counting_task("a", Schedule::Startup, &a));
        registry.add(counting_task("b", Schedule::Startup, &b));
        assert_eq!(registry.task_names(), vec!["a", "b"]);

        let runner = spawn(Arc::clone(&registry));
        assert!(
            wait_until(Duration::from_secs(2), || a.load(Ordering::SeqCst) > 0
                && b.load(Ordering::SeqCst) > 0)
            .await,
            "startup warm did not run"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            a.load(Ordering::SeqCst),
            1,
            "Startup schedule must not re-warm"
        );
        assert_eq!(b.load(Ordering::SeqCst), 1);
        runner.abort();
    }

    #[tokio::test]
    async fn ready_gate_delays_the_warm_until_dependencies_are_ready() {
        let registry = Arc::new(WarmRegistry::new());
        let ready = Arc::new(AtomicBool::new(false));
        let count = Arc::new(AtomicUsize::new(0));
        let gate = {
            let r = Arc::clone(&ready);
            move || r.load(Ordering::SeqCst)
        };
        let warm = {
            let c = Arc::clone(&count);
            move || -> BoxFuture<'static> {
                let c = Arc::clone(&c);
                Box::pin(async move {
                    c.fetch_add(1, Ordering::SeqCst);
                })
            }
        };
        registry.add(
            WarmTask::new("gated", Schedule::Startup, gate, warm)
                .ready_wait(Duration::from_secs(30)),
        );

        let runner = spawn(Arc::clone(&registry));
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(
            count.load(Ordering::SeqCst),
            0,
            "a closed gate must hold the warm pass"
        );

        ready.store(true, Ordering::SeqCst);
        assert!(
            wait_until(Duration::from_secs(2), || count.load(Ordering::SeqCst) > 0).await,
            "opening the gate must release the warm pass"
        );
        runner.abort();
    }

    #[tokio::test]
    async fn expired_ready_wait_warms_anyway() {
        let registry = Arc::new(WarmRegistry::new());
        let count = Arc::new(AtomicUsize::new(0));
        registry.add(
            WarmTask::new("ungated", Schedule::Startup, || false, {
                let c = Arc::clone(&count);
                move || -> BoxFuture<'static> {
                    let c = Arc::clone(&c);
                    Box::pin(async move {
                        c.fetch_add(1, Ordering::SeqCst);
                    })
                }
            })
            .ready_wait(Duration::from_millis(40)),
        );

        let runner = spawn(Arc::clone(&registry));
        assert!(
            wait_until(Duration::from_secs(2), || count.load(Ordering::SeqCst) > 0).await,
            "an expired ready_wait must still run the pass"
        );
        runner.abort();
    }

    #[tokio::test]
    async fn every_interval_rewarms_on_schedule() {
        let registry = Arc::new(WarmRegistry::new());
        let count = Arc::new(AtomicUsize::new(0));
        registry.add(counting_task(
            "ticker",
            Schedule::Every(Duration::from_millis(25)),
            &count,
        ));

        let runner = spawn(Arc::clone(&registry));
        assert!(
            wait_until(Duration::from_secs(2), || count.load(Ordering::SeqCst) >= 3).await,
            "Every must re-warm on its interval"
        );
        runner.abort();
    }

    #[test]
    fn counts_down_to_the_next_midnight_within_a_day() {
        let at = |h: u32, m: u32, s: u32| {
            let naive = chrono::NaiveDate::from_ymd_opt(2026, 12, 15)
                .unwrap()
                .and_hms_opt(h, m, s)
                .unwrap();
            Local
                .from_local_datetime(&naive)
                .single()
                .expect("December dates are unambiguous")
        };
        assert_eq!(secs_until_next_local_midnight(at(20, 0, 0)), 4 * 3600);
        assert_eq!(secs_until_next_local_midnight(at(23, 59, 59)), 1);
        assert_eq!(secs_until_next_local_midnight(at(0, 0, 0)), 24 * 3600);
    }

    #[test]
    fn stays_in_range_for_every_hour_of_a_day() {
        for h in 0..24u32 {
            let naive = chrono::NaiveDate::from_ymd_opt(2026, 12, 15)
                .unwrap()
                .and_hms_opt(h, 30, 0)
                .unwrap();
            let now = Local.from_local_datetime(&naive).single().unwrap();
            let secs = secs_until_next_local_midnight(now);
            assert!(
                (1..=24 * 3600).contains(&secs),
                "hour {h}: out-of-range wait {secs}s"
            );
        }
    }
}
