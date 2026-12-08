//! Port of `bento/application/work_budget.py`.
//!
//! Cooperative deadlines for bounded worker runs (Android background work, `engine.run_worker_until`).
//!
//! The worker sets a deadline around each job; long-running handlers call [`check_safe_boundary`] at points where
//! stopping loses no durable progress (between upload parts, between backup files). Past the deadline it fails with
//! [`WorkBudgetExceeded`], and the worker returns the job to the queue without consuming an attempt. The deadline is
//! a tokio task-local (Python: a context variable): it follows the job's future, and [`spawn_blocking_with_deadline`]
//! carries it into blocking threads (Python: `asyncio.to_thread` copies the context).
//!
//! This module also owns the injectable time sources ([`MonotonicFn`], [`SleepFn`]) the application services use
//! where Python injected `time.monotonic` and `asyncio.sleep`.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use once_cell::sync::Lazy;
use serde_json::Map;

use bento_domain::errors::DomainError;

/// Seconds on a monotonic clock (Python `time.monotonic`).
pub type MonotonicFn = Arc<dyn Fn() -> f64 + Send + Sync>;

/// Asynchronous sleep for a number of seconds (Python `asyncio.sleep`).
pub type SleepFn = Arc<dyn Fn(f64) -> BoxFuture<'static, ()> + Send + Sync>;

static PROCESS_START: Lazy<Instant> = Lazy::new(Instant::now);

/// Process-wide monotonic seconds (only differences are meaningful, like `time.monotonic`).
pub fn monotonic() -> f64 {
    PROCESS_START.elapsed().as_secs_f64()
}

/// [`monotonic`] as an injectable clock.
pub fn default_monotonic() -> MonotonicFn {
    Arc::new(monotonic)
}

/// `tokio::time::sleep` as an injectable sleep; negative or NaN durations do not wait.
pub fn default_sleep() -> SleepFn {
    Arc::new(|seconds: f64| -> BoxFuture<'static, ()> {
        Box::pin(async move {
            tokio::time::sleep(seconds_to_duration(seconds)).await;
        })
    })
}

/// A non-negative `Duration` from float seconds (NaN and negatives are zero, huge values saturate).
pub fn seconds_to_duration(seconds: f64) -> Duration {
    if seconds.is_nan() || seconds <= 0.0 {
        return Duration::ZERO;
    }
    Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX)
}

/// `DomainError.code` that [`WorkBudgetExceeded`] becomes when it has to travel as a `DomainError`.
pub const WORK_BUDGET_EXCEEDED: &str = "work_budget_exceeded";

/// The run's deadline passed at a safe boundary; the current job must be requeued, not failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, thiserror::Error)]
#[error("The work budget of this run is exhausted")]
pub struct WorkBudgetExceeded;

impl From<WorkBudgetExceeded> for DomainError {
    fn from(_: WorkBudgetExceeded) -> Self {
        DomainError {
            code: WORK_BUDGET_EXCEEDED.to_string(),
            message: "The work budget of this run is exhausted".to_string(),
            details: Map::new(),
        }
    }
}

/// Whether a `DomainError` is the signal [`WorkBudgetExceeded`] (requeue the job without spending an attempt).
pub fn is_work_budget_exceeded(error: &DomainError) -> bool {
    error.code == WORK_BUDGET_EXCEEDED
}

/// A deadline as a value of its clock.
#[derive(Clone)]
pub struct Deadline {
    pub at: f64,
    pub clock: MonotonicFn,
}

impl Deadline {
    pub fn passed(&self) -> bool {
        (self.clock)() >= self.at
    }
}

impl std::fmt::Debug for Deadline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Deadline").field("at", &self.at).finish_non_exhaustive()
    }
}

tokio::task_local! {
    static DEADLINE: Option<Deadline>;
}

fn make_deadline(deadline: Option<f64>, clock: Option<MonotonicFn>) -> Option<Deadline> {
    deadline.map(|at| Deadline {
        at,
        clock: clock.unwrap_or_else(default_monotonic),
    })
}

/// Run `future` under `deadline` (a `clock()` value, default clock [`monotonic`]); `None` means unbounded.
/// The previous deadline applies again once the future completes.
pub async fn work_deadline<F: Future>(deadline: Option<f64>, clock: Option<MonotonicFn>, future: F) -> F::Output {
    DEADLINE.scope(make_deadline(deadline, clock), future).await
}

/// Synchronous form of [`work_deadline`] for blocking code.
pub fn work_deadline_sync<R>(deadline: Option<f64>, clock: Option<MonotonicFn>, body: impl FnOnce() -> R) -> R {
    DEADLINE.sync_scope(make_deadline(deadline, clock), body)
}

/// The deadline of the current task (or blocking scope), if any.
pub fn current_deadline() -> Option<Deadline> {
    DEADLINE.try_with(Clone::clone).ok().flatten()
}

pub fn deadline_passed() -> bool {
    current_deadline().is_some_and(|deadline| deadline.passed())
}

pub fn check_safe_boundary() -> Result<(), WorkBudgetExceeded> {
    if deadline_passed() {
        return Err(WorkBudgetExceeded);
    }
    Ok(())
}

/// `tokio::task::spawn_blocking` that carries the current deadline into the blocking thread
/// (Python `asyncio.to_thread` copies the context variable).
pub async fn spawn_blocking_with_deadline<F, R>(body: F) -> Result<R, tokio::task::JoinError>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    let deadline = current_deadline();
    tokio::task::spawn_blocking(move || DEADLINE.sync_scope(deadline, body)).await
}

/// `tokio::spawn` that carries the current deadline into the new task.
pub fn spawn_with_deadline<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let deadline = current_deadline();
    tokio::spawn(DEADLINE.scope(deadline, future))
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;

    #[tokio::test]
    async fn boundaries_raise_only_past_the_deadline_and_follow_threads() {
        let now = Arc::new(Mutex::new(100.0_f64));
        let clock: MonotonicFn = {
            let now = now.clone();
            Arc::new(move || *now.lock())
        };
        assert!(check_safe_boundary().is_ok(), "unbounded outside a run");
        let inner_now = now.clone();
        work_deadline(Some(105.0), Some(clock), async move {
            assert!(check_safe_boundary().is_ok());
            *inner_now.lock() = 105.0;
            assert!(deadline_passed());
            assert_eq!(check_safe_boundary(), Err(WorkBudgetExceeded));
            let in_thread = spawn_blocking_with_deadline(deadline_passed).await.unwrap();
            assert!(in_thread);
            let in_task = spawn_with_deadline(async { deadline_passed() }).await.unwrap();
            assert!(in_task);
            work_deadline(None, None, async {
                assert!(check_safe_boundary().is_ok());
            })
            .await;
            assert!(deadline_passed(), "the outer deadline applies again");
        })
        .await;
        assert!(!deadline_passed());
        work_deadline_sync(None, None, || assert!(check_safe_boundary().is_ok()));
    }

    #[test]
    fn the_signal_travels_as_a_domain_error() {
        let error: DomainError = WorkBudgetExceeded.into();
        assert!(is_work_budget_exceeded(&error));
        assert_eq!(seconds_to_duration(-1.0), Duration::ZERO);
        assert_eq!(seconds_to_duration(f64::NAN), Duration::ZERO);
        assert_eq!(seconds_to_duration(1.5), Duration::from_millis(1500));
    }
}
