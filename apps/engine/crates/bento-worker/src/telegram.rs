//! The worker side of the Telegram account — the Inbox loop and the
//! account/import job handlers.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use futures::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use bento_adapters::db::clock::SystemClock;
use bento_adapters::jobs::SQLiteJobQueue;
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_adapters::sync::store::SQLiteSyncStateStore;
use bento_adapters::telegram_mtproto::vault_state::SQLiteInboxItems;
use bento_application::inbox::{InboxService, IngestionPort, TransportResolver};
use bento_application::ingestion::{AssetIngestionService, UploadedAssetFile};
use bento_application::telegram_import::ChatsResolver;
use bento_application::telegram_import::TelegramImportService;
use bento_application::upload::UploadAssetResult;
use bento_domain::errors::{DomainError, TELEGRAM_FLOOD_WAIT, TELEGRAM_NOT_AVAILABLE};
use bento_domain::jobs::{Job, JobType};
use bento_infrastructure::mtproto::runtime::reload_telegram_session;
use bento_infrastructure::mtproto::wiring;
use bento_infrastructure::settings::Settings;
use bento_infrastructure::storage_pipeline::get_storage_pipeline;
use bento_ports::repositories::ClockPort;
use bento_ports::telegram::{TelegramChatsPort, VaultTransportPort};

const LOGGER: &str = "bento.worker.telegram";

pub const INBOX_POLL_SECONDS: f64 = 10.0;
pub const IDLE_SECONDS: f64 = 5.0;
pub const MAX_BACKOFF_SECONDS: f64 = 300.0;
pub const TELEGRAM_JOB_TYPES: &[JobType] = &[JobType::AccountReload, JobType::TelegramImport, JobType::InboxImport];

/// `account_reload`, `telegram_import`, and `inbox_import`.
pub struct TelegramJobHandlers {
    _settings: Arc<Settings>,
    _inbox: OnceLock<Arc<InboxService>>,
    _imports: OnceLock<Arc<TelegramImportService>>,
}

impl TelegramJobHandlers {
    pub fn new(settings: Arc<Settings>) -> Self {
        Self {
            _settings: settings,
            _inbox: OnceLock::new(),
            _imports: OnceLock::new(),
        }
    }

    pub fn handles(&self, job: &Job) -> bool {
        TELEGRAM_JOB_TYPES.contains(&job.type_)
    }

    pub async fn handle(&self, job: &Job) -> anyhow::Result<()> {
        match job.type_ {
            JobType::AccountReload => reload_account(&self._settings).await?,
            JobType::TelegramImport => {
                let result = self.imports()?.run(job).await?;
                tracing::info!(
                    target: LOGGER,
                    "Telegram import finished: {} imported, {} already present, {} failed",
                    result.imported,
                    result.duplicates,
                    result.failed
                );
            }
            JobType::InboxImport => {
                self.inbox()?.import_item(job).await?;
            }
            other => anyhow::bail!("Not a Telegram job: {}", other.as_str()),
        }
        Ok(())
    }

    pub fn inbox(&self) -> Result<Arc<InboxService>, DomainError> {
        if let Some(inbox) = self._inbox.get() {
            return Ok(inbox.clone());
        }
        let created = Arc::new(create_inbox_service(&self._settings)?);
        Ok(self._inbox.get_or_init(|| created).clone())
    }

    pub fn imports(&self) -> Result<Arc<TelegramImportService>, DomainError> {
        if let Some(imports) = self._imports.get() {
            return Ok(imports.clone());
        }
        let created = Arc::new(create_import_service(&self._settings)?);
        Ok(self._imports.get_or_init(|| created).clone())
    }
}

/// The API signed in or out: reconnect with the stored session and forget cached vault state.
pub async fn reload_account(settings: &Settings) -> Result<(), DomainError> {
    let runtime = match wiring::telegram_runtime(settings) {
        Ok(runtime) => runtime,
        Err(error) if error.code == TELEGRAM_NOT_AVAILABLE => None,
        Err(error) => return Err(error),
    };
    if let Some(runtime) = runtime {
        reload_telegram_session(&runtime).await?;
    }
    wiring::vault_session(settings).invalidate();
    Ok(())
}

/// What the Inbox loop needs from `InboxService`.
#[async_trait]
pub trait InboxScanner: Send + Sync {
    async fn scan(&self) -> anyhow::Result<i64>;

    async fn cleanup(&self) -> anyhow::Result<i64>;
}

#[async_trait]
impl InboxScanner for InboxService {
    async fn scan(&self) -> anyhow::Result<i64> {
        Ok(InboxService::scan(self).await?)
    }

    async fn cleanup(&self) -> anyhow::Result<i64> {
        Ok(InboxService::cleanup(self).await?)
    }
}

/// Scan the Inbox on new-message activity (or every 10 s), and delete imported items after the keep window.
pub async fn run_inbox_loop(settings: Arc<Settings>, stop: CancellationToken, service: Option<Arc<dyn InboxScanner>>) {
    let wait_settings = settings.clone();
    _run_inbox_loop(
        settings,
        stop,
        service,
        Arc::new(|stop, seconds| Box::pin(_sleep(stop, seconds))),
        Arc::new(move |stop| {
            let settings = wait_settings.clone();
            Box::pin(async move { _wait_for_activity(&settings, stop).await })
        }),
    )
    .await;
}

type SleepFn = Arc<dyn Fn(CancellationToken, f64) -> BoxFuture<'static, ()> + Send + Sync>;
type WaitFn = Arc<dyn Fn(CancellationToken) -> BoxFuture<'static, Result<(), DomainError>> + Send + Sync>;

async fn _run_inbox_loop(
    settings: Arc<Settings>,
    stop: CancellationToken,
    service: Option<Arc<dyn InboxScanner>>,
    sleep: SleepFn,
    wait_for_activity: WaitFn,
) {
    if settings.storage_backend.as_str() == "local" {
        return;
    }
    let mut inbox = service;
    let mut failures: i32 = 0;
    while !stop.is_cancelled() {
        let scanner = match &inbox {
            Some(scanner) => scanner.clone(),
            None => match create_inbox_service(&settings) {
                Ok(service) => {
                    let created: Arc<dyn InboxScanner> = Arc::new(service);
                    inbox = Some(created.clone());
                    created
                }
                Err(error) => {
                    let delay = _backoff(&anyhow::Error::from(error), &mut failures);
                    sleep(stop.clone(), delay).await;
                    continue;
                }
            },
        };
        let outcome: anyhow::Result<()> = async {
            scanner.scan().await?;
            scanner.cleanup().await?;
            Ok(())
        }
        .await;
        let error = match outcome {
            Ok(()) => {
                failures = 0;
                match wait_for_activity(stop.clone()).await {
                    Ok(()) => continue,
                    Err(error) => anyhow::Error::from(error),
                }
            }
            Err(error) => error,
        };
        let delay = _backoff(&error, &mut failures);
        sleep(stop.clone(), delay).await;
    }
}

/// Seconds to wait after a failed scan (the error ladder of `run_inbox_loop`).
fn _backoff(error: &anyhow::Error, failures: &mut i32) -> f64 {
    match error.downcast_ref::<DomainError>() {
        Some(domain) if domain.code == TELEGRAM_FLOOD_WAIT => {
            let retry_after = domain
                .details
                .get("retry_after_seconds")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(MAX_BACKOFF_SECONDS);
            retry_after.min(MAX_BACKOFF_SECONDS)
        }
        Some(domain) if domain.code == TELEGRAM_NOT_AVAILABLE => MAX_BACKOFF_SECONDS,
        Some(domain) => {
            *failures += 1;
            tracing::info!(target: LOGGER, "Inbox scan postponed: {}", domain.code);
            (IDLE_SECONDS * 2f64.powi(*failures)).min(MAX_BACKOFF_SECONDS)
        }
        None => {
            *failures += 1;
            tracing::error!(target: LOGGER, "Inbox scan failed: {}", error);
            (IDLE_SECONDS * 2f64.powi(*failures)).min(MAX_BACKOFF_SECONDS)
        }
    }
}

pub fn create_inbox_service(settings: &Settings) -> Result<InboxService, DomainError> {
    let sessions = wiring::try_session_factory(settings)?;
    let clock: Arc<dyn ClockPort> = Arc::new(SystemClock::default());
    let transport_settings = settings.clone();
    let transport: TransportResolver = Arc::new(move || -> Result<Option<Arc<dyn VaultTransportPort>>, DomainError> {
        Ok(wiring::telegram_runtime(&transport_settings)?.map(|runtime| runtime.transport.clone()))
    });
    Ok(InboxService::new(
        wiring::vault_session(settings),
        transport,
        Arc::new(wiring::WiredInboxItems(SQLiteInboxItems::new(sessions.clone()))),
        Arc::new(wiring::WiredVaultState(Arc::new(wiring::LazyDatabase::new(
            settings.clone(),
        )))),
        Arc::new(SQLiteJobQueue::new(sessions.clone(), clock.clone())),
        Arc::new(SQLiteDeviceRepository::new(sessions)),
        create_ingestion_service(settings)?,
        clock,
        PathBuf::from(&settings.data_dir)
            .join("cache")
            .join("telegram")
            .join("inbox"),
        settings.inbox_keep_hours,
    ))
}

pub fn create_import_service(settings: &Settings) -> Result<TelegramImportService, DomainError> {
    let chats_settings = settings.clone();
    let chats: ChatsResolver = Arc::new(move || -> Result<Option<Arc<dyn TelegramChatsPort>>, DomainError> {
        Ok(wiring::telegram_runtime(&chats_settings)?.map(|runtime| runtime.chats.clone()))
    });
    let clock: Arc<dyn ClockPort> = Arc::new(SystemClock::default());
    let database = wiring::try_session_factory(settings)?;
    Ok(TelegramImportService::new(
        chats,
        Arc::new(SQLiteJobQueue::new(database.clone(), clock)),
        Some(create_ingestion_service(settings)?),
        Some(
            PathBuf::from(&settings.data_dir)
                .join("cache")
                .join("telegram")
                .join("import"),
        ),
    )
    .with_spaces(wiring::space_access(settings))
    .with_copies(Arc::new(SQLiteSyncStateStore::new(database))))
}

/// The upload endpoint's ingestion: local first, with the vault upload queued right away.
pub fn create_ingestion_service(settings: &Settings) -> Result<Arc<dyn IngestionPort>, DomainError> {
    Ok(Arc::new(WorkerIngestion(
        get_storage_pipeline(settings)?.ingestion.clone(),
    )))
}

/// `AssetIngestionService` as the Inbox/import `IngestionPort`.
pub struct WorkerIngestion(pub Arc<AssetIngestionService>);

#[async_trait]
impl IngestionPort for WorkerIngestion {
    async fn upload_file(&self, file: UploadedAssetFile) -> Result<UploadAssetResult, DomainError> {
        self.0.upload_file(file).await
    }
}

/// Until new Sync/Inbox activity, `INBOX_POLL_SECONDS`, or stop; a short pause while there is no vault.
async fn _wait_for_activity(settings: &Settings, stop: CancellationToken) -> Result<(), DomainError> {
    let context = wiring::vault_session(settings).current().await?;
    let runtime = match &context {
        Some(_) => wiring::telegram_runtime(settings)?,
        None => None,
    };
    let (Some(context), Some(runtime)) = (context, runtime) else {
        _sleep(stop, IDLE_SECONDS).await;
        return Ok(());
    };
    let transport = runtime.transport.clone();
    // Dropping the waiter when the stop wins cancels it; its result is only read when it finished first.
    tokio::select! {
        () = stop.cancelled() => Ok(()),
        result = transport.wait_for_activity(&context.layout, INBOX_POLL_SECONDS) => result.map(|_| ()),
    }
}

async fn _sleep(stop: CancellationToken, seconds: f64) {
    tokio::select! {
        () = stop.cancelled() => {}
        () = tokio::time::sleep(Duration::from_secs_f64(seconds.max(0.0))) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::jobs::JobStatus;
    use chrono::{TimeZone, Utc};
    use std::sync::Mutex;

    fn job(job_type: JobType) -> Job {
        let now = Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap();
        Job {
            id: "job_1".into(),
            type_: job_type,
            status: JobStatus::Running,
            priority: 0,
            payload: Default::default(),
            attempts: 0,
            max_attempts: 1,
            created_at: now,
            updated_at: now,
            asset_id: None,
            locked_by: None,
            locked_at: None,
            run_after: None,
            error: None,
            abandoned: 0,
        }
    }

    fn settings(dir: &std::path::Path, backend: &str) -> Arc<Settings> {
        let mut settings = Settings::default();
        settings.data_dir = dir.to_string_lossy().into_owned().into();
        settings.storage_backend = backend.parse().expect("backend");
        Arc::new(settings)
    }

    fn domain(code: &str, details: serde_json::Map<String, serde_json::Value>) -> DomainError {
        DomainError {
            code: code.into(),
            message: code.into(),
            details,
        }
    }

    struct StubInbox {
        stop: CancellationToken,
        failures: Mutex<Vec<anyhow::Error>>,
        scans: Mutex<i64>,
    }

    #[async_trait]
    impl InboxScanner for StubInbox {
        async fn scan(&self) -> anyhow::Result<i64> {
            *self.scans.lock().unwrap() += 1;
            let mut failures = self.failures.lock().unwrap();
            if !failures.is_empty() {
                return Err(failures.remove(0));
            }
            self.stop.cancel();
            Ok(0)
        }

        async fn cleanup(&self) -> anyhow::Result<i64> {
            Ok(0)
        }
    }

    #[tokio::test]
    async fn handlers_claim_only_telegram_jobs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let handlers = TelegramJobHandlers::new(settings(dir.path(), "local"));
        assert!(handlers.handles(&job(JobType::AccountReload)));
        assert!(handlers.handles(&job(JobType::TelegramImport)) && handlers.handles(&job(JobType::InboxImport)));
        assert!(!handlers.handles(&job(JobType::Thumbnail)));
        handlers
            .handle(&job(JobType::AccountReload))
            .await
            .expect("local mode: nothing to reload");
    }

    #[tokio::test]
    async fn inbox_loop_is_off_in_local_mode_and_survives_failures() {
        let dir = tempfile::tempdir().expect("tempdir");
        let stop = CancellationToken::new();
        run_inbox_loop(settings(dir.path(), "local"), stop.clone(), None).await;

        let sleeps = Arc::new(Mutex::new(Vec::<f64>::new()));
        let recorded = sleeps.clone();
        let no_sleep: SleepFn = Arc::new(move |_stop, seconds| {
            recorded.lock().unwrap().push(seconds);
            Box::pin(async {})
        });
        let no_wait: WaitFn = Arc::new(|_stop| Box::pin(async { Ok(()) }));
        let mut flood = serde_json::Map::new();
        flood.insert("retry_after_seconds".into(), serde_json::json!(42));
        let inbox = Arc::new(StubInbox {
            stop: stop.clone(),
            failures: Mutex::new(vec![domain(TELEGRAM_FLOOD_WAIT, flood).into(), anyhow::anyhow!("bug")]),
            scans: Mutex::new(0),
        });
        _run_inbox_loop(
            settings(dir.path(), "fake"),
            stop,
            Some(inbox.clone()),
            no_sleep,
            no_wait,
        )
        .await;
        assert_eq!(*sleeps.lock().unwrap(), vec![42.0, 10.0]);
        assert_eq!(*inbox.scans.lock().unwrap(), 3);
    }

    #[test]
    fn backoff_follows_the_retry_ladder() {
        let mut failures = 0;
        assert_eq!(
            _backoff(
                &domain(TELEGRAM_NOT_AVAILABLE, Default::default()).into(),
                &mut failures
            ),
            300.0
        );
        assert_eq!(failures, 0);
        assert_eq!(
            _backoff(&domain("vault_locked", Default::default()).into(), &mut failures),
            10.0
        );
        assert_eq!(
            _backoff(&domain("vault_locked", Default::default()).into(), &mut failures),
            20.0
        );
        failures = 10;
        assert_eq!(_backoff(&anyhow::anyhow!("bug"), &mut failures), MAX_BACKOFF_SECONDS);
    }

    #[tokio::test]
    async fn sleeping_ends_quietly_when_the_worker_stops() {
        let stop = CancellationToken::new();
        let stopper = stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            stopper.cancel();
        });
        tokio::time::timeout(Duration::from_secs(5), _sleep(stop, 60.0))
            .await
            .expect("stopped early");
    }

    /// With a vault on the fake
    /// backend the waiter blocks on `transport.wait_for_activity` (10 s); a stop ends it at once and quietly.
    #[tokio::test]
    async fn waiting_for_inbox_activity_ends_quietly_when_the_worker_stops() {
        use bento_adapters::fake_telegram::FAKE_LOGIN_CODE;

        let dir = tempfile::tempdir().expect("tempdir");
        let settings = settings(dir.path(), "fake");
        bento_infrastructure::db::migrate::run_migrations(&settings).expect("migrations");
        // Signed out, no vault: the idle sleep also ends with the stop.
        let stop = CancellationToken::new();
        let stopper = stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            stopper.cancel();
        });
        tokio::time::timeout(Duration::from_secs(3), _wait_for_activity(&settings, stop))
            .await
            .expect("stopped early")
            .expect("quietly");

        let runtime = wiring::telegram_runtime(&settings)
            .expect("runtime")
            .expect("fake backend");
        runtime
            .account
            .start_phone_login("+57 300 000 0001")
            .await
            .expect("code sent");
        assert!(
            runtime
                .account
                .submit_code(FAKE_LOGIN_CODE)
                .await
                .expect("signed in")
                .authorized()
        );
        wiring::vault_session(&settings).create().await.expect("vault");
        assert!(
            wiring::vault_session(&settings)
                .current()
                .await
                .expect("current")
                .is_some()
        );

        let stop = CancellationToken::new();
        let stopper = stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            stopper.cancel();
        });
        let started = std::time::Instant::now();
        tokio::time::timeout(Duration::from_secs(5), _wait_for_activity(&settings, stop))
            .await
            .expect("stopped early")
            .expect("quietly");
        assert!(started.elapsed() < Duration::from_secs(INBOX_POLL_SECONDS as u64));
    }
}
