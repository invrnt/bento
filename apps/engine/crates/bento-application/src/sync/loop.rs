//! Worker sync loop: flush → pull → snapshot check → wait for activity, with backoff and status reporting.
//!
//! The stop signal is a [`CancellationToken`]; the cycle watchdog is `tokio::time::timeout`.
//! A cycle fails with a [`SyncFailure`] (a `DomainError` from a port,
//! or the cycle watchdog's timeout).

use std::sync::Arc;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use bento_domain::errors::{
    DomainError, STORAGE_UNAVAILABLE, TELEGRAM_FLOOD_WAIT, TELEGRAM_LOGIN_EXPIRED, TELEGRAM_NETWORK,
    TELEGRAM_NOT_AUTHORIZED, TELEGRAM_SESSION_TOO_NEW, VAULT_LOCKED, VAULT_NOT_FOUND,
};
use bento_domain::sync::SyncState;
use bento_domain::sync_state::{LOOP, SYNC_REQUESTED_AT};
use bento_domain::vault::VaultState;
use bento_ports::repositories::ClockPort;
use bento_ports::sync::SyncStateRepositoryPort;
use bento_ports::telegram::VaultTransportPort;
use bento_ports::vault::{VaultContext, VaultSessionPort};

use crate::sync::engine::{PullResult, SyncEngine};
use crate::sync::ports::SyncStateStorePort;
use crate::sync::shared::{SPACE_KEYS_MISSING_CODE, SPACE_KEYS_UNREADABLE};
use crate::sync::state::{SyncStateValues, format_timestamp};
use crate::work_budget::seconds_to_duration;

const PAUSED_ACCOUNT_CODES: &[&str] = &[
    TELEGRAM_NOT_AUTHORIZED,
    TELEGRAM_LOGIN_EXPIRED,
    TELEGRAM_SESSION_TOO_NEW,
];

/// A shared space that waits for a key: only a repair or personal sync brings it, so it is polled at a steady pace.
const WAITING_FOR_KEYS_CODES: &[&str] = &[SPACE_KEYS_MISSING_CODE, SPACE_KEYS_UNREADABLE];

/// Default jitter: `random.random`.
pub type JitterFn = Arc<dyn Fn() -> f64 + Send + Sync>;

pub fn default_jitter() -> JitterFn {
    Arc::new(rand::random::<f64>)
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyncLoopPolicy {
    pub activity_timeout_seconds: f64,
    /// How often the loop checks the cross-process "sync now" marker and the outbox thresholds.
    pub tick_seconds: f64,
    pub not_ready_poll_seconds: f64,
    pub backoff_initial_seconds: f64,
    pub backoff_max_seconds: f64,
    pub flood_wait_jitter_seconds: f64,
    pub heartbeat_seconds: f64,
    /// Publishing stops after this long per cycle so the pull that follows runs (remaining ops publish next cycle).
    pub flush_budget_seconds: f64,
    /// Watchdog for one cycle (vault check + flush + pull + snapshot). A Telegram answer that never arrives must not
    /// freeze sync for good: the cycle is cancelled, reported as offline and retried with backoff.
    pub cycle_timeout_seconds: f64,
}

impl Default for SyncLoopPolicy {
    fn default() -> Self {
        Self {
            activity_timeout_seconds: 30.0,
            tick_seconds: 1.0,
            not_ready_poll_seconds: 5.0,
            backoff_initial_seconds: 2.0,
            backoff_max_seconds: 120.0,
            flood_wait_jitter_seconds: 1.0,
            heartbeat_seconds: 60.0,
            flush_budget_seconds: 20.0,
            cycle_timeout_seconds: 900.0,
        }
    }
}

/// What a failed cycle raised.
#[derive(Debug, Clone)]
pub enum SyncFailure {
    Domain(DomainError),
    /// The cycle watchdog fired.
    Timeout,
    /// A connection error (named by its message).
    Connection(String),
    /// Any other failure, named by its error class.
    Other(String),
}

impl From<DomainError> for SyncFailure {
    fn from(error: DomainError) -> Self {
        SyncFailure::Domain(error)
    }
}

impl std::fmt::Display for SyncFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&safe(self))
    }
}

/// The engine operations the loop drives; fakeable in tests.
#[async_trait]
pub trait SyncCyclePort: Send + Sync {
    async fn prepare(&self, context: VaultContext) -> Result<VaultContext, DomainError>;
    async fn flush(&self, context: &VaultContext, force: bool, budget_seconds: Option<f64>)
    -> Result<i64, DomainError>;
    async fn pull(&self, context: VaultContext) -> Result<(VaultContext, PullResult), DomainError>;
    async fn maybe_snapshot(&self, context: &VaultContext, force: bool) -> Result<bool, DomainError>;
    async fn flush_due(&self) -> Result<bool, DomainError>;
    async fn snapshot_due(&self) -> Result<bool, DomainError>;
}

#[async_trait]
impl SyncCyclePort for SyncEngine {
    async fn prepare(&self, context: VaultContext) -> Result<VaultContext, DomainError> {
        SyncEngine::prepare(self, context).await
    }

    async fn flush(
        &self,
        context: &VaultContext,
        force: bool,
        budget_seconds: Option<f64>,
    ) -> Result<i64, DomainError> {
        SyncEngine::flush(self, context, force, budget_seconds).await
    }

    async fn pull(&self, context: VaultContext) -> Result<(VaultContext, PullResult), DomainError> {
        SyncEngine::pull(self, context).await
    }

    async fn maybe_snapshot(&self, context: &VaultContext, force: bool) -> Result<bool, DomainError> {
        SyncEngine::maybe_snapshot(self, context, force).await
    }

    async fn flush_due(&self) -> Result<bool, DomainError> {
        SyncEngine::flush_due(self).await
    }

    async fn snapshot_due(&self) -> Result<bool, DomainError> {
        SyncEngine::snapshot_due(self).await
    }
}

type Signature = (String, Option<String>, Option<String>);

#[derive(Default)]
struct Reported {
    signature: Option<Signature>,
    at: Option<DateTime<Utc>>,
}

pub struct SyncLoop {
    engine: Arc<dyn SyncCyclePort>,
    vault: Arc<dyn VaultSessionPort>,
    transport: Arc<dyn VaultTransportPort>,
    state: Arc<dyn SyncStateStorePort>,
    values: SyncStateValues,
    clock: Arc<dyn ClockPort>,
    policy: SyncLoopPolicy,
    jitter: JitterFn,
    request_key: &'static str,
    reported: Mutex<Reported>,
}

impl SyncLoop {
    /// The loop needs no sleep function: it waits on the stop event.
    pub fn new(
        engine: Arc<dyn SyncCyclePort>,
        vault: Arc<dyn VaultSessionPort>,
        transport: Arc<dyn VaultTransportPort>,
        state: Arc<dyn SyncStateStorePort>,
        clock: Arc<dyn ClockPort>,
        policy: Option<SyncLoopPolicy>,
        jitter: Option<JitterFn>,
    ) -> Self {
        Self {
            engine,
            vault,
            transport,
            values: SyncStateValues::new(state.clone()),
            state,
            clock,
            policy: policy.unwrap_or_default(),
            jitter: jitter.unwrap_or_else(default_jitter),
            request_key: SYNC_REQUESTED_AT,
            reported: Mutex::new(Reported::default()),
        }
    }

    /// The "sync now" marker this loop watches and consumes. A shared-space loop uses `SPACE_SYNC_REQUESTED_AT` of
    /// its own space: the default marker is device-wide and belongs to the personal loop.
    pub fn with_request_key(mut self, key: &'static str) -> Self {
        self.request_key = key;
        self
    }

    pub fn policy(&self) -> &SyncLoopPolicy {
        &self.policy
    }

    /// Run until `stop` is cancelled. Failures of a cycle are reported and retried; only a failure while reporting
    /// one (the sync state store itself failing) ends the loop with an error.
    pub async fn run(&self, stop: CancellationToken) -> Result<(), DomainError> {
        let mut backoff = self.policy.backoff_initial_seconds;
        while !stop.is_cancelled() {
            match self.attempt(&stop, &mut backoff).await {
                Ok(()) => {}
                Err(SyncFailure::Domain(error)) if error.code == TELEGRAM_FLOOD_WAIT => {
                    let seconds = error.retry_after_seconds().unwrap_or(0).max(0);
                    let until = self.clock.now() + Duration::seconds(seconds);
                    tracing::info!("Telegram asked the sync loop to wait {} s", seconds);
                    let failure = SyncFailure::Domain(error);
                    self.report(SyncState::Waiting, Some(until), Some(&failure)).await?;
                    let wait = seconds as f64 + (self.jitter)() * self.policy.flood_wait_jitter_seconds;
                    self.idle(&stop, wait, false).await?;
                }
                Err(failure) => {
                    if matches!(failure, SyncFailure::Timeout) {
                        tracing::warn!("Sync cycle timed out; retrying");
                    }
                    let state = classify_failure(&failure);
                    if state == SyncState::Error {
                        tracing::warn!("Sync cycle failed: {}", safe(&failure));
                    }
                    self.report(state, None, Some(&failure)).await?;
                    let wait = if state != SyncState::Paused {
                        backoff
                    } else {
                        self.policy.not_ready_poll_seconds
                    };
                    self.idle(&stop, wait, true).await?;
                    backoff = next_backoff(backoff, self.policy.backoff_max_seconds, &failure);
                }
            }
        }
        Ok(())
    }

    /// One fallible pass: a completed cycle resets the backoff before waiting for work.
    async fn attempt(&self, stop: &CancellationToken, backoff: &mut f64) -> Result<(), SyncFailure> {
        let timeout = seconds_to_duration(self.policy.cycle_timeout_seconds);
        let context = tokio::time::timeout(timeout, self.vault.current())
            .await
            .map_err(|_| SyncFailure::Timeout)??;
        let Some(context) = context else {
            let state = self.not_ready_state().await;
            self.report(state, None, None).await?;
            self.idle(stop, self.policy.not_ready_poll_seconds, true).await?;
            return Ok(());
        };
        let context = tokio::time::timeout(timeout, self.run_cycle(context))
            .await
            .map_err(|_| SyncFailure::Timeout)??;
        *backoff = self.policy.backoff_initial_seconds;
        self.wait_for_work(stop, &context).await?;
        Ok(())
    }

    pub async fn run_cycle(&self, context: VaultContext) -> Result<VaultContext, DomainError> {
        self.report(SyncState::Syncing, None, None).await?;
        let requested = self.take_request().await?;
        let context = self.engine.prepare(context).await?;
        self.engine
            .flush(&context, requested, Some(self.policy.flush_budget_seconds))
            .await?;
        let (context, _) = self.engine.pull(context).await?;
        self.engine.maybe_snapshot(&context, false).await?;
        self.report(SyncState::Idle, None, None).await?;
        Ok(context)
    }

    async fn wait_for_work(&self, stop: &CancellationToken, context: &VaultContext) -> Result<(), DomainError> {
        // Dropping the future cancels the wait.
        let activity = self
            .transport
            .wait_for_activity(&context.layout, self.policy.activity_timeout_seconds);
        tokio::pin!(activity);
        let tick = seconds_to_duration(self.policy.tick_seconds);
        loop {
            tokio::select! {
                result = &mut activity => {
                    result?;
                    return Ok(());
                }
                () = tokio::time::sleep(tick) => {}
            }
            if stop.is_cancelled() || self.requested().await? || self.engine.flush_due().await? {
                return Ok(());
            }
            if self.engine.snapshot_due().await? {
                return Ok(());
            }
            self.heartbeat().await?;
        }
    }

    async fn idle(&self, stop: &CancellationToken, seconds: f64, wake_on_request: bool) -> Result<(), DomainError> {
        let deadline = Instant::now() + seconds_to_duration(seconds.max(0.0));
        while !stop.is_cancelled() {
            let now = Instant::now();
            if now >= deadline {
                return Ok(());
            }
            let remaining = deadline - now;
            let wait = remaining.min(seconds_to_duration(self.policy.tick_seconds).max(StdDuration::from_millis(1)));
            tokio::select! {
                () = stop.cancelled() => {}
                () = tokio::time::sleep(wait) => {}
            }
            if wake_on_request && self.requested().await? {
                return Ok(());
            }
        }
        Ok(())
    }

    async fn requested(&self) -> Result<bool, DomainError> {
        Ok(self.state.get_value(self.request_key).await?.is_some())
    }

    async fn take_request(&self) -> Result<bool, DomainError> {
        if !self.requested().await? {
            return Ok(false);
        }
        self.values.delete(self.request_key).await?;
        Ok(true)
    }

    async fn not_ready_state(&self) -> SyncState {
        match self.vault.status().await {
            // Status is best effort while the vault is unavailable.
            Err(_) => SyncState::Paused,
            Ok(status) if matches!(status.state, VaultState::LocalOnly | VaultState::NoVault) => SyncState::Disabled,
            Ok(_) => SyncState::Paused,
        }
    }

    async fn report(
        &self,
        state: SyncState,
        waiting_until: Option<DateTime<Utc>>,
        error: Option<&SyncFailure>,
    ) -> Result<(), DomainError> {
        let code = error.map(error_code);
        let until = waiting_until.map(format_timestamp);
        let signature: Signature = (state.as_str().to_string(), until.clone(), code.clone());
        if self.reported.lock().signature.as_ref() == Some(&signature) {
            return Ok(());
        }
        self.write(state, until, code, error.map(safe)).await?;
        self.reported.lock().signature = Some(signature);
        Ok(())
    }

    async fn heartbeat(&self) -> Result<(), DomainError> {
        let (signature, at) = {
            let reported = self.reported.lock();
            (reported.signature.clone(), reported.at)
        };
        let (Some((state, until, code)), Some(at)) = (signature, at) else {
            return Ok(());
        };
        let interval = Duration::milliseconds((self.policy.heartbeat_seconds * 1000.0) as i64);
        if self.clock.now() - at < interval {
            return Ok(());
        }
        let state: SyncState = state.parse().map_err(|_| DomainError::invalid("sync state"))?;
        self.write(state, until, code, None).await
    }

    async fn write(
        &self,
        state: SyncState,
        until: Option<String>,
        code: Option<String>,
        message: Option<String>,
    ) -> Result<(), DomainError> {
        let now = self.clock.now();
        let error = match code {
            None => Value::Null,
            Some(code) => {
                let message = message
                    .filter(|message| !message.is_empty())
                    .unwrap_or_else(|| code.clone());
                json!({"code": code, "message": message})
            }
        };
        self.values
            .set_json(
                LOOP,
                &json!({
                    "state": state.as_str(),
                    "waiting_until": until,
                    "error": error,
                    "updated_at": format_timestamp(now),
                }),
            )
            .await?;
        self.reported.lock().at = Some(now);
        Ok(())
    }
}

pub fn classify_failure(failure: &SyncFailure) -> SyncState {
    match failure {
        SyncFailure::Domain(error) => {
            if error.code == TELEGRAM_FLOOD_WAIT {
                SyncState::Waiting
            } else if error.is_telegram_account() {
                if error.code == TELEGRAM_NETWORK {
                    SyncState::Offline
                } else if PAUSED_ACCOUNT_CODES.contains(&error.code.as_str()) {
                    SyncState::Paused
                } else {
                    SyncState::Error
                }
            } else if error.code == VAULT_LOCKED || error.code == VAULT_NOT_FOUND || waits_for_keys(failure) {
                SyncState::Paused
            } else if error.code == STORAGE_UNAVAILABLE {
                SyncState::Offline
            } else {
                SyncState::Error
            }
        }
        SyncFailure::Timeout | SyncFailure::Connection(_) => SyncState::Offline,
        SyncFailure::Other(_) => SyncState::Error,
    }
}

fn waits_for_keys(failure: &SyncFailure) -> bool {
    matches!(failure, SyncFailure::Domain(error) if WAITING_FOR_KEYS_CODES.contains(&error.code.as_str()))
}

/// Waiting for a key is no failure to back off from: once a repair arrives, the next real failure starts small.
fn next_backoff(backoff: f64, max: f64, failure: &SyncFailure) -> f64 {
    if waits_for_keys(failure) {
        backoff
    } else {
        (backoff * 2.0).min(max)
    }
}

fn error_code(failure: &SyncFailure) -> String {
    match failure {
        SyncFailure::Domain(error) => error.code.clone(),
        SyncFailure::Timeout | SyncFailure::Connection(_) => TELEGRAM_NETWORK.to_string(),
        SyncFailure::Other(_) => "sync_failed".to_string(),
    }
}

fn safe(failure: &SyncFailure) -> String {
    match failure {
        SyncFailure::Domain(error) => error.message.clone(),
        SyncFailure::Timeout => "TimeoutError".to_string(),
        SyncFailure::Connection(_) => "ConnectionError".to_string(),
        SyncFailure::Other(name) if !name.is_empty() => name.clone(),
        SyncFailure::Other(_) => "Exception".to_string(),
    }
}

#[cfg(test)]
#[path = "loop_tests.rs"]
mod tests;
