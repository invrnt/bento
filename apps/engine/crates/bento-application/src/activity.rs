//! One activity summary for the status bar, the Actividad panel, and the tray.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use futures::future::BoxFuture;
use parking_lot::Mutex;
use serde_json::{Map, Value};

use bento_domain::activity::{
    Activity, ActivitySummary, AttentionAction, AttentionItem, AttentionKind, MAX_ATTENTION_PER_KIND, TelegramSend,
    TelegramSendState, TransferStats,
};
use bento_domain::backup::BackupPolicy;
use bento_domain::errors::DomainError;
use bento_domain::spaces::{ALL_SPACES, PERSONAL_SPACE_ID};
use bento_domain::sync::{SyncState, SyncStatus};
use bento_domain::vault::{DEVICE_REMOVED_REASON, VaultState, VaultStatus};
use bento_ports::activity::ActivitySnapshot;
use bento_ports::backup::BackupPolicyRepositoryPort;
use bento_ports::device::{NotifierPort, TransferProgressOptions, attention, transfer_finished, transfer_progress};
use bento_ports::repositories::ClockPort;
use bento_ports::sync::SyncStateRepositoryPort;

use crate::sharing::TelegramSendTracker;
use crate::spaces::access::SpaceAccess;
use crate::spaces::lifecycle::notices::SpaceNotice;
use crate::sync::state::format_timestamp;

pub const FLOOD_WAIT_ATTENTION_SECONDS: i64 = 60;
pub const WORKER_FAILURE_ATTENTION_MINUTES: i64 = 15;
pub const MIN_THROUGHPUT_WINDOW_SECONDS: f64 = 30.0;

pub fn worker_failure_attention() -> Duration {
    Duration::minutes(WORKER_FAILURE_ATTENTION_MINUTES)
}

/// Where the ids of already announced attention items live (`sync_state`), across processes and restarts.
#[async_trait]
pub trait AnnouncedStorePort: Send + Sync {
    async fn get_value(&self, key: &str) -> Result<Option<String>, DomainError>;

    async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError>;
}

/// [`AnnouncedStorePort`] over the `sync_state` repository (what the composition root passes).
pub struct SyncStateAnnouncedStore(pub Arc<dyn SyncStateRepositoryPort>);

#[async_trait]
impl AnnouncedStorePort for SyncStateAnnouncedStore {
    async fn get_value(&self, key: &str) -> Result<Option<String>, DomainError> {
        self.0.get_value(key).await
    }

    async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError> {
        self.0.set_value(key, value).await
    }
}

pub const ANNOUNCED_KEY: &str = "activity.announced";
pub const MAX_ANNOUNCED_IDS: usize = 500;

/// Kinds with their own notifier event (`new_device`, emitted by the sync engine).
pub fn unannounced_kinds() -> [AttentionKind; 1] {
    [AttentionKind::NewDevice]
}

#[async_trait]
pub trait ActivitySourcePort: Send + Sync {
    /// `space`: only what concerns that space; `None`: everything.
    async fn snapshot(&self, now: DateTime<Utc>, space: Option<&str>) -> Result<ActivitySnapshot, DomainError>;
}

pub trait DownloadStatsPort: Send + Sync {
    fn snapshot(&self) -> TransferStats;
}

/// Status of another feature; a failure only hides it from the activity panel.
pub type SyncStatusFn = Arc<dyn Fn() -> BoxFuture<'static, Result<Option<SyncStatus>, DomainError>> + Send + Sync>;
pub type VaultStatusFn = Arc<dyn Fn() -> BoxFuture<'static, Result<Option<VaultStatus>, DomainError>> + Send + Sync>;

pub type SpaceNoticesFn =
    Arc<dyn Fn() -> BoxFuture<'static, Result<Option<Vec<SpaceNotice>>, DomainError>> + Send + Sync>;

/// Every id of an item about shared spaces starts with this.
const SPACE_ID_PREFIX: &str = "space_";

#[derive(Debug, Clone, PartialEq)]
pub struct ActivityInputs {
    pub snapshot: ActivitySnapshot,
    pub policy: BackupPolicy,
    pub downloads: TransferStats,
    pub sync: Option<SyncStatus>,
    pub vault: Option<VaultStatus>,
    pub spaces: Vec<SpaceNotice>,
    pub telegram_sends: Vec<TelegramSend>,
    pub now: Option<DateTime<Utc>>,
}

impl ActivityInputs {
    pub fn new(snapshot: ActivitySnapshot, policy: BackupPolicy) -> Self {
        Self {
            snapshot,
            policy,
            downloads: TransferStats::default(),
            sync: None,
            vault: None,
            spaces: Vec::new(),
            telegram_sends: Vec::new(),
            now: None,
        }
    }
}

/// Optional collaborators of [`ActivityService`].
///
/// A host whose notifier does not deliver  passes `notifier: None`: progress
/// and announcements are then skipped without computing anything.
#[derive(Default, Clone)]
pub struct ActivityServiceOptions {
    pub downloads: Option<Arc<dyn DownloadStatsPort>>,
    pub sync_status: Option<SyncStatusFn>,
    pub vault_status: Option<VaultStatusFn>,
    pub space_notices: Option<SpaceNoticesFn>,
    pub notifier: Option<Arc<dyn NotifierPort>>,
    pub announced: Option<Arc<dyn AnnouncedStorePort>>,
    pub telegram_sends: Option<Arc<TelegramSendTracker>>,
}

pub struct ActivityService {
    source: Arc<dyn ActivitySourcePort>,
    policy: Arc<dyn BackupPolicyRepositoryPort>,
    clock: Arc<dyn ClockPort>,
    downloads: Option<Arc<dyn DownloadStatsPort>>,
    sync_status: Option<SyncStatusFn>,
    vault_status: Option<VaultStatusFn>,
    space_notices: Option<SpaceNoticesFn>,
    notifier: Option<Arc<dyn NotifierPort>>,
    announced: Option<Arc<dyn AnnouncedStorePort>>,
    telegram_sends: Option<Arc<TelegramSendTracker>>,
    /// While a batch is in flight: the largest file total it reached (the drained snapshot may no longer count it).
    reporting: Mutex<Option<i64>>,
    spaces: SpaceAccess,
}

impl ActivityService {
    pub fn new(
        source: Arc<dyn ActivitySourcePort>,
        policy: Arc<dyn BackupPolicyRepositoryPort>,
        clock: Arc<dyn ClockPort>,
        options: ActivityServiceOptions,
    ) -> Self {
        Self {
            source,
            policy,
            clock,
            downloads: options.downloads,
            sync_status: options.sync_status,
            vault_status: options.vault_status,
            space_notices: options.space_notices,
            notifier: options.notifier,
            announced: options.announced,
            telegram_sends: options.telegram_sends,
            reporting: Mutex::new(None),
            spaces: SpaceAccess::default(),
        }
    }

    /// Default: only the personal space.
    pub fn with_spaces(mut self, spaces: SpaceAccess) -> Self {
        self.spaces = spaces;
        self
    }

    pub async fn current(&self) -> Result<Activity, DomainError> {
        Ok(self.observe(None).await?.0)
    }

    /// The activity of one space, or of everything (`all`, the default).
    pub async fn current_for(&self, space: Option<&str>) -> Result<Activity, DomainError> {
        let asked = space
            .map(str::trim)
            .filter(|space| !space.is_empty())
            .unwrap_or(ALL_SPACES);
        let scope = self.spaces.scope(Some(asked), true).await?;
        let one = (asked != ALL_SPACES).then(|| scope.id());
        Ok(self.observe(one).await?.0)
    }

    /// The activity now, and whether it says everything about shared spaces (`false`: that could not be read).
    async fn observe(&self, space: Option<&str>) -> Result<(Activity, bool), DomainError> {
        let now = self.clock.now();
        let snapshot = self.source.snapshot(now, space).await?;
        let policy = self.policy.get().await?;
        // Downloads, the sync state and the recovery kit are about the personal vault and this device.
        let personal = space.is_none_or(|space_id| space_id == PERSONAL_SPACE_ID);
        let downloads = self
            .downloads
            .as_ref()
            .filter(|_| personal)
            .map(|stats| stats.snapshot())
            .unwrap_or_default();
        let sync = optional(self.sync_status.as_ref().filter(|_| personal)).await;
        let vault = optional(self.vault_status.as_ref().filter(|_| personal)).await;
        let spaces = match space {
            Some(PERSONAL_SPACE_ID) => Some(Vec::new()),
            _ => optional(self.space_notices.as_ref()).await,
        };
        let telegram_sends = self
            .telegram_sends
            .as_ref()
            .filter(|_| personal)
            .map(|tracker| tracker.snapshot())
            .unwrap_or_default();
        let complete = self.space_notices.is_none() || spaces.is_some();
        let mut spaces = spaces.unwrap_or_default();
        if let Some(space_id) = space {
            spaces.retain(|notice| notice.space_id() == Some(space_id));
        }
        let activity = build_activity(&ActivityInputs {
            snapshot,
            policy,
            downloads,
            sync,
            vault,
            spaces,
            telegram_sends,
            now: Some(now),
        });
        Ok((activity, complete))
    }

    /// Emits `transfer_progress` for the whole backup (files reach Telegram, not just get prepared), and
    /// `transfer_finished` once the batch drains. The host's ongoing notification shows these numbers.
    pub async fn report_progress(&self) -> Result<(), DomainError> {
        let Some(notifier) = &self.notifier else {
            return Ok(());
        };
        let snapshot = self.source.snapshot(self.clock.now(), None).await?;
        let paused = self.policy.get().await?.effective_paused();
        let stats = upload_stats(&snapshot);
        if stats.files_total > stats.files_done {
            notifier.emit(transfer_progress(
                "backup",
                stats.files_done,
                stats.files_total,
                TransferProgressOptions {
                    bytes_done: stats.bytes_done,
                    bytes_total: stats.bytes_total,
                    paused,
                },
            ));
            let mut reporting = self.reporting.lock();
            *reporting = Some(reporting.unwrap_or(0).max(stats.files_total));
        } else {
            let batch = self.reporting.lock().take();
            if let Some(batch) = batch {
                notifier.emit(transfer_finished("backup", stats.files_done.max(batch), 0));
            }
        }
        Ok(())
    }

    /// Emits `attention {code, count}` per kind for attention items not announced before; returns how many items
    /// were new. Ids are kept in `sync_state`, so each item notifies once even across background runs.
    pub async fn announce(&self) -> Result<i64, DomainError> {
        let (Some(notifier), Some(announced)) = (&self.notifier, &self.announced) else {
            return Ok(0);
        };
        let (activity, spaces_complete) = self.observe(None).await?;
        let skipped = unannounced_kinds();
        let current: Vec<&AttentionItem> = activity
            .attention
            .iter()
            .filter(|item| !skipped.contains(&item.kind))
            .collect();
        let stored = announced
            .get_value(ANNOUNCED_KEY)
            .await?
            .unwrap_or_else(|| "[]".to_string());
        let known: HashSet<String> = match serde_json::from_str::<Value>(&stored) {
            Ok(Value::Array(items)) => items
                .into_iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect(),
            _ => HashSet::new(),
        };
        let fresh: Vec<&&AttentionItem> = current.iter().filter(|item| !known.contains(&item.id)).collect();
        // Insertion order of the kinds.
        let mut counts: Vec<(String, i64)> = Vec::new();
        for item in &fresh {
            let code = item.kind.as_str().to_string();
            match counts.iter_mut().find(|(existing, _)| *existing == code) {
                Some((_, count)) => *count += 1,
                None => counts.push((code, 1)),
            }
        }
        for (code, count) in &counts {
            notifier.emit(attention(code, *count));
        }
        // What could not be read is not gone: forgetting it would announce it again.
        let unread = known
            .iter()
            .filter(|id| !spaces_complete && id.starts_with(SPACE_ID_PREFIX))
            .cloned();
        let ids: Vec<String> = current
            .iter()
            .map(|item| item.id.clone())
            .chain(unread)
            .collect::<BTreeSet<String>>()
            .into_iter()
            .take(MAX_ANNOUNCED_IDS)
            .collect();
        let id_set: HashSet<String> = ids.iter().cloned().collect();
        if !fresh.is_empty() || id_set != known {
            let encoded = serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_string());
            announced.set_value(ANNOUNCED_KEY, &encoded).await?;
        }
        Ok(fresh.len() as i64)
    }
}

pub fn build_activity(inputs: &ActivityInputs) -> Activity {
    let snapshot = &inputs.snapshot;
    let paused = inputs.policy.effective_paused();
    let mut uploads = upload_stats(snapshot);
    uploads.wait_seconds = upload_wait_seconds(inputs);
    let attention = attention_items(inputs);
    // Work that cannot move right now: say so instead of "uploading" (a stopped worker uploads nothing).
    let stalled = attention
        .iter()
        .any(|item| matches!(item.kind, AttentionKind::FloodWait | AttentionKind::WorkerFailed));
    let sync_state = inputs
        .sync
        .as_ref()
        .map(|sync| sync.state.clone())
        .unwrap_or(SyncState::Disabled);
    let remote_work = snapshot.uploads_running + snapshot.uploads_queued + snapshot.derived_pending;
    let backup_work = if paused { 0 } else { snapshot.backup_pending_files };
    let sending = inputs
        .telegram_sends
        .iter()
        .any(|send| send.state != TelegramSendState::Failed);

    let summary = if sync_state == SyncState::Offline {
        ActivitySummary::Offline
    } else if stalled {
        ActivitySummary::Attention
    } else if remote_work != 0 || backup_work != 0 || sending {
        ActivitySummary::Uploading
    } else if inputs.downloads.active != 0 {
        ActivitySummary::Downloading
    } else if matches!(sync_state, SyncState::Syncing | SyncState::Bootstrapping) {
        ActivitySummary::Syncing
    } else if paused {
        ActivitySummary::Paused
    } else if attention.iter().any(|item| !is_news(item.kind)) {
        ActivitySummary::Attention
    } else {
        ActivitySummary::UpToDate
    };
    let paused_on_battery = summary == ActivitySummary::Paused
        && !inputs.policy.paused
        && inputs.policy.pause_on_battery
        && inputs.policy.on_battery;
    Activity {
        summary,
        uploads,
        downloads: inputs.downloads.clone(),
        attention,
        paused_on_battery,
        telegram_sends: inputs.telegram_sends.clone(),
    }
}

/// News that asks nothing of the person: they go away by themselves.
fn is_news(kind: AttentionKind) -> bool {
    matches!(
        kind,
        AttentionKind::SpaceJoined | AttentionKind::SpaceMemberJoined | AttentionKind::SpaceBulkTrash
    )
}

/// (files uploaded, files in the batch): finished uploads plus running, queued and not-yet-prepared ones.
pub fn transfer_files(snapshot: &ActivitySnapshot) -> (i64, i64) {
    let done = snapshot.upload_files_completed.max(0);
    (
        done,
        done + snapshot.uploads_running + snapshot.uploads_queued + snapshot.backup_pending_files,
    )
}

fn upload_stats(snapshot: &ActivitySnapshot) -> TransferStats {
    let completed = snapshot.upload_bytes_completed.max(0);
    let pending_total = snapshot.upload_bytes_total + snapshot.backup_pending_bytes;
    let bytes_total = pending_total + completed;
    let bytes_done = completed + snapshot.upload_bytes_done.min(pending_total);
    let remaining = bytes_total - bytes_done;
    let mut eta = None;
    if remaining > 0 && snapshot.recent_uploaded_bytes > 0 {
        let window = snapshot.recent_window_seconds.max(MIN_THROUGHPUT_WINDOW_SECONDS);
        let rate = snapshot.recent_uploaded_bytes as f64 / window;
        if rate > 0.0 {
            eta = Some((remaining as f64 / rate).ceil() as i64);
        }
    }
    let (files_done, files_total) = transfer_files(snapshot);
    TransferStats {
        active: snapshot.uploads_running,
        queued: snapshot.uploads_queued + snapshot.backup_pending_files,
        bytes_total,
        bytes_done,
        eta_seconds: eta,
        files_done,
        files_total,
        bytes_per_second: snapshot.upload_bytes_per_second,
        seconds_since_progress: snapshot.upload_seconds_since_progress,
        current_bytes_done: snapshot.current_upload.map(|(done, _)| done),
        current_bytes_total: snapshot.current_upload.map(|(_, total)| total),
        wait_seconds: None,
    }
}

fn ceil_div(value: i64, divisor: i64) -> i64 {
    // `ceil(value / divisor)` for a positive divisor.
    (value as f64 / divisor as f64).ceil() as i64
}

fn attention_items(inputs: &ActivityInputs) -> Vec<AttentionItem> {
    let snapshot = &inputs.snapshot;
    let limit = MAX_ATTENTION_PER_KIND as usize;
    let mut items: Vec<AttentionItem> = Vec::new();
    if let (Some(failed_at), Some(now)) = (snapshot.worker_failed_at, inputs.now) {
        if now - failed_at <= worker_failure_attention() {
            // Uploads, backup and sync all stop with the worker; without this item the UI only says "preparing".
            items.push(item(
                "worker_failed",
                AttentionKind::WorkerFailed,
                AttentionAction::None,
                vec![("error", snapshot.worker_error.clone().map(Value::from))],
            ));
        }
    }
    if let Some(wait_seconds) = flood_wait_seconds(inputs) {
        if wait_seconds > FLOOD_WAIT_ATTENTION_SECONDS {
            items.push(item(
                "flood_wait",
                AttentionKind::FloodWait,
                AttentionAction::None,
                vec![
                    ("retry_after_seconds", Some(Value::from(wait_seconds))),
                    ("retry_after_minutes", Some(Value::from(ceil_div(wait_seconds, 60)))),
                ],
            ));
        }
    }
    if let Some(sync) = &inputs.sync {
        if sync.state == SyncState::Error {
            items.push(item(
                "sync_error",
                AttentionKind::SyncError,
                AttentionAction::Retry,
                vec![("code", sync.error_code.clone().map(Value::from))],
            ));
        }
        if let Some(skew_ms) = sync.clock_skew_ms {
            // Retrying cannot help: the person fixes the device clock (automatic date and time).
            let skew_seconds = skew_ms.abs() / 1000;
            items.push(item(
                "clock_skew",
                AttentionKind::ClockSkew,
                AttentionAction::None,
                vec![
                    (
                        "direction",
                        Some(Value::from(if skew_ms > 0 { "ahead" } else { "behind" })),
                    ),
                    ("skew_seconds", Some(Value::from(skew_seconds))),
                    ("skew_minutes", Some(Value::from(ceil_div(skew_seconds, 60)))),
                ],
            ));
        }
    }
    for failed in snapshot.failed_uploads.iter().take(limit) {
        items.push(item(
            &format!("upload_failed:{}", failed.job_id),
            AttentionKind::UploadFailed,
            AttentionAction::Retry,
            vec![
                ("job_id", Some(Value::from(failed.job_id.clone()))),
                ("asset_id", failed.asset_id.clone().map(Value::from)),
            ],
        ));
    }
    for failed_source in snapshot.failed_backups.iter().take(limit) {
        items.push(item(
            &format!("backup_failed:{}", failed_source.source_id),
            AttentionKind::UploadFailed,
            AttentionAction::Retry,
            vec![
                ("job_id", Some(Value::from(failed_source.job_id.clone()))),
                ("source_id", Some(Value::from(failed_source.source_id.clone()))),
                ("label", Some(Value::from(failed_source.label.clone()))),
                ("count", Some(Value::from(failed_source.failed_files))),
            ],
        ));
    }
    if let Some(vault) = &inputs.vault {
        if vault.state == VaultState::Ready && !vault.recovery_kit_saved {
            // `stale`: the kit wraps an older key epoch ("genera un nuevo kit").
            let reason = if vault.recovery_kit_stale {
                Some(Value::from("stale"))
            } else {
                None
            };
            items.push(item(
                "recovery_kit",
                AttentionKind::RecoveryKit,
                AttentionAction::SaveRecoveryKit,
                vec![("reason", reason)],
            ));
        }
        if vault.reason.as_deref() == Some(DEVICE_REMOVED_REASON) {
            items.push(item(
                "device_removed",
                AttentionKind::DeviceRemoved,
                AttentionAction::OpenSettings,
                vec![],
            ));
        }
    }
    // "Se añadió «name» a tu nube": a device can only appear here through another device's sync data.
    for device in snapshot.new_devices.iter().take(limit) {
        items.push(item(
            &format!("new_device:{}", device.device_id),
            AttentionKind::NewDevice,
            AttentionAction::OpenDevices,
            vec![
                ("device_id", Some(Value::from(device.device_id.clone()))),
                ("name", Some(Value::from(device.name.clone()))),
                (
                    "first_seen_at",
                    device.first_seen_at.map(|at| Value::from(format_timestamp(at))),
                ),
            ],
        ));
    }
    for inbox in snapshot.failed_inbox.iter().take(limit) {
        items.push(item(
            &format!("inbox_failed:{}", inbox.message_id),
            AttentionKind::InboxFailed,
            AttentionAction::None,
            vec![
                ("message_id", Some(Value::from(inbox.message_id))),
                ("code", inbox.error_code.clone().map(Value::from)),
            ],
        ));
    }
    for failed_import in snapshot.failed_imports.iter().take(limit) {
        items.push(item(
            &format!("import_failed:{}", failed_import.import_id),
            AttentionKind::ImportFailed,
            AttentionAction::Dismiss,
            vec![
                ("import_id", Some(Value::from(failed_import.import_id.clone()))),
                ("count", Some(Value::from(failed_import.failed_items))),
                ("code", failed_import.error_code.clone().map(Value::from)),
            ],
        ));
    }
    for notice in &inputs.spaces {
        let params = notice
            .params
            .iter()
            .map(|(key, value)| (*key, Some(value.clone())))
            .collect();
        items.push(item(&notice.id, notice.kind, notice.action, params));
    }
    items
}

/// Seconds left of a Telegram wait holding the uploads back (any length, unlike the `flood_wait` attention item).
fn upload_wait_seconds(inputs: &ActivityInputs) -> Option<i64> {
    let snapshot = &inputs.snapshot;
    if snapshot.uploads_running + snapshot.uploads_queued + snapshot.derived_pending == 0 {
        return None;
    }
    remaining_seconds(
        inputs.now?,
        [snapshot.flood_wait_until, snapshot.telegram_flood_wait_until],
    )
}

fn remaining_seconds(now: DateTime<Utc>, candidates: impl IntoIterator<Item = Option<DateTime<Utc>>>) -> Option<i64> {
    candidates
        .into_iter()
        .flatten()
        .map(|until| {
            let millis = (until - now).num_milliseconds();
            (millis as f64 / 1000.0).ceil() as i64
        })
        .filter(|value| *value > 0)
        .max()
}

fn flood_wait_seconds(inputs: &ActivityInputs) -> Option<i64> {
    let now = inputs.now?;
    // Every source of a wait collapses into one `flood_wait` item showing the longest remaining wait.
    let mut candidates = vec![
        inputs.snapshot.flood_wait_until,
        inputs.snapshot.telegram_flood_wait_until,
    ];
    if let Some(sync) = &inputs.sync {
        if sync.state == SyncState::Waiting {
            candidates.push(sync.waiting_until);
        }
    }
    remaining_seconds(now, candidates)
}

fn item(
    item_id: &str,
    kind: AttentionKind,
    action: AttentionAction,
    params: Vec<(&str, Option<Value>)>,
) -> AttentionItem {
    let params: Map<String, Value> = params
        .into_iter()
        .filter_map(|(key, value)| value.map(|value| (key.to_string(), value)))
        .collect();
    AttentionItem {
        id: item_id.to_string(),
        title_key: format!("activity.attention.{}", kind.as_str()),
        kind,
        action,
        params,
    }
}

async fn optional<T>(
    provider: Option<&Arc<dyn Fn() -> BoxFuture<'static, Result<Option<T>, DomainError>> + Send + Sync>>,
) -> Option<T> {
    let provider = provider?;
    match provider().await {
        Ok(value) => value,
        Err(error) => {
            // Status providers of other features must never break the activity panel.
            tracing::debug!("Activity status provider unavailable: {}", error.code);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spaces::access::test_support::open_spaces;
    use bento_ports::activity::{FailedBackupSource, FailedImport, FailedInboxItem, FailedUpload, NewDevice};
    use bento_ports::device::NotifierEvent;
    use chrono::TimeZone;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap()
    }

    fn sync(state: SyncState) -> SyncStatus {
        SyncStatus {
            state,
            pending_ops: 0,
            last_push_at: None,
            last_pull_at: None,
            bootstrap: None,
            waiting_until: None,
            error_code: None,
            clock_skew_ms: None,
        }
    }

    fn vault(state: VaultState) -> VaultStatus {
        VaultStatus::new(state)
    }

    struct Build {
        snapshot: ActivitySnapshot,
        policy: BackupPolicy,
        downloads: TransferStats,
        sync: Option<SyncStatus>,
        vault: Option<VaultStatus>,
        spaces: Vec<SpaceNotice>,
        telegram_sends: Vec<TelegramSend>,
    }

    impl Default for Build {
        fn default() -> Self {
            Self {
                snapshot: ActivitySnapshot::default(),
                policy: BackupPolicy::default(),
                downloads: TransferStats::default(),
                sync: None,
                vault: None,
                spaces: Vec::new(),
                telegram_sends: Vec::new(),
            }
        }
    }

    fn activity(build: Build) -> Activity {
        build_activity(&ActivityInputs {
            snapshot: build.snapshot,
            policy: build.policy,
            downloads: build.downloads,
            sync: build.sync,
            vault: build.vault,
            spaces: build.spaces,
            telegram_sends: build.telegram_sends,
            now: Some(now()),
        })
    }

    #[test]
    fn a_file_going_to_telegram_counts_as_uploading_until_it_fails() {
        let send = |state| TelegramSend {
            id: "send_1".into(),
            asset_id: "asset_1".into(),
            filename: "paseo.mov".into(),
            state,
            bytes_done: 10,
            bytes_total: 100,
            error_code: None,
        };
        let sending = activity(Build {
            telegram_sends: vec![send(TelegramSendState::Sending)],
            ..Build::default()
        });
        assert_eq!(sending.summary, ActivitySummary::Uploading);
        assert_eq!(sending.telegram_sends.len(), 1);
        let failed = activity(Build {
            telegram_sends: vec![send(TelegramSendState::Failed)],
            ..Build::default()
        });
        assert_eq!(failed.summary, ActivitySummary::UpToDate);
        assert_eq!(failed.telegram_sends[0].state, TelegramSendState::Failed);
    }

    fn of(snapshot: ActivitySnapshot) -> Activity {
        activity(Build {
            snapshot,
            ..Build::default()
        })
    }

    fn params(item: &AttentionItem) -> Value {
        Value::Object(item.params.clone())
    }

    #[test]
    fn idle_library_is_up_to_date() {
        let result = activity(Build {
            sync: Some(sync(SyncState::Idle)),
            vault: Some(VaultStatus {
                recovery_kit_saved: true,
                ..vault(VaultState::Ready)
            }),
            ..Build::default()
        });
        assert_eq!(result.summary.as_str(), "up_to_date");
        assert_eq!(result.uploads, TransferStats::default());
        assert!(result.attention.is_empty());
    }

    #[test]
    fn uploads_report_progress_and_eta_from_recent_throughput() {
        let result = of(ActivitySnapshot {
            uploads_running: 1,
            uploads_queued: 11,
            upload_bytes_total: 1000,
            upload_bytes_done: 400,
            backup_pending_files: 3,
            backup_pending_bytes: 200,
            recent_uploaded_bytes: 600,
            recent_window_seconds: 60.0,
            ..ActivitySnapshot::default()
        });
        assert_eq!(result.summary.as_str(), "uploading");
        assert_eq!(
            result.uploads,
            TransferStats {
                active: 1,
                queued: 14,
                bytes_total: 1200,
                bytes_done: 400,
                eta_seconds: Some(80),
                files_done: 0,
                files_total: 15,
                bytes_per_second: None,
                ..TransferStats::default()
            }
        );
    }

    #[test]
    fn uploads_report_the_current_file_stall_age_and_any_telegram_wait() {
        let result = of(ActivitySnapshot {
            uploads_running: 1,
            uploads_queued: 2,
            upload_bytes_total: 1000,
            upload_seconds_since_progress: Some(42),
            current_upload: Some((300, 800)),
            flood_wait_until: Some(now() + Duration::seconds(30)),
            telegram_flood_wait_until: Some(now() + Duration::seconds(10)),
            ..ActivitySnapshot::default()
        });
        assert_eq!(result.uploads.seconds_since_progress, Some(42));
        assert_eq!(
            (result.uploads.current_bytes_done, result.uploads.current_bytes_total),
            (Some(300), Some(800))
        );
        // A 30 s wait is below the attention threshold but still explains why nothing moves.
        assert_eq!(result.uploads.wait_seconds, Some(30));
        let idle = of(ActivitySnapshot {
            flood_wait_until: Some(now() + Duration::seconds(30)),
            ..ActivitySnapshot::default()
        });
        assert_eq!(idle.uploads.wait_seconds, None);
    }

    #[test]
    fn pause_only_stops_folder_backup() {
        let paused = BackupPolicy {
            paused: true,
            ..BackupPolicy::default()
        };
        let result = activity(Build {
            snapshot: ActivitySnapshot {
                backup_pending_files: 5,
                ..ActivitySnapshot::default()
            },
            policy: paused.clone(),
            ..Build::default()
        });
        assert_eq!(result.summary.as_str(), "paused");
        assert!(!result.paused_on_battery, "paused by the person");
        let result = activity(Build {
            snapshot: ActivitySnapshot {
                uploads_queued: 1,
                ..ActivitySnapshot::default()
            },
            policy: paused,
            ..Build::default()
        });
        assert_eq!(result.summary.as_str(), "uploading");
        let on_battery = BackupPolicy {
            pause_on_battery: true,
            on_battery: true,
            ..BackupPolicy::default()
        };
        let result = activity(Build {
            policy: on_battery,
            ..Build::default()
        });
        assert_eq!(result.summary.as_str(), "paused");
        assert!(
            result.paused_on_battery,
            "paused by the battery rule, not by the person"
        );
    }

    #[test]
    fn offline_downloads_and_sync_states() {
        let result = activity(Build {
            snapshot: ActivitySnapshot {
                uploads_queued: 2,
                ..ActivitySnapshot::default()
            },
            sync: Some(sync(SyncState::Offline)),
            ..Build::default()
        });
        assert_eq!(result.summary.as_str(), "offline");
        let downloads = TransferStats {
            active: 1,
            bytes_total: 10,
            bytes_done: 5,
            ..TransferStats::default()
        };
        assert_eq!(
            activity(Build {
                downloads,
                ..Build::default()
            })
            .summary
            .as_str(),
            "downloading"
        );
        let result = activity(Build {
            sync: Some(sync(SyncState::Bootstrapping)),
            ..Build::default()
        });
        assert_eq!(result.summary.as_str(), "syncing");
    }

    #[test]
    fn attention_items_use_i18n_keys_and_actionable_params() {
        let snapshot = ActivitySnapshot {
            flood_wait_until: Some(now() + Duration::minutes(4)),
            failed_uploads: vec![FailedUpload {
                job_id: "job_1".into(),
                asset_id: Some("asset_1".into()),
                error: Some("boom".into()),
            }],
            failed_backups: vec![FailedBackupSource {
                job_id: "job_2".into(),
                source_id: "bsrc_1".into(),
                label: "Fotos".into(),
                failed_files: 3,
            }],
            failed_inbox: vec![FailedInboxItem {
                message_id: 42,
                error_code: Some("unsupported".into()),
            }],
            ..ActivitySnapshot::default()
        };
        let result = activity(Build {
            snapshot,
            sync: Some(SyncStatus {
                error_code: Some("sync_integrity".into()),
                ..sync(SyncState::Error)
            }),
            vault: Some(VaultStatus {
                recovery_kit_saved: false,
                ..vault(VaultState::Ready)
            }),
            ..Build::default()
        });
        assert_eq!(result.summary.as_str(), "attention");
        let items: BTreeMap<String, AttentionItem> = result
            .attention
            .iter()
            .map(|item| (item.id.clone(), item.clone()))
            .collect();
        let ids: BTreeSet<&str> = items.keys().map(String::as_str).collect();
        assert_eq!(
            ids,
            [
                "flood_wait",
                "sync_error",
                "upload_failed:job_1",
                "backup_failed:bsrc_1",
                "recovery_kit",
                "inbox_failed:42"
            ]
            .into_iter()
            .collect()
        );
        for item in &result.attention {
            assert_eq!(item.title_key, format!("activity.attention.{}", item.kind.as_str()));
        }
        assert_eq!(
            params(&items["flood_wait"]),
            json!({"retry_after_seconds": 240, "retry_after_minutes": 4})
        );
        assert_eq!(
            params(&items["upload_failed:job_1"]),
            json!({"job_id": "job_1", "asset_id": "asset_1"})
        );
        assert_eq!(items["upload_failed:job_1"].action.as_str(), "retry");
        assert_eq!(
            params(&items["backup_failed:bsrc_1"]),
            json!({"job_id": "job_2", "source_id": "bsrc_1", "label": "Fotos", "count": 3})
        );
        assert_eq!(items["recovery_kit"].action.as_str(), "save_recovery_kit");
        assert_eq!(params(&items["sync_error"]), json!({"code": "sync_integrity"}));
        assert_eq!(items["sync_error"].action.as_str(), "retry");
        assert_eq!(
            params(&items["inbox_failed:42"]),
            json!({"message_id": 42, "code": "unsupported"})
        );
    }

    #[test]
    fn short_flood_waits_and_sync_waits() {
        let short = of(ActivitySnapshot {
            flood_wait_until: Some(now() + Duration::seconds(30)),
            ..ActivitySnapshot::default()
        });
        assert!(short.attention.is_empty());
        let waiting = activity(Build {
            sync: Some(SyncStatus {
                waiting_until: Some(now() + Duration::minutes(10)),
                ..sync(SyncState::Waiting)
            }),
            ..Build::default()
        });
        let waits: Vec<Value> = waiting
            .attention
            .iter()
            .map(|item| item.params["retry_after_seconds"].clone())
            .collect();
        assert_eq!(waits, vec![json!(600)]);
        assert_eq!(waiting.summary.as_str(), "attention");
    }

    #[test]
    fn telegram_client_flood_waits_join_the_single_flood_wait_item() {
        let long_wait = of(ActivitySnapshot {
            telegram_flood_wait_until: Some(now() + Duration::seconds(150)),
            ..ActivitySnapshot::default()
        });
        assert_eq!(long_wait.attention.len(), 1);
        let item = &long_wait.attention[0];
        assert_eq!((item.id.as_str(), item.kind.as_str()), ("flood_wait", "flood_wait"));
        assert_eq!(
            params(item),
            json!({"retry_after_seconds": 150, "retry_after_minutes": 3})
        );
        assert_eq!(long_wait.summary.as_str(), "attention");

        let at_limit = of(ActivitySnapshot {
            telegram_flood_wait_until: Some(now() + Duration::seconds(60)),
            ..ActivitySnapshot::default()
        });
        assert!(at_limit.attention.is_empty());
        let past = of(ActivitySnapshot {
            telegram_flood_wait_until: Some(now() - Duration::minutes(5)),
            ..ActivitySnapshot::default()
        });
        assert!(past.attention.is_empty());

        let everywhere = activity(Build {
            snapshot: ActivitySnapshot {
                flood_wait_until: Some(now() + Duration::minutes(4)),
                telegram_flood_wait_until: Some(now() + Duration::minutes(9)),
                ..ActivitySnapshot::default()
            },
            sync: Some(SyncStatus {
                waiting_until: Some(now() + Duration::minutes(2)),
                ..sync(SyncState::Waiting)
            }),
            ..Build::default()
        });
        let deduped: Vec<&AttentionItem> = everywhere
            .attention
            .iter()
            .filter(|item| item.kind.as_str() == "flood_wait")
            .collect();
        assert_eq!(deduped.len(), 1);
        assert_eq!(
            params(deduped[0]),
            json!({"retry_after_seconds": 540, "retry_after_minutes": 9})
        );
    }

    #[test]
    fn recovery_kit_reminder_only_for_ready_vaults() {
        assert!(
            activity(Build {
                vault: Some(vault(VaultState::Locked)),
                ..Build::default()
            })
            .attention
            .is_empty()
        );
        assert!(
            activity(Build {
                vault: Some(vault(VaultState::LocalOnly)),
                ..Build::default()
            })
            .attention
            .is_empty()
        );
        let reminder = activity(Build {
            vault: Some(vault(VaultState::Ready)),
            ..Build::default()
        });
        let kinds: Vec<&str> = reminder.attention.iter().map(|item| item.kind.as_str()).collect();
        assert_eq!(kinds, vec!["recovery_kit"]);
        assert_eq!(reminder.summary.as_str(), "attention");
    }

    #[test]
    fn devices_first_seen_through_sync_ask_for_a_review() {
        let result = activity(Build {
            snapshot: ActivitySnapshot {
                new_devices: vec![NewDevice {
                    device_id: "dev_x".into(),
                    name: "Tablet".into(),
                    first_seen_at: Some(now()),
                    introduced_by: Some("dev_a".into()),
                }],
                ..ActivitySnapshot::default()
            },
            vault: Some(VaultStatus {
                recovery_kit_saved: true,
                ..vault(VaultState::Ready)
            }),
            ..Build::default()
        });
        assert_eq!(result.attention.len(), 1);
        let item = &result.attention[0];
        assert_eq!(
            (item.id.as_str(), item.kind.as_str(), item.action.as_str()),
            ("new_device:dev_x", "new_device", "open_devices")
        );
        assert_eq!(item.title_key, "activity.attention.new_device");
        assert_eq!(
            params(item),
            json!({"device_id": "dev_x", "name": "Tablet", "first_seen_at": "2026-03-01T12:00:00+00:00"})
        );
        assert_eq!(result.summary.as_str(), "attention");
    }

    #[test]
    fn a_removed_device_and_a_stale_kit_are_attention_items() {
        let removed = activity(Build {
            vault: Some(VaultStatus {
                reason: Some(DEVICE_REMOVED_REASON.to_string()),
                ..vault(VaultState::Locked)
            }),
            ..Build::default()
        });
        assert_eq!(removed.attention.len(), 1);
        let item = &removed.attention[0];
        assert_eq!(
            (item.id.as_str(), item.title_key.as_str(), item.action.as_str()),
            ("device_removed", "activity.attention.device_removed", "open_settings")
        );

        let stale = activity(Build {
            vault: Some(VaultStatus {
                recovery_kit_saved: false,
                recovery_kit_stale: true,
                ..vault(VaultState::Ready)
            }),
            ..Build::default()
        });
        assert_eq!(stale.attention.len(), 1);
        assert_eq!(stale.attention[0].kind.as_str(), "recovery_kit");
        assert_eq!(params(&stale.attention[0]), json!({"reason": "stale"}));
        let unsaved = activity(Build {
            vault: Some(vault(VaultState::Ready)),
            ..Build::default()
        });
        assert_eq!(params(&unsaved.attention[0]), json!({}));
    }

    #[test]
    fn a_skewed_clock_is_an_attention_item_without_a_retry() {
        let ahead = activity(Build {
            sync: Some(SyncStatus {
                error_code: Some("clock_skew".into()),
                clock_skew_ms: Some(3_599_000),
                ..sync(SyncState::Idle)
            }),
            ..Build::default()
        });
        assert_eq!(ahead.attention.len(), 1);
        let item = &ahead.attention[0];
        assert_eq!(
            (
                item.id.as_str(),
                item.kind.as_str(),
                item.title_key.as_str(),
                item.action.as_str()
            ),
            ("clock_skew", "clock_skew", "activity.attention.clock_skew", "none")
        );
        assert_eq!(
            params(item),
            json!({"direction": "ahead", "skew_seconds": 3599, "skew_minutes": 60})
        );
        assert_eq!(ahead.summary.as_str(), "attention");

        let behind = activity(Build {
            sync: Some(SyncStatus {
                error_code: Some("clock_skew".into()),
                clock_skew_ms: Some(-400_000),
                ..sync(SyncState::Idle)
            }),
            ..Build::default()
        });
        assert_eq!(
            params(&behind.attention[0]),
            json!({"direction": "behind", "skew_seconds": 400, "skew_minutes": 7})
        );
    }

    #[test]
    fn finished_uploads_of_the_batch_count_toward_done_and_total() {
        // 2.5 GB already uploaded in this batch, 40 MB of the file in flight, 24.5 GB still to go.
        let uploads = of(ActivitySnapshot {
            uploads_running: 1,
            uploads_queued: 2000,
            upload_bytes_total: 24_000,
            upload_bytes_done: 40,
            upload_bytes_completed: 2_500,
            backup_pending_bytes: 500,
            ..ActivitySnapshot::default()
        })
        .uploads;
        assert_eq!((uploads.bytes_done, uploads.bytes_total), (2_540, 27_000));
    }

    #[test]
    fn uploads_expose_files_uploaded_out_of_the_batch() {
        // 120 originals already on Telegram, 1 uploading, 30 queued, 49 still being prepared locally.
        let result = of(ActivitySnapshot {
            uploads_running: 1,
            uploads_queued: 30,
            upload_files_completed: 120,
            backup_pending_files: 49,
            ..ActivitySnapshot::default()
        });
        assert_eq!((result.uploads.files_done, result.uploads.files_total), (120, 200));
        assert_eq!((result.downloads.files_done, result.downloads.files_total), (0, 0));
    }

    #[test]
    fn a_crashing_worker_is_attention_not_uploading() {
        let result = of(ActivitySnapshot {
            backup_pending_files: 2_000,
            worker_failed_at: Some(now() - Duration::minutes(1)),
            worker_error: Some("FileNotFoundError".into()),
            ..ActivitySnapshot::default()
        });
        assert_eq!(result.summary.as_str(), "attention");
        let item = result
            .attention
            .iter()
            .find(|item| item.kind.as_str() == "worker_failed")
            .unwrap();
        assert_eq!(params(item), json!({"error": "FileNotFoundError"}));
        assert_eq!(item.action.as_str(), "none");
        let stale = of(ActivitySnapshot {
            backup_pending_files: 2_000,
            worker_failed_at: Some(now() - Duration::hours(1)),
            ..ActivitySnapshot::default()
        });
        assert_eq!(stale.summary.as_str(), "uploading");
    }

    // ActivityService: announcements and transfer progress

    struct Source(Mutex<ActivitySnapshot>);

    impl Source {
        fn new(snapshot: ActivitySnapshot) -> Arc<Self> {
            Arc::new(Self(Mutex::new(snapshot)))
        }

        fn set(&self, snapshot: ActivitySnapshot) {
            *self.0.lock() = snapshot;
        }
    }

    #[async_trait]
    impl ActivitySourcePort for Source {
        async fn snapshot(&self, _now: DateTime<Utc>, _space: Option<&str>) -> Result<ActivitySnapshot, DomainError> {
            Ok(self.0.lock().clone())
        }
    }

    struct Policy;

    #[async_trait]
    impl BackupPolicyRepositoryPort for Policy {
        async fn get(&self) -> Result<BackupPolicy, DomainError> {
            Ok(BackupPolicy::default())
        }

        async fn save(&self, _policy: &BackupPolicy) -> Result<(), DomainError> {
            Ok(())
        }
    }

    struct Clock;

    impl ClockPort for Clock {
        fn now(&self) -> DateTime<Utc> {
            now()
        }
    }

    #[derive(Default)]
    struct Store(Mutex<std::collections::HashMap<String, String>>);

    #[async_trait]
    impl AnnouncedStorePort for Store {
        async fn get_value(&self, key: &str) -> Result<Option<String>, DomainError> {
            Ok(self.0.lock().get(key).cloned())
        }

        async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError> {
            self.0.lock().insert(key.to_string(), value.to_string());
            Ok(())
        }
    }

    #[derive(Default)]
    struct Notifier(Mutex<Vec<NotifierEvent>>);

    impl NotifierPort for Notifier {
        fn emit(&self, event: NotifierEvent) {
            self.0.lock().push(event);
        }
    }

    fn service(source: &Arc<Source>, notifier: &Arc<Notifier>, store: Option<&Arc<Store>>) -> ActivityService {
        ActivityService::new(
            source.clone(),
            Arc::new(Policy),
            Arc::new(Clock),
            ActivityServiceOptions {
                notifier: Some(notifier.clone()),
                announced: store.map(|store| store.clone() as Arc<dyn AnnouncedStorePort>),
                ..ActivityServiceOptions::default()
            },
        )
    }

    fn failed_upload(job: &str, asset: &str) -> FailedUpload {
        FailedUpload {
            job_id: job.into(),
            asset_id: Some(asset.into()),
            error: None,
        }
    }

    #[tokio::test]
    async fn new_items_notify_once_per_kind_and_survive_a_new_service() {
        let source = Source::new(ActivitySnapshot {
            failed_uploads: vec![failed_upload("job_1", "asset_1"), failed_upload("job_2", "asset_2")],
            failed_imports: vec![FailedImport {
                import_id: "imp_1".into(),
                failed_items: 2,
                error_code: Some("import_interrupted".into()),
            }],
            // Has its own `new_device` event.
            new_devices: vec![NewDevice {
                device_id: "dev_x".into(),
                name: "Tablet".into(),
                first_seen_at: None,
                introduced_by: Some("dev_y".into()),
            }],
            ..ActivitySnapshot::default()
        });
        let store = Arc::new(Store::default());
        let notifier = Arc::new(Notifier::default());
        assert_eq!(service(&source, &notifier, Some(&store)).announce().await.unwrap(), 3);
        let mut payloads: Vec<(String, Value, Value)> = notifier
            .0
            .lock()
            .iter()
            .map(|event| {
                (
                    event.name.clone(),
                    event.payload["code"].clone(),
                    event.payload["count"].clone(),
                )
            })
            .collect();
        payloads.sort_by(|left, right| left.1.as_str().cmp(&right.1.as_str()));
        assert_eq!(
            payloads,
            vec![
                ("attention".to_string(), json!("import_failed"), json!(1)),
                ("attention".to_string(), json!("upload_failed"), json!(2)),
            ]
        );

        notifier.0.lock().clear();
        // A new process (background run) does not notify again.
        assert_eq!(service(&source, &notifier, Some(&store)).announce().await.unwrap(), 0);
        assert!(notifier.0.lock().is_empty());

        source.set(ActivitySnapshot {
            failed_uploads: vec![failed_upload("job_3", "asset_3")],
            ..ActivitySnapshot::default()
        });
        assert_eq!(service(&source, &notifier, Some(&store)).announce().await.unwrap(), 1);
        let seen: Vec<(Value, Value)> = notifier
            .0
            .lock()
            .iter()
            .map(|event| (event.payload["code"].clone(), event.payload["count"].clone()))
            .collect();
        assert_eq!(seen, vec![(json!("upload_failed"), json!(1))]);
    }

    fn notice(id: &str, kind: AttentionKind) -> SpaceNotice {
        SpaceNotice {
            id: id.into(),
            kind,
            action: AttentionAction::OpenSpacePeople,
            params: vec![("space_id", json!("spc_a")), ("name", json!("Carlos"))],
        }
    }

    #[test]
    fn shared_space_notices_are_shown_and_good_news_is_not_attention() {
        let of = |notices: Vec<SpaceNotice>| {
            activity(Build {
                spaces: notices,
                ..Build::default()
            })
        };
        let joined = of(vec![notice("space_member_joined:1", AttentionKind::SpaceMemberJoined)]);
        assert_eq!(joined.summary, ActivitySummary::UpToDate);
        let item = &joined.attention[0];
        assert_eq!(item.title_key, "activity.attention.space_member_joined");
        assert_eq!(params(item), json!({"space_id": "spc_a", "name": "Carlos"}));
        let asked = of(vec![notice("space_join_request:1", AttentionKind::SpaceJoinRequest)]);
        assert_eq!(asked.summary, ActivitySummary::Attention);
    }

    #[tokio::test]
    async fn each_space_shows_its_own_notices() {
        let notices: SpaceNoticesFn = Arc::new(|| {
            Box::pin(async {
                Ok(Some(vec![notice(
                    "space_join_request:1",
                    AttentionKind::SpaceJoinRequest,
                )]))
            })
        });
        let service = ActivityService::new(
            Source::new(ActivitySnapshot::default()),
            Arc::new(Policy),
            Arc::new(Clock),
            ActivityServiceOptions {
                space_notices: Some(notices),
                ..ActivityServiceOptions::default()
            },
        )
        .with_spaces(open_spaces(&["spc_a", "spc_b"]));
        for (space, expected) in [
            (None, 1),
            (Some("all"), 1),
            (Some("personal"), 0),
            (Some("spc_a"), 1),
            (Some("spc_b"), 0),
        ] {
            let activity = service.current_for(space).await.unwrap();
            assert_eq!(activity.attention.len(), expected, "{space:?}");
        }
        assert_eq!(
            service.current_for(Some("spc_gone")).await.unwrap_err().code,
            "space_not_found"
        );
    }

    #[tokio::test]
    async fn a_shared_space_notice_is_announced_once_even_when_the_spaces_cannot_be_read_for_a_while() {
        let source = Source::new(ActivitySnapshot::default());
        let store = Arc::new(Store::default());
        let notifier = Arc::new(Notifier::default());
        let with = |notices: Option<Vec<SpaceNotice>>| {
            let provider: SpaceNoticesFn = Arc::new(move || {
                let notices = notices.clone();
                Box::pin(async move {
                    match notices {
                        Some(notices) => Ok(Some(notices)),
                        None => Err(DomainError::simple("vault_not_ready", "closed")),
                    }
                })
            });
            ActivityService::new(
                source.clone(),
                Arc::new(Policy),
                Arc::new(Clock),
                ActivityServiceOptions {
                    notifier: Some(notifier.clone()),
                    announced: Some(store.clone()),
                    space_notices: Some(provider),
                    ..ActivityServiceOptions::default()
                },
            )
        };
        let joined = || Some(vec![notice("space_joined:join_1", AttentionKind::SpaceJoined)]);
        assert_eq!(with(joined()).announce().await.unwrap(), 1);
        assert_eq!(with(None).announce().await.unwrap(), 0);
        assert_eq!(with(joined()).announce().await.unwrap(), 0, "announced before");
    }

    #[tokio::test]
    async fn without_a_delivering_notifier_nothing_is_computed() {
        let service = ActivityService::new(
            Source::new(ActivitySnapshot::default()),
            Arc::new(Policy),
            Arc::new(Clock),
            ActivityServiceOptions {
                announced: Some(Arc::new(Store::default())),
                ..ActivityServiceOptions::default()
            },
        );
        assert_eq!(service.announce().await.unwrap(), 0);
    }

    #[tokio::test]
    async fn progress_counts_the_whole_batch_and_finishes_once() {
        let source = Source::new(ActivitySnapshot::default());
        let notifier = Arc::new(Notifier::default());
        let service = service(&source, &notifier, None);
        service.report_progress().await.unwrap(); // nothing to do: silent
        source.set(ActivitySnapshot {
            upload_files_completed: 20,
            uploads_running: 1,
            uploads_queued: 7,
            backup_pending_files: 1820,
            upload_bytes_completed: 40,
            upload_bytes_total: 16,
            backup_pending_bytes: 3640,
            ..ActivitySnapshot::default()
        });
        service.report_progress().await.unwrap();
        source.set(ActivitySnapshot {
            upload_files_completed: 1848,
            upload_bytes_completed: 3696,
            ..ActivitySnapshot::default()
        });
        service.report_progress().await.unwrap();
        service.report_progress().await.unwrap(); // already announced the end
        let events: Vec<(String, Value)> = notifier
            .0
            .lock()
            .iter()
            .map(|event| (event.name.clone(), Value::Object(event.payload.clone())))
            .collect();
        assert_eq!(
            events,
            vec![
                (
                    "transfer_progress".to_string(),
                    json!({"kind": "backup", "done": 20, "total": 1848, "bytes_done": 40, "bytes_total": 3696, "paused": false})
                ),
                (
                    "transfer_finished".to_string(),
                    json!({"kind": "backup", "count": 1848, "failed": 0})
                ),
            ]
        );
    }

    #[tokio::test]
    async fn the_summary_counts_the_batch_when_the_drained_snapshot_no_longer_does() {
        let source = Source::new(ActivitySnapshot {
            upload_files_completed: 2,
            uploads_queued: 1,
            ..ActivitySnapshot::default()
        });
        let notifier = Arc::new(Notifier::default());
        let service = service(&source, &notifier, None);
        service.report_progress().await.unwrap();
        source.set(ActivitySnapshot::default()); // no anchors left: the batch reports 0 completed files
        service.report_progress().await.unwrap();
        let finished = notifier
            .0
            .lock()
            .last()
            .map(|event| Value::Object(event.payload.clone()));
        assert_eq!(finished, Some(json!({"kind": "backup", "count": 3, "failed": 0})));
    }

    #[tokio::test]
    async fn hosts_that_do_not_deliver_skip_the_work() {
        let service = ActivityService::new(
            Source::new(ActivitySnapshot {
                uploads_queued: 3,
                ..ActivitySnapshot::default()
            }),
            Arc::new(Policy),
            Arc::new(Clock),
            ActivityServiceOptions::default(),
        );
        service.report_progress().await.unwrap();
    }
}
