use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

crate::str_enum! {
    pub enum ActivitySummary {
        UpToDate = "up_to_date",
        Uploading = "uploading",
        Downloading = "downloading",
        Syncing = "syncing",
        Paused = "paused",
        Offline = "offline",
        Attention = "attention",
    }
}

crate::str_enum! {
    pub enum AttentionKind {
        UploadFailed = "upload_failed",
        SyncError = "sync_error",
        FloodWait = "flood_wait",
        RecoveryKit = "recovery_kit",
        InboxFailed = "inbox_failed",
        NewDevice = "new_device",
        DeviceRemoved = "device_removed",
        ClockSkew = "clock_skew",
        ImportFailed = "import_failed",
        WorkerFailed = "worker_failed",
        /// Someone asks to join a space this person organizes.
        SpaceJoinRequest = "space_join_request",
        /// This person joined a shared space from this device.
        SpaceJoined = "space_joined",
        SpaceMemberJoined = "space_member_joined",
        SpaceRemoved = "space_removed",
        SpaceClosed = "space_closed",
        /// A member this person had verified has other keys now.
        SpaceKeyChanged = "space_key_changed",
        SpaceKeysUnreadable = "space_keys_unreadable",
        /// Another member sent many items to the trash within a day.
        SpaceBulkTrash = "space_bulk_trash",
    }
}

crate::str_enum! {
    pub enum AttentionAction {
        Retry = "retry",
        OpenSettings = "open_settings",
        SaveRecoveryKit = "save_recovery_kit",
        OpenDevices = "open_devices",
        /// `POST /android/imports/{import_id}/dismiss` (the app may offer to share the files again).
        Dismiss = "dismiss",
        OpenSpace = "open_space",
        OpenSpacePeople = "open_space_people",
        /// `POST /spaces/{space_id}/dismiss`.
        DismissSpace = "dismiss_space",
        /// The trash of `space_id`.
        OpenSpaceTrash = "open_space_trash",
        None = "none",
    }
}

impl Default for AttentionAction {
    fn default() -> Self {
        AttentionAction::None
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferStats {
    #[serde(default)]
    pub active: i64,
    #[serde(default)]
    pub queued: i64,
    #[serde(default)]
    pub bytes_total: i64,
    #[serde(default)]
    pub bytes_done: i64,
    #[serde(default)]
    pub eta_seconds: Option<i64>,
    #[serde(default)]
    pub files_done: i64,
    #[serde(default)]
    pub files_total: i64,
    /// Live upload speed in this process (`upload_meter`); `None` when unknown (desktop API, downloads).
    #[serde(default)]
    pub bytes_per_second: Option<i64>,
    /// Seconds since uploads last moved (a part sent, a file started or finished); `None` when unknown.
    #[serde(default)]
    pub seconds_since_progress: Option<i64>,
    /// Bytes sent and size of the file being uploaded, when exactly one original is in flight.
    #[serde(default)]
    pub current_bytes_done: Option<i64>,
    #[serde(default)]
    pub current_bytes_total: Option<i64>,
    /// Seconds left of a Telegram wait (flood wait) holding the uploads back; `None` when nothing waits.
    #[serde(default)]
    pub wait_seconds: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttentionItem {
    pub id: String,
    pub kind: AttentionKind,
    pub title_key: String,
    #[serde(default)]
    pub action: AttentionAction,
    #[serde(default)]
    pub params: Map<String, Value>,
}

impl AttentionItem {
    pub fn new(id: impl Into<String>, kind: AttentionKind, title_key: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind,
            title_key: title_key.into(),
            action: AttentionAction::None,
            params: Map::new(),
        }
    }
}

crate::str_enum! {
    /// Where a file sent through Telegram is: `preparing` (its original is read from the vault and decrypted),
    /// `sending` (its bytes go up to the chat), `failed` (kept a few minutes so the person learns of it).
    pub enum TelegramSendState {
        Preparing = "preparing",
        Sending = "sending",
        Failed = "failed",
    }
}

/// A file on its way to a Telegram chat (`POST /assets/{id}/share/telegram`). Sends Telegram answers from its own
/// copy take a moment and never show up here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramSend {
    pub id: String,
    pub asset_id: String,
    pub filename: String,
    pub state: TelegramSendState,
    pub bytes_done: i64,
    pub bytes_total: i64,
    /// The error code of a failed send.
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    pub summary: ActivitySummary,
    #[serde(default)]
    pub uploads: TransferStats,
    #[serde(default)]
    pub downloads: TransferStats,
    #[serde(default)]
    pub attention: Vec<AttentionItem>,
    /// The backup is paused only because the computer runs on battery ("pause on battery"), not by the person.
    #[serde(default)]
    pub paused_on_battery: bool,
    /// Files going to (or that just failed to reach) a Telegram chat, oldest first.
    #[serde(default)]
    pub telegram_sends: Vec<TelegramSend>,
}

impl Activity {
    pub fn new(summary: ActivitySummary) -> Self {
        Self {
            summary,
            uploads: TransferStats::default(),
            downloads: TransferStats::default(),
            attention: Vec::new(),
            paused_on_battery: false,
            telegram_sends: Vec::new(),
        }
    }
}

/// `sync_state` key: JSON `{"at": iso, "error": exception class}` of the last worker crash; removed once it runs.
pub const WORKER_FAILURE_KEY: &str = "worker.failure";
pub const MAX_ATTENTION_PER_KIND: i64 = 20;
pub const THROUGHPUT_WINDOW_SECONDS: i64 = 600;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_keep_their_values() {
        let item = AttentionItem::new("a", AttentionKind::FloodWait, "attention.flood_wait");
        assert_eq!(item.action, AttentionAction::None);
        assert!(item.params.is_empty());
        let activity = Activity::new(ActivitySummary::UpToDate);
        assert_eq!(activity.uploads, TransferStats::default());
        assert_eq!(activity.uploads.eta_seconds, None);
        assert_eq!(AttentionAction::None.as_str(), "none");
    }
}
