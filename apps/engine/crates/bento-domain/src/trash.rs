use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::spaces::{PERSONAL_SPACE_ID, SpacePerson};
use crate::str_enum;

pub const DEFAULT_TRASH_RETENTION_DAYS: i64 = 30;

str_enum! {
    pub enum TrashItemType {
        Asset = "asset",
        Folder = "folder",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashItem {
    pub id: String,
    #[serde(rename = "type")]
    pub type_: TrashItemType,
    pub name: String,
    pub size_bytes: i64,
    pub deleted_at: DateTime<Utc>,
    pub purge_at: DateTime<Utc>,
    #[serde(default = "personal_space")]
    pub space_id: String,
    /// Who added and who trashed an item of a shared space; `None` in the personal one and until it is known.
    #[serde(default)]
    pub added_by: Option<SpacePerson>,
    #[serde(default)]
    pub deleted_by: Option<SpacePerson>,
}

fn personal_space() -> String {
    PERSONAL_SPACE_ID.to_string()
}

/// A trashed row of a shared space (also one inside a trashed folder), as the purge rule sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedTrashRow {
    /// The space is mounted on this device: otherwise nothing of it can be deleted from here.
    pub mounted: bool,
    /// This person organizes the space.
    pub owned: bool,
    pub added_by: Option<i64>,
    /// Added on this device and not sent to the space yet; such a row names nobody.
    pub unsent: bool,
}

impl SharedTrashRow {
    /// Only the organizer and whoever added something may delete it for good. `me`: this person's Telegram account,
    /// `None` when it is not known, which allows nothing it would decide.
    pub fn may_purge(&self, me: Option<i64>) -> bool {
        let theirs = match self.added_by {
            Some(creator) => me == Some(creator),
            None => self.unsent,
        };
        self.mounted && (self.owned || theirs)
    }
}

/// When a trashed item is purged (`retention_days` defaults to `DEFAULT_TRASH_RETENTION_DAYS`).
pub fn purge_at(deleted_at: DateTime<Utc>, retention_days: i64) -> DateTime<Utc> {
    deleted_at + Duration::days(retention_days)
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    #[test]
    fn only_the_organizer_and_whoever_added_it_may_purge_a_shared_row() {
        let row = |owned, added_by, unsent| SharedTrashRow {
            mounted: true,
            owned,
            added_by,
            unsent,
        };
        assert!(row(true, Some(1), false).may_purge(None));
        assert!(row(false, Some(2), false).may_purge(Some(2)));
        assert!(!row(false, Some(1), false).may_purge(Some(2)));
        assert!(!row(false, Some(2), false).may_purge(None));
        assert!(row(false, None, true).may_purge(None));
        assert!(!row(false, None, false).may_purge(Some(2)));
        for unmounted in [row(true, Some(2), false), row(false, None, true)] {
            let unmounted = SharedTrashRow {
                mounted: false,
                ..unmounted
            };
            assert!(!unmounted.may_purge(Some(2)));
        }
    }

    #[test]
    fn purge_is_retention_days_after_deletion() {
        let deleted = Utc.with_ymd_and_hms(2026, 1, 31, 10, 0, 0).unwrap();
        assert_eq!(
            purge_at(deleted, DEFAULT_TRASH_RETENTION_DAYS),
            Utc.with_ymd_and_hms(2026, 3, 2, 10, 0, 0).unwrap()
        );
    }
}
