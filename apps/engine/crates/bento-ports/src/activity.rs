//! Counters the activity summary is built from (`application/activity.rs`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedUpload {
    pub job_id: String,
    pub asset_id: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedBackupSource {
    pub job_id: String,
    pub source_id: String,
    pub label: String,
    pub failed_files: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedInboxItem {
    pub message_id: i64,
    pub error_code: Option<String>,
}

/// A finished content import (Android share/SAF) with failed items, until dismissed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedImport {
    pub import_id: String,
    pub failed_items: i64,
    /// The most common item error (`import_interrupted`, `content_unreadable`, …).
    pub error_code: Option<String>,
}

/// A device this one first learned about through sync, not yet acknowledged by the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewDevice {
    pub device_id: String,
    pub name: String,
    pub first_seen_at: Option<DateTime<Utc>>,
    pub introduced_by: Option<String>,
}

/// Raw counters read from the local database.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ActivitySnapshot {
    pub uploads_running: i64,
    pub uploads_queued: i64,
    pub derived_pending: i64,
    pub upload_bytes_total: i64,
    /// Bytes of the uploads in flight (their confirmed parts).
    pub upload_bytes_done: i64,
    /// Bytes of the uploads that finished in the current batch (`total` and `done` both include them).
    pub upload_bytes_completed: i64,
    /// Original files whose upload finished in the current batch.
    pub upload_files_completed: i64,
    pub backup_pending_files: i64,
    pub backup_pending_bytes: i64,
    pub recent_uploaded_bytes: i64,
    pub recent_window_seconds: f64,
    /// Live speed of the uploads this process is sending (`upload_meter.bytes_per_second`).
    pub upload_bytes_per_second: Option<i64>,
    /// Seconds since an upload of this process last started, sent bytes or finished (`upload_meter`).
    pub upload_seconds_since_progress: Option<i64>,
    /// (plaintext bytes sent, file size) of the original being uploaded, when exactly one is running.
    pub current_upload: Option<(i64, i64)>,
    /// Latest `run_after` of uploads rescheduled for a Telegram flood wait.
    pub flood_wait_until: Option<DateTime<Utc>>,
    /// `sync_state["telegram.flood_wait_until"]`: any long wait the Telegram client of this device reported.
    pub telegram_flood_wait_until: Option<DateTime<Utc>>,
    pub failed_uploads: Vec<FailedUpload>,
    pub failed_backups: Vec<FailedBackupSource>,
    pub failed_inbox: Vec<FailedInboxItem>,
    pub new_devices: Vec<NewDevice>,
    pub failed_imports: Vec<FailedImport>,
    /// The background worker crashed then and has not run cleanly since (`WORKER_FAILURE_KEY`).
    pub worker_failed_at: Option<DateTime<Utc>>,
    pub worker_error: Option<String>,
}
