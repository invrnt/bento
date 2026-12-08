//! Port of `bento/domain/trash.py`.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::search::str_enum;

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
    fn purge_is_retention_days_after_deletion() {
        let deleted = Utc.with_ymd_and_hms(2026, 1, 31, 10, 0, 0).unwrap();
        assert_eq!(
            purge_at(deleted, DEFAULT_TRASH_RETENTION_DAYS),
            Utc.with_ymd_and_hms(2026, 3, 2, 10, 0, 0).unwrap()
        );
    }
}
