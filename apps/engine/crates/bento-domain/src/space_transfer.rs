//! Copies and moves between spaces (contract `api/shared-spaces-contract.md` § 7): what is asked, what is recorded of
//! each item and the state people see. Everything here is of this device and never synced.

use chrono::{DateTime, Utc};

/// Prefix of transfer ids.
pub const TRANSFER_ID_PREFIX: &str = "xfer";
/// Most ids (files and folders together) one request may name; a folder counts once, whatever it holds.
pub const MAX_TRANSFER_IDS: usize = 2_000;
/// Most items a selection made here (`POST /photos/selection`) may bring to one transfer. They are written in one
/// transaction, which must end well within the 5 s other writers wait, and every upload looks through the items of the
/// transfers it may finish.
pub const MAX_TRANSFER_SELECTION: usize = 50_000;
/// How long a finished transfer can be asked about and undone.
pub const TRANSFER_RETENTION_DAYS: i64 = 7;
/// Failures `GET /spaces/transfers/{id}` lists; `failed` counts them all.
pub const MAX_TRANSFER_FAILURES: usize = 100;
/// Transfers `GET /spaces/transfers` lists: the unfinished ones and then the newest that can still be undone.
pub const MAX_LISTED_TRANSFERS: usize = 100;
/// `error` of a `stored` item whose original is being sent to the trash, written before that is done: a process that
/// stops in between leaves a trace an undo can follow.
pub const TRASHING_ORIGINAL: &str = "trashing_original";
/// `error` of a `stored` item whose copy is known to hold the bytes of the original: this device stored them, or
/// downloaded them from the target space and compared them.
pub const COPY_VERIFIED: &str = "copy_verified";

/// Unknown, or finished longer ago than [`TRANSFER_RETENTION_DAYS`].
pub const SPACE_TRANSFER_NOT_FOUND: &str = "space_transfer_not_found";
/// The copy could not be sent to the cloud of the target space: a move keeps its original.
pub const SPACE_TRANSFER_UPLOAD_FAILED: &str = "space_transfer_upload_failed";
/// Somebody trashed the copy before the move was done: the original stays.
pub const SPACE_TRANSFER_COPY_GONE: &str = "space_transfer_copy_gone";
/// The target space lists the same file, added by somebody else, but what is there is not this file: the original stays.
pub const SPACE_TRANSFER_COPY_UNVERIFIED: &str = "space_transfer_copy_unverified";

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

impl TransferItem {
    /// This transfer sent the original to the trash, or was about to when the process stopped.
    pub fn may_have_trashed_original(&self) -> bool {
        match self.status {
            TransferItemStatus::Done => true,
            TransferItemStatus::Stored => self.error.as_deref() == Some(TRASHING_ORIGINAL),
            _ => false,
        }
    }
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
    /// Of `failed`: the ones that left a copy of this transfer in the target space.
    pub kept: i64,
    pub cancelled: i64,
    pub undone: i64,
}

impl TransferCounts {
    /// `created`: this transfer made the copy of those items.
    pub fn add(&mut self, status: TransferItemStatus, created: bool, count: i64) {
        if created && status == TransferItemStatus::Failed {
            self.kept += count;
        }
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

    /// Whether an undo has something to stop or to take back.
    pub fn undoable(&self) -> bool {
        self.waiting + self.copied() + self.kept > 0
    }
}

impl SpaceTransfer {
    pub fn state(&self, counts: &TransferCounts) -> TransferState {
        // An undo of many items goes on after it is asked for.
        let undoing = self.undone_at.is_some() && counts.undoable();
        if counts.is_open() || undoing {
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
    /// This person added it, or it is in their personal space.
    pub own: bool,
    /// Another member added it: only their word says what is in it.
    pub of_another_member: bool,
    /// In the target space and not in its trash, nor inside a folder that is.
    pub live: bool,
    /// This device knows a file for its original, here or in the cloud.
    pub has_file: bool,
    /// Its original, with the same bytes, is in the Telegram channel of the target space.
    pub in_cloud: bool,
    /// Its upload was given up (Activity offers to retry it).
    pub upload_failed: bool,
}

impl StoredCopy {
    /// Whether this person knows that the copy holds the bytes of the original, so that it may take its place. An
    /// upload is only given up for a copy this device stored.
    pub fn is_vouched_for(&self) -> bool {
        let known = [COPY_VERIFIED, TRASHING_ORIGINAL, SPACE_TRANSFER_UPLOAD_FAILED];
        self.own || self.item.error.as_deref().is_some_and(|error| known.contains(&error))
    }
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
            counts.add(*status, false, 1);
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
        assert_eq!(
            undone.state(&counts(&[TransferItemStatus::Undone, TransferItemStatus::Done])),
            TransferState::Running,
            "some are still to be put back"
        );
    }

    #[test]
    fn counts_tell_what_is_already_in_the_target() {
        use TransferItemStatus::*;
        let counts = counts(&[Pending, Copying, Stored, Done, Failed, Cancelled, Undone]);
        assert_eq!((counts.total(), counts.copied(), counts.waiting), (7, 2, 2));
        assert!(Stored.is_open() && !Failed.is_open());
    }

    #[test]
    fn a_failed_item_can_be_undone_while_its_copy_is_there() {
        let mut counts = TransferCounts::default();
        counts.add(TransferItemStatus::Failed, false, 2);
        assert!(!counts.undoable());
        counts.add(TransferItemStatus::Failed, true, 1);
        assert_eq!((counts.failed, counts.kept, counts.total()), (3, 1, 3));
        assert!(counts.undoable());
    }

    #[test]
    fn an_original_is_traced_from_before_it_is_trashed() {
        let mut item = TransferItem {
            transfer_id: "xfer_1".into(),
            idx: 0,
            source_asset_id: "asset_1".into(),
            target_folder_id: None,
            copy_asset_id: "asset_2".into(),
            created: true,
            status: TransferItemStatus::Stored,
            error: None,
        };
        assert!(!item.may_have_trashed_original());
        item.error = Some(TRASHING_ORIGINAL.into());
        assert!(item.may_have_trashed_original());
        item.status = TransferItemStatus::Failed;
        assert!(!item.may_have_trashed_original());
    }
}
