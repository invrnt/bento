//! Imports of content handed over by the host as file descriptors
//! (`api/android-endpoints.md` §4).

use std::collections::BTreeMap;

use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};

use crate::spaces::PERSONAL_SPACE_ID;

/// Error code of items whose import was cut short by a process restart: their fds died with the process.
pub const IMPORT_INTERRUPTED: &str = "import_interrupted";
pub const CONTENT_UNREADABLE: &str = "content_unreadable";
pub const ALBUM_UNAVAILABLE: &str = "album_unavailable";

crate::str_enum! {
    pub enum ImportItemStatus {
        Pending = "pending",
        Importing = "importing",
        Done = "done",
        Duplicate = "duplicate",
        Failed = "failed",
    }
}

pub const UNFINISHED_ITEM_STATUSES: &[&str] =
    &[ImportItemStatus::Pending.as_str(), ImportItemStatus::Importing.as_str()];

/// One item of an import. `status` stays a string so unknown values round-trip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportItemState {
    pub client_index: i64,
    #[serde(default = "pending")]
    pub status: String,
    #[serde(default)]
    pub asset_id: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

fn pending() -> String {
    ImportItemStatus::Pending.as_str().to_string()
}

impl ImportItemState {
    pub fn new(client_index: i64) -> Self {
        Self {
            client_index,
            status: pending(),
            asset_id: None,
            error: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentImport {
    pub id: String,
    pub items: Vec<ImportItemState>,
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default)]
    pub album_id: Option<String>,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub dismissed: bool,
    /// Where the items go; the folder and the album are in it.
    #[serde(default = "personal_space")]
    pub space_id: String,
}

fn personal_space() -> String {
    PERSONAL_SPACE_ID.to_string()
}

impl ContentImport {
    pub fn new(id: impl Into<String>, items: Vec<ImportItemState>) -> Self {
        Self {
            id: id.into(),
            items,
            folder_id: None,
            album_id: None,
            done: false,
            dismissed: false,
            space_id: personal_space(),
        }
    }

    /// Items per status. Sorted by status.
    pub fn counts(&self) -> BTreeMap<String, i64> {
        let mut result = BTreeMap::new();
        for item in &self.items {
            *result.entry(item.status.clone()).or_insert(0) += 1;
        }
        result
    }

    pub fn failed(&self) -> i64 {
        self.items
            .iter()
            .filter(|item| item.status == ImportItemStatus::Failed.as_str())
            .count() as i64
    }

    /// Fails every unfinished item with `import_interrupted`; returns how many.
    pub fn interrupt(&mut self) -> i64 {
        let mut interrupted = 0;
        for item in &mut self.items {
            if UNFINISHED_ITEM_STATUSES.contains(&item.status.as_str()) {
                item.status = ImportItemStatus::Failed.as_str().to_string();
                item.error = Some(IMPORT_INTERRUPTED.to_string());
                interrupted += 1;
            }
        }
        self.done = true;
        interrupted
    }
}

/// This process: imports owned by another one lost their fds.
pub static PROCESS_OWNER: Lazy<String> = Lazy::new(|| uuid::Uuid::new_v4().simple().to_string());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupt_fails_only_unfinished_items() {
        let mut items: Vec<ImportItemState> = (0..4).map(ImportItemState::new).collect();
        items[1].status = "importing".into();
        items[2].status = "done".into();
        items[3].status = "duplicate".into();
        let mut import = ContentImport::new("imp", items);
        assert_eq!(import.interrupt(), 2);
        assert!(import.done);
        assert_eq!(import.failed(), 2);
        assert_eq!(import.items[0].error.as_deref(), Some(IMPORT_INTERRUPTED));
        let counts = import.counts();
        assert_eq!(counts.get("failed"), Some(&2));
        assert_eq!(counts.get("done"), Some(&1));
        assert_eq!(counts.get("duplicate"), Some(&1));
    }

    #[test]
    fn process_owner_is_a_hex_uuid() {
        assert_eq!(PROCESS_OWNER.len(), 32);
        assert!(PROCESS_OWNER.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
