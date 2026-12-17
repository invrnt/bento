//! The Telegram Inbox ("Bento · Bandeja"): anything forwarded there becomes a normal upload.
//!
//! The worker's inbox loop calls `scan()` (queues one `inbox_import` job per new message), the job handler calls
//! `import_item()`, and `cleanup()` deletes imported messages after `inbox_keep_hours`.
//!
//! Every device of the account runs the loop, so devices coordinate through the account's own reactions (shared by
//! all its sessions): an item that already carries a result reaction was handled elsewhere, 👀 marks an item being
//! imported, and devices other than the first one (by `added_at`) wait `FOLLOWER_DELAY` before stepping in.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value};

use bento_domain::asset_sources::{AssetSource, AssetSourceKind};
use bento_domain::assets::AssetOrigin;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobPriority, JobType};
use bento_domain::telegram::InboxItem;
use bento_domain::vault::VaultLayout;
use bento_ports::inbox::{InboxRecord, InboxState};
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::repositories::ClockPort;
use bento_ports::telegram::VaultTransportPort;
use bento_ports::vault::VaultSessionPort;

use crate::ingestion::UploadedAssetFile;
use crate::upload::{UploadAssetResult, source_hint};
use crate::vault::VaultStatePort;

pub const SUCCESS_REACTIONS: [&str; 2] = ["✅", "👍"];
pub const FAILURE_REACTION: &str = "⚠️";
pub const CLAIM_REACTION: &str = "👀";
pub const RESULT_REACTIONS: [&str; 3] = ["✅", "👍", "⚠️"];
pub const SCAN_LIMIT: i64 = 50;
pub const CURSOR_KEY_PREFIX: &str = "inbox.cursor.";

/// How long a follower waits before taking over (2 minutes).
pub fn follower_delay() -> Duration {
    Duration::minutes(2)
}

/// Age after which a claim counts as stale (30 minutes).
pub fn stale_claim() -> Duration {
    Duration::minutes(30)
}

#[async_trait]
pub trait InboxItemStorePort: Send + Sync {
    async fn get(&self, message_id: i64) -> Result<Option<InboxRecord>, DomainError>;

    async fn save(&self, record: &InboxRecord) -> Result<(), DomainError>;

    /// Defaults: `updated_before = None`, `limit = 100`.
    async fn in_state(
        &self,
        state: InboxState,
        updated_before: Option<DateTime<Utc>>,
        limit: i64,
    ) -> Result<Vec<InboxRecord>, DomainError>;
}

#[async_trait]
pub trait IngestionPort: Send + Sync {
    async fn upload_file(&self, file: UploadedAssetFile) -> Result<UploadAssetResult, DomainError>;
}

#[async_trait]
impl IngestionPort for crate::ingestion::assets::AssetIngestionService {
    async fn upload_file(&self, file: UploadedAssetFile) -> Result<UploadAssetResult, DomainError> {
        crate::ingestion::assets::AssetIngestionService::upload_file(self, file).await
    }
}

/// Resolves the vault transport port, if any. `Err` is what the resolver returns; it reaches the caller.
pub type TransportResolver = Arc<dyn Fn() -> Result<Option<Arc<dyn VaultTransportPort>>, DomainError> + Send + Sync>;

#[derive(Clone)]
pub struct InboxService {
    vault: Arc<dyn VaultSessionPort>,
    transport: TransportResolver,
    items: Arc<dyn InboxItemStorePort>,
    state: Arc<dyn VaultStatePort>,
    jobs: Arc<dyn JobQueuePort>,
    devices: Arc<dyn DeviceRepositoryPort>,
    ingestion: Arc<dyn IngestionPort>,
    clock: Arc<dyn ClockPort>,
    temp_dir: PathBuf,
    keep: Duration,
}

impl InboxService {
    /// `keep_hours`: default `24`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        vault: Arc<dyn VaultSessionPort>,
        transport: TransportResolver,
        items: Arc<dyn InboxItemStorePort>,
        state: Arc<dyn VaultStatePort>,
        jobs: Arc<dyn JobQueuePort>,
        devices: Arc<dyn DeviceRepositoryPort>,
        ingestion: Arc<dyn IngestionPort>,
        clock: Arc<dyn ClockPort>,
        temp_dir: impl Into<PathBuf>,
        keep_hours: i64,
    ) -> Self {
        Self {
            vault,
            transport,
            items,
            state,
            jobs,
            devices,
            ingestion,
            clock,
            temp_dir: temp_dir.into(),
            keep: Duration::hours(keep_hours),
        }
    }

    /// Queue an import for each new Inbox message this device should handle. Returns how many were queued.
    pub async fn scan(&self) -> Result<i64, DomainError> {
        let context = self.vault.current().await?;
        let transport = (self.transport)()?;
        let (Some(context), Some(transport)) = (context, transport) else {
            return Ok(0);
        };
        let layout = &context.layout;
        let cursor_key = format!("{CURSOR_KEY_PREFIX}{}", layout.vault_id);
        let cursor = parse_cursor_value(self.state.get_value(&cursor_key).await?);
        let rank = self.rank(&context.device.device_id).await?;
        let delay = follower_delay() * rank as i32;
        let now = self.clock.now();
        let mut queued = 0;
        let mut advance = cursor;
        let mut deferred = false;
        for item in transport.list_inbox(layout, cursor, SCAN_LIMIT).await? {
            if self.items.get(item.message_id).await?.is_none() {
                let has_result = item
                    .reactions
                    .iter()
                    .any(|reaction| RESULT_REACTIONS.contains(&reaction.as_str()));
                if has_result || self.claimed_elsewhere(&item, now) {
                    self.record(item.message_id, InboxState::Skipped, None, None).await?;
                } else if now - item.date < delay {
                    deferred = true;
                } else {
                    self.queue(transport.as_ref(), layout, &item).await?;
                    queued += 1;
                }
            }
            if !deferred {
                advance = item.message_id;
            }
        }
        if advance != cursor {
            self.state.set_value(&cursor_key, &advance.to_string()).await?;
        }
        Ok(queued)
    }

    /// `inbox_import` job: download, ingest as a normal upload, react, record. Returns the asset id.
    pub async fn import_item(&self, job: &Job) -> Result<String, DomainError> {
        let message_id = payload_i64(&job.payload, "message_id")?;
        if let Some(record) = self.items.get(message_id).await? {
            if matches!(record.state, InboxState::Done | InboxState::Deleted) {
                if let Some(asset_id) = record.asset_id.filter(|id| !id.is_empty()) {
                    return Ok(asset_id);
                }
            }
        }
        let context = self.vault.require().await?;
        let transport = self.require_transport()?;
        tokio::fs::create_dir_all(&self.temp_dir)
            .await
            .map_err(|_| DomainError::storage_unavailable("filesystem"))?;
        let temp_path = new_temp_file(&self.temp_dir, "inbox-").await?;
        let outcome = async {
            transport
                .download_inbox_item(&context.layout, message_id, &temp_path)
                .await?;
            let filename = match job.payload.get("filename") {
                Some(Value::String(name)) if !name.is_empty() => name.clone(),
                _ => format!("telegram-{message_id}"),
            };
            self.ingestion
                .upload_file(telegram_upload(
                    temp_path.clone(),
                    filename,
                    optional_str(job.payload.get("mime_type")),
                    AssetOrigin::TelegramInbox,
                    source_hint(AssetSourceKind::Telegram, None, None, &context.device.device_id),
                ))
                .await
        }
        .await;
        remove_temp_file(&temp_path).await;
        let result = match outcome {
            Ok(result) => result,
            Err(exc) => {
                if !transient(&exc) || job.attempts + 1 >= job.max_attempts {
                    self.fail(transport.as_ref(), &context.layout, message_id, &exc).await?;
                }
                return Err(exc);
            }
        };
        self.react(transport.as_ref(), &context.layout, message_id, &SUCCESS_REACTIONS)
            .await;
        self.record(message_id, InboxState::Done, Some(result.asset.id.clone()), None)
            .await?;
        if self.keep <= Duration::zero() {
            self.cleanup().await?;
        }
        Ok(result.asset.id)
    }

    /// Delete imported Inbox messages older than `inbox_keep_hours`. Returns how many were deleted.
    pub async fn cleanup(&self) -> Result<i64, DomainError> {
        let context = self.vault.current().await?;
        let transport = (self.transport)()?;
        let (Some(context), Some(transport)) = (context, transport) else {
            return Ok(0);
        };
        let due = self
            .items
            .in_state(InboxState::Done, Some(self.clock.now() - self.keep), 100)
            .await?;
        if due.is_empty() {
            return Ok(0);
        }
        let ids: Vec<i64> = due.iter().map(|record| record.message_id).collect();
        transport.delete_inbox_items(&context.layout, &ids).await?;
        for record in &due {
            self.record(record.message_id, InboxState::Deleted, record.asset_id.clone(), None)
                .await?;
        }
        Ok(due.len() as i64)
    }

    /// Failed imports, for attention items. Default: `limit = 20`.
    pub async fn failures(&self, limit: i64) -> Result<Vec<InboxRecord>, DomainError> {
        self.items.in_state(InboxState::Failed, None, limit).await
    }

    async fn queue(
        &self,
        transport: &dyn VaultTransportPort,
        layout: &VaultLayout,
        item: &InboxItem,
    ) -> Result<(), DomainError> {
        self.record(item.message_id, InboxState::Queued, None, None).await?;
        self.react(transport, layout, item.message_id, &[CLAIM_REACTION]).await;
        let mut payload = Map::new();
        payload.insert("message_id".to_string(), Value::from(item.message_id));
        payload.insert("filename".to_string(), Value::from(item.filename.clone()));
        payload.insert("mime_type".to_string(), Value::from(item.mime_type.clone()));
        self.jobs
            .enqueue(
                JobType::InboxImport,
                JobPriority::BlobAsset.value(),
                payload,
                EnqueueOptions::default(),
            )
            .await?;
        Ok(())
    }

    async fn fail(
        &self,
        transport: &dyn VaultTransportPort,
        layout: &VaultLayout,
        message_id: i64,
        exc: &DomainError,
    ) -> Result<(), DomainError> {
        let code = exc.code.clone();
        tracing::warn!("Inbox item {} could not be imported: {}", message_id, code);
        self.react(transport, layout, message_id, &[FAILURE_REACTION]).await;
        self.record(message_id, InboxState::Failed, None, Some(code)).await
    }

    /// Best effort: channels may restrict reactions, so try each emoji and then give up silently.
    async fn react(&self, transport: &dyn VaultTransportPort, layout: &VaultLayout, message_id: i64, emojis: &[&str]) {
        for emoji in emojis {
            match transport.react_inbox_item(layout, message_id, emoji).await {
                Ok(()) => return,
                Err(exc) if exc.code == "telegram_flood_wait" => return,
                Err(_) => continue,
            }
        }
    }

    async fn record(
        &self,
        message_id: i64,
        state: InboxState,
        asset_id: Option<String>,
        error_code: Option<String>,
    ) -> Result<(), DomainError> {
        let now = self.clock.now();
        let existing = self.items.get(message_id).await?;
        self.items
            .save(&InboxRecord {
                message_id,
                state,
                created_at: existing.map(|record| record.created_at).unwrap_or(now),
                updated_at: now,
                asset_id,
                error_code,
            })
            .await
    }

    async fn rank(&self, device_id: &str) -> Result<i64, DomainError> {
        let mut active = self.devices.list(false).await?;
        active.sort_by(|a, b| (a.added_at, &a.id).cmp(&(b.added_at, &b.id)));
        Ok(active
            .iter()
            .position(|device| device.id == device_id)
            .map(|index| index as i64)
            .unwrap_or(0))
    }

    fn claimed_elsewhere(&self, item: &InboxItem, now: DateTime<Utc>) -> bool {
        item.reactions.iter().any(|reaction| reaction == CLAIM_REACTION) && now - item.date < stale_claim()
    }

    fn require_transport(&self) -> Result<Arc<dyn VaultTransportPort>, DomainError> {
        (self.transport)()?.ok_or_else(|| DomainError::storage_unavailable("telegram"))
    }
}

fn transient(exc: &DomainError) -> bool {
    match exc.code.as_str() {
        "telegram_flood_wait" | "storage_unavailable" | "vault_locked" => true,
        "telegram_network" | "telegram_not_authorized" => true,
        // Every other domain error is final; only non-domain failures are transient.
        _ => false,
    }
}

fn optional_str(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

fn parse_cursor_value(raw: Option<String>) -> i64 {
    raw.and_then(|value| value.trim().parse::<i64>().ok()).unwrap_or(0)
}

/// `int(payload[key])`: a JSON integer or a numeric string.
pub(crate) fn payload_i64(payload: &Map<String, Value>, key: &str) -> Result<i64, DomainError> {
    let invalid = || {
        let mut details = Map::new();
        details.insert("field".to_string(), Value::from(key));
        DomainError::validation_failed("Invalid job payload", Some(details))
    };
    match payload.get(key) {
        Some(Value::Number(number)) => number.as_i64().ok_or_else(invalid),
        Some(Value::String(text)) => text.trim().parse::<i64>().map_err(|_| invalid()),
        Some(Value::Bool(flag)) => Ok(i64::from(*flag)),
        _ => Err(invalid()),
    }
}

/// The upload of a file downloaded from Telegram (Inbox or import); everything else is decided by ingestion.
pub(crate) fn telegram_upload(
    source_path: PathBuf,
    original_filename: String,
    declared_mime_type: Option<String>,
    origin: AssetOrigin,
    source: AssetSource,
) -> UploadedAssetFile {
    let mut file = UploadedAssetFile::new(source_path, original_filename);
    file.declared_mime_type = declared_mime_type;
    file.origin = origin;
    file.source = Some(source);
    file
}

/// `tempfile.NamedTemporaryFile(prefix=..., dir=..., delete=False)`: an empty, newly created file.
pub(crate) async fn new_temp_file(dir: &Path, prefix: &str) -> Result<PathBuf, DomainError> {
    for _ in 0..16 {
        let path = dir.join(format!("{prefix}{}", uuid::Uuid::new_v4().simple()));
        match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
        {
            Ok(_) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(DomainError::storage_unavailable("filesystem")),
        }
    }
    Err(DomainError::storage_unavailable("filesystem"))
}

/// `Path.unlink(missing_ok=True)`.
pub(crate) async fn remove_temp_file(path: &Path) {
    if let Err(error) = tokio::fs::remove_file(path).await {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::debug!("Could not remove a temporary file: {}", error.kind());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::tests_support::{
        Cloud, FailingIngestion, MemoryInboxItems, MemoryJobs, TestDevice, ready_device,
    };

    struct Harness {
        service: InboxService,
        jobs: Arc<MemoryJobs>,
        items: Arc<MemoryInboxItems>,
        device: TestDevice,
        inbox_id: i64,
        _temp: tempfile::TempDir,
    }

    async fn harness(cloud: &Cloud, keep_hours: i64, ingestion: Arc<dyn IngestionPort>) -> Harness {
        let device = ready_device(cloud, "desk").await;
        let temp = tempfile::tempdir().unwrap();
        let jobs = Arc::new(MemoryJobs::default());
        let items = Arc::new(MemoryInboxItems::default());
        let transport = device.transport.clone();
        let service = InboxService::new(
            device.vault.clone(),
            Arc::new(move || Ok(Some(transport.clone() as Arc<dyn VaultTransportPort>))),
            items.clone(),
            device.state.clone(),
            jobs.clone(),
            device.devices.clone(),
            ingestion,
            device.clock.clone(),
            temp.path().join("inbox"),
            keep_hours,
        );
        let inbox_id = device.vault.require().await.unwrap().layout.inbox_channel_id;
        Harness {
            service,
            jobs,
            items,
            device,
            inbox_id,
            _temp: temp,
        }
    }

    #[tokio::test]
    async fn scan_queues_new_items_once_and_skips_handled_ones() {
        let cloud = Cloud::new();
        let h = harness(&cloud, 24, Arc::new(FailingIngestion::new("upload_too_large"))).await;
        let now = h.device.clock.now();
        let photo = cloud.post_inbox(h.inbox_id, "foto.jpg", "image/jpeg", now, &[]);
        let handled = cloud.post_inbox(h.inbox_id, "done.pdf", "application/pdf", now, &["✅"]);
        let claimed = cloud.post_inbox(h.inbox_id, "busy.pdf", "application/pdf", now, &["👀"]);

        assert_eq!(h.service.scan().await.unwrap(), 1);
        assert_eq!(h.service.scan().await.unwrap(), 0);

        let enqueued = h.jobs.enqueued();
        assert_eq!(enqueued.len(), 1);
        let (job_type, payload) = &enqueued[0];
        assert_eq!(*job_type, JobType::InboxImport);
        assert_eq!(payload.get("message_id"), Some(&Value::from(photo)));
        assert_eq!(payload.get("filename"), Some(&Value::from("foto.jpg")));
        assert_eq!(payload.get("mime_type"), Some(&Value::from("image/jpeg")));
        assert_eq!(cloud.reactions(h.inbox_id, photo), vec!["👀".to_string()]);
        assert_eq!(h.items.get(handled).await.unwrap().unwrap().state, InboxState::Skipped);
        assert_eq!(h.items.get(claimed).await.unwrap().unwrap().state, InboxState::Skipped);
    }

    #[tokio::test]
    async fn failed_imports_react_with_a_warning_and_are_recorded() {
        let cloud = Cloud::new();
        let h = harness(&cloud, 24, Arc::new(FailingIngestion::new("upload_too_large"))).await;
        let message_id = cloud.post_inbox(
            h.inbox_id,
            "big.bin",
            "application/octet-stream",
            h.device.clock.now(),
            &[],
        );
        h.service.scan().await.unwrap();
        let job = h.jobs.jobs().remove(0);

        let error = h.service.import_item(&job).await.unwrap_err();

        assert_eq!(error.code, "upload_too_large");
        assert_eq!(cloud.reactions(h.inbox_id, message_id), vec!["⚠️".to_string()]);
        let record = h.items.get(message_id).await.unwrap().unwrap();
        assert_eq!(record.state, InboxState::Failed);
        assert_eq!(record.error_code.as_deref(), Some("upload_too_large"));
        assert_eq!(h.service.failures(20).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn transient_failures_wait_for_the_last_attempt() {
        let cloud = Cloud::new();
        let h = harness(&cloud, 24, Arc::new(FailingIngestion::new("storage_unavailable"))).await;
        let message_id = cloud.post_inbox(h.inbox_id, "foto.jpg", "image/jpeg", h.device.clock.now(), &[]);
        h.service.scan().await.unwrap();
        let mut job = h.jobs.jobs().remove(0);

        assert!(h.service.import_item(&job).await.is_err());
        assert_eq!(
            h.items.get(message_id).await.unwrap().unwrap().state,
            InboxState::Queued
        );
        job.attempts = job.max_attempts - 1;
        assert!(h.service.import_item(&job).await.is_err());
        assert_eq!(
            h.items.get(message_id).await.unwrap().unwrap().state,
            InboxState::Failed
        );
    }

    #[tokio::test]
    async fn imported_items_are_idempotent_and_deleted_after_the_keep_window() {
        let cloud = Cloud::new();
        let h = harness(&cloud, 24, Arc::new(FailingIngestion::new("upload_too_large"))).await;
        let now = h.device.clock.now();
        let message_id = cloud.post_inbox(h.inbox_id, "foto.jpg", "image/jpeg", now, &[]);
        h.items
            .save(&InboxRecord {
                message_id,
                state: InboxState::Done,
                created_at: now,
                updated_at: now,
                asset_id: Some("ast_1".to_string()),
                error_code: None,
            })
            .await
            .unwrap();
        let mut payload = Map::new();
        payload.insert("message_id".to_string(), Value::from(message_id));
        let job = h.jobs.make_job(JobType::InboxImport, payload);

        assert_eq!(h.service.import_item(&job).await.unwrap(), "ast_1");
        assert_eq!(h.service.cleanup().await.unwrap(), 0);
        h.device.clock.advance(Duration::hours(25));
        assert_eq!(h.service.cleanup().await.unwrap(), 1);
        assert!(!cloud.has_inbox_message(h.inbox_id, message_id));
        let record = h.items.get(message_id).await.unwrap().unwrap();
        assert_eq!(record.state, InboxState::Deleted);
        assert_eq!(record.asset_id.as_deref(), Some("ast_1"));
    }

    #[test]
    fn transient_errors_are_classified() {
        let make = |code: &str| DomainError::simple(code, "");
        assert!(transient(&make("telegram_flood_wait")));
        assert!(transient(&make("telegram_network")));
        assert!(!transient(&make("telegram_code_invalid")));
        assert!(!transient(&make("upload_too_large")));
    }
}
