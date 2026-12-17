//! A Google Takeout import as it is stored and shown: statuses and their transitions, the import, its items and the
//! error codes. Pure, no IO. See `docs/api/takeout-import-contract.md`.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::errors::DomainError;
use crate::takeout::{TakeoutAlbumRef, TakeoutMediaKind, TakeoutPlanItem};

/// Prefix of import ids (`tki_…`).
pub const TAKEOUT_IMPORT_ID_PREFIX: &str = "tki";
/// Items one `takeout_import` job ingests before it re-enqueues itself.
pub const TAKEOUT_BATCH_SIZE: usize = 20;
/// Imports `GET /api/imports/takeout` lists.
pub const TAKEOUT_LIST_LIMIT: usize = 20;
/// Failed items an import reports in `errors`.
pub const TAKEOUT_ERRORS_LIMIT: usize = 50;
/// Paths one preview or start accepts.
pub const TAKEOUT_MAX_PATHS: usize = 200;
/// Times a batch takes one item; an item still open after that many (each one crashed the engine or was cut short)
/// fails with [`ERROR_TOO_MANY_ATTEMPTS`].
pub const TAKEOUT_MAX_ATTEMPTS: u32 = 3;

/// Error code of `409` answers (`details.reason` says which conflict).
pub const CONFLICT: &str = "conflict";
/// Error code of an unknown import id (`404`).
pub const NOT_FOUND: &str = "not_found";
/// `details.reason` of a start while another import is planning or importing.
pub const REASON_IMPORT_RUNNING: &str = "import_running";
/// `details.reason` of a pause/resume/cancel the current status does not allow.
pub const REASON_INVALID_STATE: &str = "invalid_state";
/// `details.reason` (`validation_failed`) of sources without a Google Photos folder.
pub const REASON_NOT_A_TAKEOUT: &str = "not_a_takeout";
/// `details.reason` (`validation_failed`) of a path inside Bento's own data directory.
pub const REASON_INSIDE_DATA_DIR: &str = "inside_data_dir";
/// `details.reason` of a retry-failed with no failed item.
pub const REASON_NOTHING_TO_RETRY: &str = "nothing_to_retry";

/// The import's `reason` while `paused`: the engine paused it because Bento's disk is full.
pub const REASON_STORAGE_FULL: &str = "storage_full";
/// The import's `reason` while `paused`: the engine paused it because Bento's storage could not be written.
pub const REASON_STORAGE_UNAVAILABLE: &str = "storage_unavailable";
/// The import's `reason` when planning `failed` for an unexpected error (source problems use their own reason).
pub const REASON_PLANNING_FAILED: &str = "planning_failed";
/// Item error code: the item was taken [`TAKEOUT_MAX_ATTEMPTS`] times without settling.
pub const ERROR_TOO_MANY_ATTEMPTS: &str = "too_many_attempts";

crate::str_enum! {
    pub enum TakeoutImportStatus {
        Planning = "planning",
        Importing = "importing",
        /// Paused by the person.
        Paused = "paused",
        /// A source zip or folder went away (moved, disk unplugged); resumable.
        SourceMissing = "source_missing",
        Done = "done",
        Cancelled = "cancelled",
        Failed = "failed",
    }
}

crate::str_enum! {
    pub enum TakeoutImportAction {
        Pause = "pause",
        Resume = "resume",
        Cancel = "cancel",
        /// Failed items back to pending, then import them.
        RetryFailed = "retry_failed",
    }
}

impl TakeoutImportStatus {
    /// Planning or importing: blocks another start.
    pub fn is_running(self) -> bool {
        matches!(self, Self::Planning | Self::Importing)
    }

    /// Done, cancelled or failed: nothing will change it any more.
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Done | Self::Cancelled | Self::Failed)
    }

    /// The status `action` leads to, or `409 conflict` (`invalid_state`). `resume` and `retry_failed` lead to
    /// `importing`; the caller re-checks the sources and may land in `source_missing` instead.
    pub fn after(self, action: TakeoutImportAction) -> Result<Self, DomainError> {
        let next = match (action, self) {
            (TakeoutImportAction::Pause, Self::Importing) => Some(Self::Paused),
            (TakeoutImportAction::Resume, Self::Paused | Self::SourceMissing) => Some(Self::Importing),
            (TakeoutImportAction::Cancel, status) if !status.is_finished() => Some(Self::Cancelled),
            (TakeoutImportAction::RetryFailed, Self::Importing | Self::Paused | Self::SourceMissing | Self::Done) => {
                Some(Self::Importing)
            }
            _ => None,
        };
        next.ok_or_else(|| {
            conflict(
                REASON_INVALID_STATE,
                format!("Cannot {action} a Takeout import that is {self}"),
            )
        })
    }
}

crate::str_enum! {
    pub enum TakeoutItemStatus {
        Pending = "pending",
        /// Taken by a batch; a crash leaves it here and the next batch takes it again (dedup makes that safe).
        Importing = "importing",
        Done = "done",
        /// The same bytes were already in Bento.
        Duplicate = "duplicate",
        Failed = "failed",
        /// The same bytes are in Bento's trash: never brought back.
        Skipped = "skipped",
    }
}

impl TakeoutItemStatus {
    /// Still to do (a batch takes it).
    pub fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::Importing)
    }
}

/// One source of an import as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoutImportSource {
    /// Canonical absolute path.
    pub path: String,
    /// `zip` or `folder`.
    pub kind: String,
}

/// Item counts of an import (`imported`, `duplicates`, `failed`, `skipped`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoutCounters {
    pub imported: u64,
    pub duplicates: u64,
    pub failed: u64,
    /// Items skipped by the import plus the trashed files the plan left out.
    pub skipped: u64,
}

impl TakeoutCounters {
    /// Counts one item that reached `status` (open statuses count nothing).
    pub fn count(&mut self, status: TakeoutItemStatus) {
        match status {
            TakeoutItemStatus::Done => self.imported += 1,
            TakeoutItemStatus::Duplicate => self.duplicates += 1,
            TakeoutItemStatus::Failed => self.failed += 1,
            TakeoutItemStatus::Skipped => self.skipped += 1,
            TakeoutItemStatus::Pending | TakeoutItemStatus::Importing => {}
        }
    }

    pub fn settled(&self) -> u64 {
        self.imported + self.duplicates + self.failed + self.skipped
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TakeoutImport {
    pub id: String,
    pub status: TakeoutImportStatus,
    pub sources: Vec<TakeoutImportSource>,
    /// Plan items plus the trashed files left out (they count as skipped from the start).
    pub total: u64,
    pub counters: TakeoutCounters,
    /// Album key ([`TakeoutAlbumRef::key`], its Takeout folder) → Bento album id, for albums this import made (reused
    /// by later batches and resumes). Two Google albums with the same title stay two Bento albums.
    pub albums: BTreeMap<String, String>,
    /// `rel_path` of the item being imported.
    pub current: Option<String>,
    /// Why the import stopped when the engine stopped it: `paused` with [`REASON_STORAGE_FULL`] or
    /// [`REASON_STORAGE_UNAVAILABLE`], `failed` with a source reason (`not_a_takeout`, `unreadable_zip`, ...) or
    /// [`REASON_PLANNING_FAILED`]. None otherwise (a pause by the person included).
    pub reason: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// One media file of an import.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TakeoutImportItem {
    /// Position in the plan; batches go in this order.
    pub idx: u64,
    pub source_index: usize,
    /// Path inside the source.
    pub path: String,
    /// Path inside the Google Photos folder (progress and errors).
    pub rel_path: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub kind: TakeoutMediaKind,
    pub taken_ms: Option<i64>,
    /// `(latitude, longitude)`.
    pub location: Option<(f64, f64)>,
    pub favorited: bool,
    /// The albums the file belongs to (key and title).
    pub albums: Vec<TakeoutAlbumRef>,
    pub status: TakeoutItemStatus,
    /// Set once the file is ingested: the asset it became (an item settles `done` when its asset was made by this
    /// item, even if a crash made a later attempt find it already in Bento).
    pub asset_id: Option<String>,
    /// An error code (`content_unreadable`, `too_many_attempts`, ...).
    pub error: Option<String>,
    /// Times a batch took this item.
    pub attempts: u32,
}

impl TakeoutImportItem {
    /// A pending item for plan item `idx`.
    pub fn from_plan(idx: u64, item: &TakeoutPlanItem) -> Self {
        Self {
            idx,
            source_index: item.source_index,
            path: item.path.clone(),
            rel_path: item.rel_path.clone(),
            file_name: item.file_name.clone(),
            size_bytes: item.size_bytes,
            kind: item.kind,
            taken_ms: item.taken_ms,
            location: item.location,
            favorited: item.favorited,
            albums: item.albums.clone(),
            status: TakeoutItemStatus::Pending,
            asset_id: None,
            error: None,
            attempts: 0,
        }
    }
}

/// A failed item as `errors` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoutItemError {
    pub path: String,
    pub error: String,
}

/// `409 conflict` with `details.reason`.
pub fn conflict(reason: &str, message: impl Into<String>) -> DomainError {
    DomainError::new(CONFLICT, message, crate::details! {"reason" => reason})
}

/// `404 not_found` for an unknown import id.
pub fn import_not_found(import_id: &str) -> DomainError {
    DomainError::new(
        NOT_FOUND,
        "Takeout import not found",
        crate::details! {"import_id" => import_id},
    )
}

/// `validation_failed` with `details.reason` (a source problem found before reading the sources).
pub fn invalid_source(reason: &str, source_index: usize) -> DomainError {
    DomainError::validation_failed(
        "This Takeout cannot be imported",
        crate::details! {"reason" => reason, "source_index" => source_index},
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::VALIDATION_FAILED;

    #[test]
    fn transitions() {
        use TakeoutImportAction::*;
        use TakeoutImportStatus::*;
        assert_eq!(Importing.after(Pause).unwrap(), Paused);
        assert_eq!(Paused.after(Resume).unwrap(), Importing);
        assert_eq!(SourceMissing.after(Resume).unwrap(), Importing);
        for status in [Importing, Paused, SourceMissing, Done] {
            assert_eq!(status.after(RetryFailed).unwrap(), Importing, "{status}");
        }
        for status in [Planning, Importing, Paused, SourceMissing] {
            assert_eq!(status.after(Cancel).unwrap(), Cancelled);
        }
        for (status, action) in [
            (Paused, Pause),
            (SourceMissing, Pause),
            (Importing, Resume),
            (Done, Resume),
            (Done, Cancel),
            (Cancelled, Cancel),
            (Failed, Pause),
            (Planning, RetryFailed),
            (Cancelled, RetryFailed),
            (Failed, RetryFailed),
        ] {
            let error = status.after(action).unwrap_err();
            assert_eq!(error.code, CONFLICT, "{status} {action}");
            assert_eq!(error.details["reason"], REASON_INVALID_STATE);
        }
        assert!(Planning.is_running() && Importing.is_running() && !Paused.is_running());
        assert!(Done.is_finished() && !SourceMissing.is_finished());
    }

    #[test]
    fn counters_count_settled_items_only() {
        let mut counters = TakeoutCounters::default();
        for status in TakeoutItemStatus::ALL {
            counters.count(*status);
        }
        assert_eq!(
            counters,
            TakeoutCounters {
                imported: 1,
                duplicates: 1,
                failed: 1,
                skipped: 1
            }
        );
        assert_eq!(counters.settled(), 4);
        assert!(TakeoutItemStatus::Importing.is_open() && !TakeoutItemStatus::Done.is_open());
    }

    #[test]
    fn errors_carry_their_reason() {
        let error = invalid_source(REASON_INSIDE_DATA_DIR, 2);
        assert!(error.is(VALIDATION_FAILED));
        assert_eq!(error.details["reason"], REASON_INSIDE_DATA_DIR);
        assert_eq!(error.details["source_index"], 2);
        assert_eq!(import_not_found("tki_1").code, NOT_FOUND);
    }
}
