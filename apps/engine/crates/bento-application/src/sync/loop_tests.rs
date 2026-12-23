//! The sync loop (the status half lives in `status.rs`). The
//! loop runs on real tokio time with millisecond policies.

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration as StdDuration;

use bento_domain::security::DeviceIdentity;
use bento_domain::vault::{VaultHeader, VaultLayout, VaultStatus};
use bento_ports::security::VaultCryptoPort;
use bento_ports::vault::HeaderMutation;

use super::*;
use crate::sync::test_support::{
    FakeCrypto, FixedClock, MemorySyncState, MemorySyncTransport, MutableClock, account, at, layout, test_keyring,
};

fn now() -> DateTime<Utc> {
    at(2026, 5, 1, 9, 0, 0)
}

fn context() -> VaultContext {
    let identity = FakeCrypto::new().generate_device_identity();
    VaultContext::personal(
        layout("vlt_1"),
        test_keyring("vlt_1", &[(1, 1)], 1),
        identity,
        account(),
    )
}

#[test]
fn failures_map_to_status_states() {
    let classify = |error: DomainError| classify_failure(&SyncFailure::Domain(error));
    assert_eq!(classify(DomainError::telegram_flood_wait(30)), SyncState::Waiting);
    assert_eq!(
        classify(DomainError::telegram_account(TELEGRAM_NETWORK, "x", None)),
        SyncState::Offline
    );
    assert_eq!(
        classify(DomainError::storage_unavailable("telegram")),
        SyncState::Offline
    );
    assert_eq!(
        classify_failure(&SyncFailure::Connection("reset".into())),
        SyncState::Offline
    );
    assert_eq!(classify_failure(&SyncFailure::Timeout), SyncState::Offline);
    assert_eq!(
        classify(DomainError::telegram_account(TELEGRAM_NOT_AUTHORIZED, "x", None)),
        SyncState::Paused
    );
    assert_eq!(classify(DomainError::vault_locked()), SyncState::Paused);
    assert_eq!(classify(DomainError::validation_failed("boom", None)), SyncState::Error);
    assert_eq!(
        classify_failure(&SyncFailure::Other("RuntimeError".into())),
        SyncState::Error
    );
}

#[test]
fn failures_report_a_code_and_a_safe_message() {
    let network = SyncFailure::Domain(DomainError::telegram_account(TELEGRAM_NETWORK, "down", None));
    assert_eq!(
        (error_code(&network), safe(&network)),
        ("telegram_network".to_string(), "down".to_string())
    );
    assert_eq!(
        (error_code(&SyncFailure::Timeout), safe(&SyncFailure::Timeout)),
        ("telegram_network".into(), "TimeoutError".into())
    );
    let other = SyncFailure::Other("RuntimeError".into());
    assert_eq!(
        (error_code(&other), safe(&other)),
        ("sync_failed".into(), "RuntimeError".into())
    );
}

#[derive(Default)]
struct FakeEngine {
    failures: Mutex<Vec<DomainError>>,
    cycles: AtomicI64,
    forced: Mutex<Vec<bool>>,
}

impl FakeEngine {
    fn failing(failures: Vec<DomainError>) -> Arc<Self> {
        Arc::new(Self {
            failures: Mutex::new(failures),
            ..Self::default()
        })
    }

    fn cycles(&self) -> i64 {
        self.cycles.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl SyncCyclePort for FakeEngine {
    async fn prepare(&self, context: VaultContext) -> Result<VaultContext, DomainError> {
        let failure = {
            let mut failures = self.failures.lock();
            if failures.is_empty() {
                None
            } else {
                Some(failures.remove(0))
            }
        };
        match failure {
            Some(error) => Err(error),
            None => Ok(context),
        }
    }

    async fn flush(&self, _context: &VaultContext, force: bool, _budget: Option<f64>) -> Result<i64, DomainError> {
        self.forced.lock().push(force);
        Ok(0)
    }

    async fn pull(&self, context: VaultContext) -> Result<(VaultContext, PullResult), DomainError> {
        self.cycles.fetch_add(1, Ordering::SeqCst);
        Ok((context, PullResult::default()))
    }

    async fn maybe_snapshot(&self, _context: &VaultContext, _force: bool) -> Result<bool, DomainError> {
        Ok(false)
    }

    async fn flush_due(&self) -> Result<bool, DomainError> {
        Ok(false)
    }

    async fn snapshot_due(&self) -> Result<bool, DomainError> {
        Ok(false)
    }
}

/// Vault session whose `current()` is a fixed context; with `hang_first`, the first call never answers (a Telegram
/// reply that got lost).
struct LoopVault {
    context: Mutex<Option<VaultContext>>,
    hang_first: bool,
    calls: AtomicI64,
}

impl LoopVault {
    fn new(context: Option<VaultContext>, hang_first: bool) -> Arc<Self> {
        Arc::new(Self {
            context: Mutex::new(context),
            hang_first,
            calls: AtomicI64::new(0),
        })
    }
}

#[async_trait]
impl VaultSessionPort for LoopVault {
    async fn status(&self) -> Result<VaultStatus, DomainError> {
        Ok(VaultStatus::new(VaultState::NoVault))
    }

    async fn current(&self) -> Result<Option<VaultContext>, DomainError> {
        let calls = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if self.hang_first && calls == 1 {
            std::future::pending::<()>().await;
        }
        Ok(self.context.lock().clone())
    }

    async fn require(&self) -> Result<VaultContext, DomainError> {
        self.context.lock().clone().ok_or_else(DomainError::vault_not_found)
    }

    async fn device_identity(&self) -> Result<DeviceIdentity, DomainError> {
        Err(DomainError::vault_not_found())
    }

    async fn install(
        &self,
        _layout: &VaultLayout,
        _keyring: &bento_domain::security::VaultKeyring,
    ) -> Result<VaultStatus, DomainError> {
        Err(DomainError::vault_not_found())
    }

    async fn update_keyring(&self, _keyring: &bento_domain::security::VaultKeyring) -> Result<(), DomainError> {
        Ok(())
    }

    async fn read_header(&self) -> Result<Option<VaultHeader>, DomainError> {
        Ok(None)
    }

    async fn update_header(&self, _mutate: HeaderMutation<'_>) -> Result<VaultHeader, DomainError> {
        Err(DomainError::vault_not_found())
    }
}

async fn run_loop(
    engine: Arc<FakeEngine>,
    vault: Arc<LoopVault>,
    state: Arc<MemorySyncState>,
    until: impl Fn() -> bool,
    cycle_timeout_seconds: f64,
) -> Vec<String> {
    let stop = CancellationToken::new();
    let sync_loop = Arc::new(SyncLoop::new(
        engine,
        vault,
        MemorySyncTransport::new(MutableClock::new(now())),
        state.clone(),
        Arc::new(FixedClock(now())),
        Some(SyncLoopPolicy {
            activity_timeout_seconds: 0.2,
            tick_seconds: 0.01,
            not_ready_poll_seconds: 0.02,
            backoff_initial_seconds: 0.01,
            backoff_max_seconds: 0.02,
            flood_wait_jitter_seconds: 0.0,
            cycle_timeout_seconds,
            ..SyncLoopPolicy::default()
        }),
        Some(Arc::new(|| 0.0)),
    ));
    let task = tokio::spawn({
        let sync_loop = sync_loop.clone();
        let stop = stop.clone();
        async move { sync_loop.run(stop).await }
    });
    let deadline = Instant::now() + StdDuration::from_secs(3);
    while Instant::now() < deadline && !until() {
        tokio::time::sleep(StdDuration::from_millis(5)).await;
    }
    stop.cancel();
    tokio::time::timeout(StdDuration::from_secs(2), task)
        .await
        .expect("loop stops")
        .expect("task")
        .expect("run");
    state.loop_states()
}

#[tokio::test]
async fn loop_reports_offline_then_recovers_and_honours_flood_waits() {
    let engine = FakeEngine::failing(vec![
        DomainError::telegram_account(TELEGRAM_NETWORK, "down", None),
        DomainError::telegram_flood_wait(0),
    ]);
    let state = MemorySyncState::new();
    let watched = engine.clone();
    let seen = run_loop(
        engine.clone(),
        LoopVault::new(Some(context()), false),
        state,
        move || watched.cycles() >= 2,
        900.0,
    )
    .await;
    assert!(engine.cycles() >= 2);
    assert_eq!(seen[..4], ["syncing", "offline", "syncing", "waiting"]);
    assert_eq!(seen.last().map(String::as_str), Some("idle"));
    assert!(!seen.iter().any(|state| state == "error"));
}

#[tokio::test]
async fn a_cycle_that_never_returns_is_cancelled_and_retried() {
    let engine = Arc::new(FakeEngine::default());
    let state = MemorySyncState::new();
    let vault = LoopVault::new(Some(context()), true);
    let watched = engine.clone();
    let seen = run_loop(
        engine.clone(),
        vault.clone(),
        state,
        move || watched.cycles() >= 1,
        0.05,
    )
    .await;
    assert!(engine.cycles() >= 1 && vault.calls.load(Ordering::SeqCst) >= 2);
    assert_eq!(seen[..2], ["offline", "syncing"]);
    assert_eq!(seen.last().map(String::as_str), Some("idle"));
}

#[tokio::test]
async fn loop_reports_disabled_without_a_vault_and_wakes_on_sync_now() {
    let state = MemorySyncState::new();
    let vault = LoopVault::new(None, false);
    let watched = state.clone();
    let seen = run_loop(
        Arc::new(FakeEngine::default()),
        vault.clone(),
        state.clone(),
        move || watched.value("loop").is_some(),
        900.0,
    )
    .await;
    assert_eq!(seen, vec!["disabled"]);

    let engine = Arc::new(FakeEngine::default());
    *vault.context.lock() = Some(context());
    state.put("sync_requested_at", "2026-05-01T09:00:00+00:00");
    let watched = engine.clone();
    run_loop(
        engine.clone(),
        vault,
        state.clone(),
        move || watched.cycles() >= 1,
        900.0,
    )
    .await;
    assert_eq!(engine.forced.lock().first(), Some(&true));
    assert_eq!(state.value("sync_requested_at"), None);
}

#[tokio::test]
async fn s35_r4_a_space_without_a_key_is_paused_with_a_visible_error_until_a_repair() {
    let failures = [
        crate::sync::shared::space_keys_missing("spc_1", 2),
        crate::sync::shared::space_keys_unreadable("spc_1", 1, 2),
    ];
    for failure in &failures {
        let failure = SyncFailure::Domain(failure.clone());
        assert_eq!(classify_failure(&failure), SyncState::Paused);
        assert_eq!(next_backoff(2.0, 120.0, &failure), 2.0);
    }
    assert_eq!(next_backoff(2.0, 120.0, &SyncFailure::Timeout), 4.0);
    assert_eq!(next_backoff(100.0, 120.0, &SyncFailure::Timeout), 120.0);

    for failure in failures {
        let code = failure.code.clone();
        // Still stopped after the first attempts: the error stays on show.
        let engine = FakeEngine::failing(vec![failure; 1_000]);
        let state = MemorySyncState::new();
        let (watched, stored) = (engine.clone(), state.clone());
        let seen = run_loop(
            engine.clone(),
            LoopVault::new(Some(context()), false),
            state.clone(),
            move || {
                let paused = stored.json("loop").is_some_and(|value| value["state"] == "paused");
                paused && watched.failures.lock().len() < 998
            },
            900.0,
        )
        .await;
        assert_eq!(seen[..2], ["syncing", "paused"]);
        assert_eq!(engine.cycles(), 0);
        assert!(!seen.iter().any(|state| state == "error" || state == "offline"));
        let shown = state.json("loop").unwrap();
        if shown["state"] == "paused" {
            assert_eq!(shown["error"]["code"], json!(code));
        }
    }
}

#[tokio::test]
async fn s35_r4_a_shared_loop_watches_the_marker_of_its_own_space() {
    use bento_domain::sync_state::SPACE_SYNC_REQUESTED_AT;

    let engine = Arc::new(FakeEngine::default());
    let state = MemorySyncState::new();
    let sync_loop = SyncLoop::new(
        engine.clone(),
        LoopVault::new(Some(context()), false),
        MemorySyncTransport::new(MutableClock::new(now())),
        state.clone(),
        Arc::new(FixedClock(now())),
        None,
        None,
    )
    .with_request_key(SPACE_SYNC_REQUESTED_AT);
    state.put(SYNC_REQUESTED_AT, "2026-05-01T09:00:00+00:00");
    sync_loop.run_cycle(context()).await.unwrap();
    state.put(SPACE_SYNC_REQUESTED_AT, "2026-05-01T09:00:00+00:00");
    sync_loop.run_cycle(context()).await.unwrap();
    assert_eq!(engine.forced.lock().clone(), vec![false, true]);
    assert_eq!(state.value(SPACE_SYNC_REQUESTED_AT), None);
    assert!(
        state.value(SYNC_REQUESTED_AT).is_some(),
        "the personal loop's marker stays"
    );
}
