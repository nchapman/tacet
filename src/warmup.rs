//! Small in-process scheduler. Each registered job has one owner, one pending
//! wake and a completion signal shared by any number of short-lived waiters.
//! The service, not the job record, decides if work is actually necessary.

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDate, Utc};
use futures_util::FutureExt;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use crate::cache::{Namespaced, Ttl};

pub type BoxFuture<'a, T = ()> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schedule {
    Startup,
    DailyLocalMidnight,
    Every(Duration),
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Published,
    Unchanged,
    NotReady,
    Failed,
    Cancelled,
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Run {
    last_attempt: Option<DateTime<Utc>>,
    last_success: Option<DateTime<Utc>>,
    outcome: Option<Outcome>,
    duration_ms: u64,
    failures: u32,
    retry_at: Option<DateTime<Utc>>,
    items: Option<usize>,
}

#[derive(Default, Serialize, Deserialize)]
struct Record {
    scope: String,
    run: Run,
}

pub struct WarmTask {
    name: &'static str,
    schedule: Schedule,
    /// None means wait for a dependency wake. A new scope clears old backoff.
    scope: Box<dyn Fn() -> Option<String> + Send + Sync>,
    work: Box<dyn Fn() -> BoxFuture<'static, (Outcome, usize)> + Send + Sync>,
    wake: Notify,
    done: watch::Sender<()>,
    superseded: watch::Sender<()>,
    blocked: std::sync::atomic::AtomicBool,
    record: Mutex<Record>,
    store: Option<Namespaced>,
    running: std::sync::atomic::AtomicBool,
}

impl WarmTask {
    pub fn new(
        name: &'static str,
        schedule: Schedule,
        scope: impl Fn() -> Option<String> + Send + Sync + 'static,
        work: impl Fn() -> BoxFuture<'static, (Outcome, usize)> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name,
            schedule,
            scope: Box::new(scope),
            work: Box::new(work),
            wake: Notify::new(),
            done: watch::Sender::new(()),
            superseded: watch::Sender::new(()),
            blocked: false.into(),
            record: Mutex::default(),
            store: None,
            running: false.into(),
        }
    }

    pub fn with_store(mut self, store: Option<Namespaced>) -> Self {
        if let Some(saved) = store
            .as_ref()
            .and_then(|kv| kv.get_json(self.name).ok().flatten())
        {
            self.record = Mutex::new(saved);
        }
        self.store = store;
        self
    }

    fn save(&self, record: &Record) {
        if let Some(store) = &self.store
            && let Err(err) = store.set_json(
                self.name,
                record,
                Ttl::After(Duration::from_secs(2 * 86400)),
            )
        {
            tracing::warn!(job = self.name, error = %err, "could not persist job state");
        }
    }
}

#[derive(Default)]
pub struct WarmRegistry {
    tasks: Mutex<Vec<Arc<WarmTask>>>,
}

impl WarmRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&self, task: WarmTask) {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            !tasks.iter().any(|t| t.name == task.name),
            "duplicate job {}",
            task.name
        );
        tasks.push(Arc::new(task));
    }

    fn tasks(&self) -> Vec<Arc<WarmTask>> {
        self.tasks.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn task_names(&self) -> Vec<&'static str> {
        self.tasks().iter().map(|t| t.name).collect()
    }

    pub fn wake_all(&self) {
        for task in self.tasks() {
            task.wake.notify_one();
        }
    }

    /// A dependency may change while work is still sampling it. Queue a
    /// coalesced follow-up for that case too, without retiring the current pass.
    pub(crate) fn wake_blocked(&self, name: &str) {
        use std::sync::atomic::Ordering::Acquire;
        if let Some(task) = self.tasks().into_iter().find(|t| t.name == name)
            && (task.running.load(Acquire) || task.blocked.load(Acquire))
        {
            task.wake.notify_one();
        }
    }

    /// Unlike a cache miss, an account or model change retires in-flight work.
    pub fn invalidate(&self) {
        for task in self.tasks() {
            task.superseded.send_replace(());
            task.wake.notify_one();
        }
    }

    /// Subscribe before signalling so a fast pass can't race the waiter.
    pub async fn request(&self, name: &str) {
        if let Some(task) = self.tasks().into_iter().find(|t| t.name == name) {
            let mut done = task.done.subscribe();
            task.wake.notify_one();
            let _ = tokio::time::timeout(Duration::from_millis(250), done.changed()).await;
        }
    }

    pub fn diagnostics(&self) -> serde_json::Value {
        let jobs: Vec<_> = self
            .tasks()
            .iter()
            .map(|task| {
                let record = task.record.lock().unwrap_or_else(|e| e.into_inner());
                let mut job = serde_json::json!(record.run);
                job["id"] = task.name.into();
                job["blocked"] = task
                    .blocked
                    .load(std::sync::atomic::Ordering::Acquire)
                    .into();
                job["running"] = task
                    .running
                    .load(std::sync::atomic::Ordering::Acquire)
                    .into();
                if task.schedule == Schedule::DailyLocalMidnight {
                    job["nextDue"] = next_midnight(Local::now()).to_rfc3339().into();
                }
                job
            })
            .collect();
        serde_json::json!({"jobs":jobs})
    }
}

/// Register the fixed set before spawning. Dropping the JoinSet aborts its children.
pub fn spawn(
    registry: Arc<WarmRegistry>,
    shutdown: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let tasks = registry.tasks();
    tokio::spawn(async move {
        let mut running = tokio::task::JoinSet::new();
        for task in tasks {
            running.spawn(run_task(task, shutdown.clone()));
        }
        while let Some(result) = running.join_next().await {
            if let Err(err) = result {
                tracing::error!(error = %err, "job runner stopped unexpectedly");
            }
        }
    })
}

async fn run_task(task: Arc<WarmTask>, shutdown: CancellationToken) {
    while !shutdown.is_cancelled() {
        let day = Local::now().date_naive();
        // Observe changes even while the gate is sampling its dependencies.
        let invalidation = task.superseded.subscribe();
        let scope = (task.scope)();
        let blocked = scope.is_none();
        task.blocked
            .store(blocked, std::sync::atomic::Ordering::Release);
        let retry = match scope {
            Some(scope) => run_pass(&task, &shutdown, scope, invalidation.clone()).await,
            None => None,
        };
        task.done.send_replace(());
        if !blocked
            && task.schedule == Schedule::Startup
            && retry.is_none()
            && !invalidation.has_changed().unwrap_or(false)
        {
            return;
        }
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = task.wake.notified() => {},
            _ = async { if let Some(delay) = retry { tokio::time::sleep(delay).await } }, if retry.is_some() => {},
            _ = scheduled_wake(task.schedule, day) => {},
        }
    }
}

async fn scheduled_wake(schedule: Schedule, day: NaiveDate) {
    match schedule {
        Schedule::Startup => std::future::pending().await,
        Schedule::Every(d) => tokio::time::sleep(d.max(Duration::from_millis(100))).await,
        Schedule::DailyLocalMidnight => {
            // Compare the actual date to the one we reconciled, not the
            // distance to a moving "next midnight" after each timer fires.
            loop {
                let now = Local::now();
                if now.date_naive() != day {
                    return;
                }
                let remaining = (next_midnight(now) - now)
                    .to_std()
                    .unwrap_or(Duration::from_secs(1));
                tokio::time::sleep(remaining.min(Duration::from_secs(60))).await;
            }
        }
    }
}

async fn run_pass(
    task: &WarmTask,
    shutdown: &CancellationToken,
    scope: String,
    mut invalidation: watch::Receiver<()>,
) -> Option<Duration> {
    let started = Utc::now();
    {
        let mut record = task.record.lock().unwrap_or_else(|e| e.into_inner());
        if record.scope != scope {
            *record = Record {
                scope,
                ..Default::default()
            };
        }
        if let Some(at) = record.run.retry_at
            && let Ok(delay) = (at - started).to_std()
            && !delay.is_zero()
            && delay <= Duration::from_secs(1800)
        {
            return Some(delay);
        }
    }
    task.running
        .store(true, std::sync::atomic::Ordering::Release);
    let timer = std::time::Instant::now();
    // Drop the actual future on timeout, not a JoinHandle that detaches it.
    let work = AssertUnwindSafe(async { (task.work)().await }).catch_unwind();
    let (outcome, items) = tokio::select! {
        biased;
        _ = shutdown.cancelled() => (Outcome::Cancelled, 0),
        _ = invalidation.changed() => (Outcome::Cancelled, 0),
        result = tokio::time::timeout(Duration::from_secs(60), work) => match result {
            Ok(Ok(r)) => r,
            _ => {
                tracing::warn!(job = task.name, "job timed out or panicked");
                (Outcome::Failed, 0)
            }
        }
    };
    let mut record = task.record.lock().unwrap_or_else(|e| e.into_inner());
    let run = &mut record.run;
    let now = Utc::now();
    run.last_attempt = Some(started);
    run.duration_ms = timer.elapsed().as_millis() as u64;
    run.outcome = Some(outcome);
    task.blocked.store(
        outcome == Outcome::NotReady,
        std::sync::atomic::Ordering::Release,
    );
    task.running
        .store(false, std::sync::atomic::Ordering::Release);
    let retry = if outcome == Outcome::Failed {
        let secs = (60u64 << run.failures.min(5)).min(1800);
        run.failures = run.failures.saturating_add(1);
        Some(Duration::from_secs(
            secs - rand::random_range(0..=secs / 10),
        ))
    } else {
        if matches!(outcome, Outcome::Published | Outcome::Unchanged) {
            run.last_success = Some(now);
            run.items = Some(items);
            run.failures = 0;
        }
        None
    };
    run.retry_at = retry.map(|d| now + d);
    task.save(&record);
    retry
}

/// First representable local time of the next date. Some timezones skip
/// midnight (or even a whole date); ambiguous midnight rotates only once.
pub fn next_midnight(now: DateTime<Local>) -> DateTime<Local> {
    let next = now
        .date_naive()
        .succ_opt()
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap();
    (0..=1440)
        .find_map(|m| {
            (next + chrono::Duration::minutes(m))
                .and_local_timezone(Local)
                .earliest()
        })
        .unwrap_or_else(|| now + chrono::Duration::days(1))
}

pub fn secs_until_next_local_midnight(now: DateTime<Local>) -> u64 {
    (next_midnight(now) - now).num_seconds().max(1) as u64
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
            || Some(String::new()),
            move || {
                let c = Arc::clone(&c);
                Box::pin(async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    (Outcome::Published, 1)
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
    async fn invalidation_during_scope_capture_skips_superseded_work() {
        let registry = Arc::new(WarmRegistry::new());
        let weak = Arc::downgrade(&registry);
        let count = Arc::new(AtomicUsize::new(0));
        let mut task = counting_task("switch", Schedule::Startup, &count);
        let first = AtomicBool::new(true);
        task.scope = Box::new(move || {
            if first.swap(false, Ordering::SeqCst) {
                weak.upgrade().unwrap().invalidate();
                Some("old".into())
            } else {
                Some("new".into())
            }
        });
        registry.add(task);
        let runner = spawn(registry.clone(), CancellationToken::new());
        tokio::time::timeout(Duration::from_secs(2), runner)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(registry.tasks()[0].record.lock().unwrap().scope, "new");
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn startup_warms_each_task_once() {
        let registry = Arc::new(WarmRegistry::new());
        let a = Arc::new(AtomicUsize::new(0));
        let b = Arc::new(AtomicUsize::new(0));
        registry.add(counting_task("a", Schedule::Startup, &a));
        registry.add(counting_task("b", Schedule::Startup, &b));
        assert_eq!(registry.task_names(), vec!["a", "b"]);

        let shutdown = CancellationToken::new();
        let runner = spawn(Arc::clone(&registry), shutdown.clone());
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

    #[tokio::test(start_paused = true)]
    async fn dependency_wakes_coalesce_during_work_and_skip_published_jobs() {
        let registry = Arc::new(WarmRegistry::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let weak = Arc::downgrade(&registry);
        registry.add(WarmTask::new(
            "profile",
            Schedule::DailyLocalMidnight,
            || Some(String::new()),
            move || {
                let outcome = if count.fetch_add(1, Ordering::SeqCst) == 0 {
                    // Profile changed after the first check but before NotReady was recorded.
                    let jobs = weak.upgrade().unwrap();
                    jobs.wake_blocked("profile");
                    jobs.wake_blocked("profile");
                    Outcome::NotReady
                } else {
                    Outcome::Published
                };
                Box::pin(async move { (outcome, 0) })
            },
        ));
        let shutdown = CancellationToken::new();
        let runner = spawn(registry.clone(), shutdown.clone());
        assert!(wait_until(Duration::from_secs(1), || calls.load(Ordering::SeqCst) == 2).await);
        registry.wake_blocked("profile");
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        shutdown.cancel();
        runner.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn closed_gate_waits_for_a_wake_even_after_ten_minutes() {
        let registry = Arc::new(WarmRegistry::new());
        let ready = Arc::new(AtomicBool::new(false));
        let count = Arc::new(AtomicUsize::new(0));
        let mut task = counting_task("gated", Schedule::DailyLocalMidnight, &count);
        let gate = ready.clone();
        task.scope = Box::new(move || gate.load(Ordering::SeqCst).then(String::new));
        registry.add(task);
        let shutdown = CancellationToken::new();
        let runner = spawn(registry.clone(), shutdown.clone());
        registry.request("gated").await;
        tokio::time::advance(Duration::from_secs(601)).await;
        assert_eq!(count.load(Ordering::SeqCst), 0);
        ready.store(true, Ordering::SeqCst);
        registry.request("gated").await;
        assert_eq!(count.load(Ordering::SeqCst), 1);
        shutdown.cancel();
        runner.await.unwrap();
    }

    #[tokio::test]
    async fn missed_midnight_wakes_immediately_instead_of_waiting_another_day() {
        let yesterday = Local::now().date_naive().pred_opt().unwrap();
        tokio::time::timeout(
            Duration::from_millis(100),
            scheduled_wake(Schedule::DailyLocalMidnight, yesterday),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_restart_and_repeated_misses_honor_backoff_but_not_across_scopes() {
        let store = crate::cache::Cache::open("", Default::default())
            .unwrap()
            .namespace("jobs");
        let shutdown = CancellationToken::new();
        let failed = WarmTask::new(
            "job",
            Schedule::DailyLocalMidnight,
            || Some(String::new()),
            || Box::pin(async { (Outcome::Failed, 0) }),
        )
        .with_store(Some(store.clone()));
        assert!(
            run_pass(
                &failed,
                &shutdown,
                "first".into(),
                failed.superseded.subscribe()
            )
            .await
            .is_some()
        );
        let count = Arc::new(AtomicUsize::new(0));
        let restored =
            counting_task("job", Schedule::DailyLocalMidnight, &count).with_store(Some(store));
        assert!(
            run_pass(
                &restored,
                &shutdown,
                "first".into(),
                restored.superseded.subscribe()
            )
            .await
            .is_some()
        );
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(
            run_pass(
                &restored,
                &shutdown,
                "second".into(),
                restored.superseded.subscribe()
            )
            .await
            .is_none()
        );
        assert_eq!(count.load(Ordering::SeqCst), 1);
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

        let shutdown = CancellationToken::new();
        let runner = spawn(Arc::clone(&registry), shutdown.clone());
        assert!(
            wait_until(Duration::from_secs(2), || count.load(Ordering::SeqCst) >= 3).await,
            "Every must re-warm on its interval"
        );
        runner.abort();
    }

    #[tokio::test]
    async fn a_panicking_pass_does_not_kill_the_schedule() {
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        let task = WarmTask::new(
            "flaky",
            Schedule::DailyLocalMidnight,
            || Some(String::new()),
            move || {
                let c = c.clone();
                Box::pin(async move {
                    if c.fetch_add(1, Ordering::SeqCst) == 0 {
                        panic!("boom");
                    }
                    (Outcome::Published, 1)
                })
            },
        );
        let shutdown = CancellationToken::new();
        assert!(
            run_pass(&task, &shutdown, "day1".into(), task.superseded.subscribe())
                .await
                .is_some()
        );
        assert!(
            run_pass(&task, &shutdown, "day2".into(), task.superseded.subscribe())
                .await
                .is_none()
        );
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_zero_interval_does_not_busy_loop() {
        let registry = Arc::new(WarmRegistry::new());
        let count = Arc::new(AtomicUsize::new(0));
        registry.add(counting_task(
            "zero",
            Schedule::Every(Duration::ZERO),
            &count,
        ));

        let shutdown = CancellationToken::new();
        let runner = spawn(Arc::clone(&registry), shutdown.clone());
        tokio::time::sleep(Duration::from_millis(300)).await;
        let passes = count.load(Ordering::SeqCst);
        runner.abort();
        assert!(
            passes <= 6,
            "Every(ZERO) must be clamped to a sane interval, got {passes} passes in 300ms"
        );
    }

    #[tokio::test]
    async fn shutdown_stops_the_midnight_loop() {
        let registry = Arc::new(WarmRegistry::new());
        let count = Arc::new(AtomicUsize::new(0));
        registry.add(counting_task(
            "nightly",
            Schedule::DailyLocalMidnight,
            &count,
        ));

        let shutdown = CancellationToken::new();
        let runner = spawn(Arc::clone(&registry), shutdown.clone());
        assert!(
            wait_until(Duration::from_secs(2), || count.load(Ordering::SeqCst) >= 1).await,
            "the startup warm must run"
        );
        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(2), runner)
            .await
            .expect("the runner must stop when shutdown fires")
            .expect("the runner must not panic");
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
    fn a_fractional_second_before_midnight_is_not_a_rotation() {
        let midnight = Local.with_ymd_and_hms(2026, 12, 15, 0, 0, 0).unwrap();
        let before = midnight - chrono::Duration::milliseconds(25);
        assert_eq!(secs_until_next_local_midnight(before), 1);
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
