//! Copies and moves between spaces (contract `api/shared-spaces-contract.md` § 7): what is asked, what is recorded of
//! each item and the state people see. Everything here is of this device and never synced.

use chrono::{DateTime, Utc};

/// Prefix of transfer ids.
pub const TRANSFER_ID_PREFIX: &str = "xfer";
/// Most ids (files and folders together) one request may name; a folder counts once, whatever it holds.
pub const MAX_TRANSFER_IDS: usize = 2_000;
/// How long a finished transfer can be asked about and undone.
pub const TRANSFER_RETENTION_DAYS: i64 = 7;
/// Failures `GET /spaces/transfers/{id}` lists; `failed` counts them all.
pub const MAX_TRANSFER_FAILURES: usize = 100;

/// Unknown, or finished longer ago than [`TRANSFER_RETENTION_DAYS`].
pub const SPACE_TRANSFER_NOT_FOUND: &str = "space_transfer_not_found";
/// The copy could not be sent to the cloud of the target space: a move keeps its original.
pub const SPACE_TRANSFER_UPLOAD_FAILED: &str = "space_transfer_upload_failed";
/// Somebody trashed the copy before the move was done: the original stays.
pub const SPACE_TRANSFER_COPY_GONE: &str = "space_transfer_copy_gone";

crate::str_enum! {
    pub enum TransferMode {
        Copy = "copy",
        Move = "move",
    }
}

crate::str_enum! {
    pub enum TransferState {
        Running = "running",
        Completed = "completed",
        Failed = "failed",
        Cancelled = "cancelled",
    }
}

crate::str_enum! {
    pub enum TransferItemStatus {
        Pending = "pending",
        /// Its job took it: from here it may have a copy, and a cancel no longer stops it.
        Copying = "copying",
        /// Moves only: the copy is in the target space and waits to be durable; the source is untouched.
        Stored = "stored",
        Done = "done",
        Failed = "failed",
        Cancelled = "cancelled",
        Undone = "undone",
    }
}

impl TransferItemStatus {
    /// Statuses of items there is still something to do for.
    pub const OPEN: [TransferItemStatus; 3] = [Self::Pending, Self::Copying, Self::Stored];

    pub fn is_open(self) -> bool {
        Self::OPEN.contains(&self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceTransfer {
    pub id: String,
    pub mode: TransferMode,
    pub source_space_id: String,
    pub target_space_id: String,
    pub target_album_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub cancelled_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Since when it is being undone, or was.
    pub undone_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferItem {
    pub transfer_id: String,
    pub idx: i64,
    pub source_asset_id: String,
    /// `None`: placed by date (photos) or at the root of the target space.
    pub target_folder_id: Option<String>,
    /// Chosen before anything is stored, so that a second attempt finds what the first one left. The id of an item
    /// the target already had once that one stands for the copy.
    pub copy_asset_id: String,
    /// Whether this transfer put that item there (or brought it back from the trash). An undo only trashes those.
    pub created: bool,
    pub status: TransferItemStatus,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferFolder {
    pub transfer_id: String,
    pub idx: i64,
    pub source_folder_id: String,
    pub target_folder_id: String,
    /// Whether this transfer created the target folder.
    pub created: bool,
    /// Whether this transfer sent the source folder to the trash.
    pub trashed: bool,
}

/// How many items are in each status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TransferCounts {
    pub waiting: i64,
    pub stored: i64,
    pub done: i64,
    pub failed: i64,
    pub cancelled: i64,
    pub undone: i64,
}

impl TransferCounts {
    pub fn add(&mut self, status: TransferItemStatus, count: i64) {
        *match status {
            TransferItemStatus::Pending | TransferItemStatus::Copying => &mut self.waiting,
            TransferItemStatus::Stored => &mut self.stored,
            TransferItemStatus::Done => &mut self.done,
            TransferItemStatus::Failed => &mut self.failed,
            TransferItemStatus::Cancelled => &mut self.cancelled,
            TransferItemStatus::Undone => &mut self.undone,
        } += count;
    }

    pub fn total(&self) -> i64 {
        self.waiting + self.stored + self.done + self.failed + self.cancelled + self.undone
    }

    pub fn is_open(&self) -> bool {
        self.waiting + self.stored > 0
    }

    /// Items whose copy is in the target space.
    pub fn copied(&self) -> i64 {
        self.stored + self.done
    }
}

impl SpaceTransfer {
    pub fn state(&self, counts: &TransferCounts) -> TransferState {
        if counts.is_open() {
            TransferState::Running
        } else if self.undone_at.is_some() || counts.cancelled > 0 {
            TransferState::Cancelled
        } else if counts.failed > 0 && counts.done == 0 {
            TransferState::Failed
        } else {
            TransferState::Completed
        }
    }
}

/// The copy of a moving item as this device knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCopy {
    pub item: TransferItem,
    /// In the target space and not in its trash, nor inside a folder that is.
    pub live: bool,
    /// This device knows a file for its original, here or in the cloud.
    pub has_file: bool,
    /// Its original, with the same bytes, is in the Telegram channel of the target space.
    pub in_cloud: bool,
    /// Its upload was given up (Activity offers to retry it).
    pub upload_failed: bool,
}

/// A folder of a selected tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeFolder {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn transfer() -> SpaceTransfer {
        let at = Utc.with_ymd_and_hms(2026, 12, 23, 10, 0, 0).unwrap();
        SpaceTransfer {
            id: "xfer_1".into(),
            mode: TransferMode::Move,
            source_space_id: "personal".into(),
            target_space_id: "spc_a".into(),
            target_album_id: None,
            created_at: at,
            updated_at: at,
            cancelled_at: None,
            finished_at: None,
            undone_at: None,
        }
    }

    fn counts(statuses: &[TransferItemStatus]) -> TransferCounts {
        let mut counts = TransferCounts::default();
        for status in statuses {
            counts.add(*status, 1);
        }
        counts
    }

    #[test]
    fn a_transfer_runs_until_nothing_is_left_to_do() {
        use TransferItemStatus::*;
        let cases: [(&[TransferItemStatus], TransferState); 8] = [
            (&[], TransferState::Completed),
            (&[Done, Pending], TransferState::Running),
            (&[Done, Copying], TransferState::Running),
            // The copy is there and the original too: a move is not over.
            (&[Done, Stored], TransferState::Running),
            (&[Done, Done], TransferState::Completed),
            (&[Done, Failed], TransferState::Completed),
            (&[Failed, Failed], TransferState::Failed),
            (&[Done, Cancelled], TransferState::Cancelled),
        ];
        for (statuses, state) in cases {
            assert_eq!(transfer().state(&counts(statuses)), state, "{statuses:?}");
        }
    }

    #[test]
    fn an_undone_transfer_is_cancelled() {
        let mut undone = transfer();
        undone.undone_at = Some(undone.created_at);
        assert_eq!(
            undone.state(&counts(&[TransferItemStatus::Undone])),
            TransferState::Cancelled
        );
        assert_eq!(
            undone.state(&counts(&[TransferItemStatus::Undone, TransferItemStatus::Copying])),
            TransferState::Running
        );
    }

    #[test]
    fn counts_tell_what_is_already_in_the_target() {
        use TransferItemStatus::*;
        let counts = counts(&[Pending, Copying, Stored, Done, Failed, Cancelled, Undone]);
        assert_eq!((counts.total(), counts.copied(), counts.waiting), (7, 2, 2));
        assert!(Stored.is_open() && !Failed.is_open());
    }
}
