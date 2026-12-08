//! Port of `bento/domain/drive.py`.

use std::cmp::Ordering;
use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::assets::Asset;
use crate::drive_paths::casefold;
use crate::errors::DomainError;
use crate::spaces::PERSONAL_SPACE_ID;

crate::str_enum! {
    pub enum DriveItemType {
        Asset = "asset",
        Folder = "folder",
    }
}

fn personal_space() -> String {
    PERSONAL_SPACE_ID.to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub deleted_at: Option<DateTime<Utc>>,
    /// Library space of the item (`domain/spaces.py`); local, never synced.
    #[serde(default = "personal_space")]
    pub space_id: String,
    /// `None` = not pinned; pinned folders sort ascending. Trashing keeps it, so a restore brings the pin back.
    #[serde(default)]
    pub pin_position: Option<f64>,
}

impl Folder {
    /// A validated folder in the personal space.
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        parent_id: Option<String>,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    ) -> Result<Self, DomainError> {
        Folder {
            id: id.into(),
            name: name.into(),
            parent_id,
            created_at,
            updated_at,
            deleted_at: None,
            space_id: personal_space(),
            pin_position: None,
        }
        .checked()
    }

    /// Python `__post_init__` checks.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.id.trim().is_empty() {
            return Err(DomainError::invalid("Folder id is required"));
        }
        if self.name.trim().is_empty() {
            return Err(DomainError::invalid("Folder name is required"));
        }
        if let Some(position) = self.pin_position {
            validate_pin_position(position)?;
        }
        Ok(())
    }

    /// `self` after [`Folder::validate`].
    pub fn checked(self) -> Result<Self, DomainError> {
        self.validate()?;
        Ok(self)
    }

    pub fn is_deleted(&self) -> bool {
        self.deleted_at.is_some()
    }

    pub fn is_pinned(&self) -> bool {
        self.pin_position.is_some()
    }

    /// Pinning is navigation, not an edit of the folder: `updated_at` (the "modified" sort) stays.
    pub fn pin(&self, position: f64) -> Result<Folder, DomainError> {
        if self.is_deleted() {
            return Err(DomainError::invalid("A deleted folder cannot be pinned"));
        }
        Ok(Folder {
            pin_position: Some(validate_pin_position(position)?),
            ..self.clone()
        })
    }

    pub fn unpin(&self) -> Folder {
        Folder {
            pin_position: None,
            ..self.clone()
        }
    }

    pub fn assert_can_move_to(
        &self,
        parent_id: Option<&str>,
        descendant_ids: &HashSet<String>,
    ) -> Result<(), DomainError> {
        let invalid = match parent_id {
            Some(parent) => parent == self.id || descendant_ids.contains(parent),
            None => false,
        };
        if invalid {
            return Err(DomainError::invalid_folder_move(self.id.clone(), parent_id));
        }
        Ok(())
    }

    pub fn move_to(
        &self,
        parent_id: Option<&str>,
        descendant_ids: &HashSet<String>,
        at: DateTime<Utc>,
    ) -> Result<Folder, DomainError> {
        self.assert_can_move_to(parent_id, descendant_ids)?;
        Ok(Folder {
            parent_id: parent_id.map(str::to_string),
            updated_at: at,
            ..self.clone()
        })
    }

    pub fn rename(&self, name: &str, at: DateTime<Utc>) -> Result<Folder, DomainError> {
        if name.trim().is_empty() {
            return Err(DomainError::invalid("Folder name is required"));
        }
        Ok(Folder {
            name: name.to_string(),
            updated_at: at,
            ..self.clone()
        })
    }

    pub fn mark_deleted(&self, at: DateTime<Utc>) -> Folder {
        Folder {
            deleted_at: Some(at),
            updated_at: at,
            ..self.clone()
        }
    }
}

pub fn validate_pin_position(position: f64) -> Result<f64, DomainError> {
    if !position.is_finite() {
        return Err(DomainError::invalid("Pin position must be a finite number"));
    }
    Ok(position)
}

/// Position after the last pinned folder: `max + 1`, or `1.0` when nothing is pinned.
pub fn next_pin_position(positions: impl IntoIterator<Item = f64>) -> f64 {
    positions
        .into_iter()
        .reduce(f64::max)
        .map_or(1.0, |highest| highest + 1.0)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinnedFolder {
    pub folder: Folder,
    /// Live direct children (subfolders and files), like `DriveItem.item_count`.
    pub item_count: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DriveItem {
    #[serde(rename = "type")]
    pub type_: DriveItemType,
    pub id: String,
    pub name: String,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub asset: Option<Asset>,
    #[serde(default)]
    pub folder: Option<Folder>,
    /// Folders only: live direct children (subfolders and files).
    #[serde(default)]
    pub item_count: Option<i64>,
}

crate::str_enum! {
    pub enum DriveSort {
        Name = "name",
        Modified = "modified",
        Size = "size",
        Kind = "kind",
    }
}

crate::str_enum! {
    pub enum SortOrder {
        Asc = "asc",
        Desc = "desc",
    }
}

/// Without `sort`: newest first, folders and files mixed (the historical listing).
///
/// With `sort`, folders always come first (like file managers) and both groups follow the key and `order`
/// (default `asc`, `desc` for `modified`). Folders sort by item count for `size` and by name for `kind`;
/// ties break on the name and then the id, so pages are stable.
pub fn sort_drive_items(items: &[DriveItem], sort: Option<DriveSort>, order: Option<SortOrder>) -> Vec<DriveItem> {
    let Some(sort) = sort else {
        let mut sorted = items.to_vec();
        // Stable descending sort, like Python `sorted(..., reverse=True)`.
        sorted.sort_by(|a, b| {
            (b.updated_at, b.type_.as_str(), b.id.as_str()).cmp(&(a.updated_at, a.type_.as_str(), a.id.as_str()))
        });
        return sorted;
    };
    let default_order = if sort == DriveSort::Modified {
        SortOrder::Desc
    } else {
        SortOrder::Asc
    };
    let descending = order.unwrap_or(default_order) == SortOrder::Desc;
    let folders: Vec<DriveItem> = items
        .iter()
        .filter(|item| item.type_ == DriveItemType::Folder)
        .cloned()
        .collect();
    let files: Vec<DriveItem> = items
        .iter()
        .filter(|item| item.type_ != DriveItemType::Folder)
        .cloned()
        .collect();
    let mut result = sorted_group(folders, sort, descending);
    result.extend(sorted_group(files, sort, descending));
    result
}

fn name_key(item: &DriveItem) -> (String, String) {
    (casefold(&item.name), item.id.clone())
}

/// Stable sort by `key`, reversed like Python's `reverse=True` (equal items keep their order).
fn stable_sort_by<K: Ord>(items: &mut [DriveItem], key: impl Fn(&DriveItem) -> K, descending: bool) {
    items.sort_by(|a, b| {
        let ordering: Ordering = key(a).cmp(&key(b));
        if descending { ordering.reverse() } else { ordering }
    });
}

fn sorted_group(mut items: Vec<DriveItem>, sort: DriveSort, descending: bool) -> Vec<DriveItem> {
    // Stable sorts: the tie-breaker first, then the primary key.
    stable_sort_by(&mut items, name_key, false);
    match sort {
        DriveSort::Name => stable_sort_by(&mut items, name_key, descending),
        DriveSort::Modified => stable_sort_by(&mut items, |item| item.updated_at, descending),
        DriveSort::Size => stable_sort_by(&mut items, size_key, descending),
        DriveSort::Kind => stable_sort_by(&mut items, kind_key, descending),
    }
    items
}

fn size_key(item: &DriveItem) -> i64 {
    if let Some(asset) = &item.asset {
        return asset.metadata.size_bytes;
    }
    item.item_count.unwrap_or(0)
}

fn kind_key(item: &DriveItem) -> (String, String) {
    match &item.asset {
        None => (String::new(), String::new()),
        Some(asset) => (asset.kind.as_str().to_string(), asset.metadata.mime_type.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::{AssetKind, AssetMetadata, AssetMode, ProcessingState};
    use chrono::{Duration, TimeZone};

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
    }

    fn folder_item(id: &str, name: &str, minutes: i64, count: i64) -> DriveItem {
        let at = t0() + Duration::minutes(minutes);
        let folder = Folder::new(id, name, None, at, at).unwrap();
        DriveItem {
            type_: DriveItemType::Folder,
            id: id.into(),
            name: name.into(),
            updated_at: at,
            asset: None,
            folder: Some(folder),
            item_count: Some(count),
        }
    }

    fn file_item(id: &str, name: &str, minutes: i64, size: i64, mime: &str, kind: AssetKind) -> DriveItem {
        let at = t0() + Duration::minutes(minutes);
        let asset = Asset::new(
            id,
            kind,
            AssetMode::Drive,
            None,
            name,
            AssetMetadata::new(name, mime, size, "a".repeat(64)).unwrap(),
            ProcessingState::Indexed,
            false,
            at,
            at,
        )
        .unwrap();
        DriveItem {
            type_: DriveItemType::Asset,
            id: id.into(),
            name: name.into(),
            updated_at: at,
            asset: Some(asset),
            folder: None,
            item_count: None,
        }
    }

    fn items() -> Vec<DriveItem> {
        vec![
            file_item("a1", "b.pdf", 5, 300, "application/pdf", AssetKind::Pdf),
            folder_item("f1", "Zeta", 1, 4),
            file_item("a2", "A.jpg", 2, 100, "image/jpeg", AssetKind::Image),
            folder_item("f2", "alfa", 9, 1),
        ]
    }

    fn ids(items: Vec<DriveItem>) -> Vec<String> {
        items.into_iter().map(|item| item.id).collect()
    }

    #[test]
    fn default_listing_stays_newest_first_and_mixed() {
        assert_eq!(ids(sort_drive_items(&items(), None, None)), ["f2", "a1", "a2", "f1"]);
    }

    #[test]
    fn name_sort_is_case_insensitive_with_folders_first() {
        assert_eq!(
            ids(sort_drive_items(&items(), Some(DriveSort::Name), None)),
            ["f2", "f1", "a2", "a1"]
        );
        assert_eq!(
            ids(sort_drive_items(&items(), Some(DriveSort::Name), Some(SortOrder::Desc))),
            ["f1", "f2", "a1", "a2"]
        );
    }

    #[test]
    fn modified_defaults_to_descending() {
        assert_eq!(
            ids(sort_drive_items(&items(), Some(DriveSort::Modified), None)),
            ["f2", "f1", "a1", "a2"]
        );
        assert_eq!(
            ids(sort_drive_items(
                &items(),
                Some(DriveSort::Modified),
                Some(SortOrder::Asc)
            )),
            ["f1", "f2", "a2", "a1"]
        );
    }

    #[test]
    fn size_sorts_files_by_bytes_and_folders_by_item_count() {
        assert_eq!(
            ids(sort_drive_items(&items(), Some(DriveSort::Size), None)),
            ["f2", "f1", "a2", "a1"]
        );
        assert_eq!(
            ids(sort_drive_items(&items(), Some(DriveSort::Size), Some(SortOrder::Desc))),
            ["f1", "f2", "a1", "a2"]
        );
    }

    #[test]
    fn kind_groups_files_by_kind() {
        assert_eq!(
            ids(sort_drive_items(&items(), Some(DriveSort::Kind), None)),
            ["f2", "f1", "a2", "a1"]
        );
    }

    #[test]
    fn folder_move_rejects_self_or_descendant_parent() {
        let folder = Folder::new("folder-1", "Root", None, t0(), t0()).unwrap();
        let error = folder.move_to(Some("folder-1"), &HashSet::new(), t0()).unwrap_err();
        assert_eq!(error.code, "invalid_folder_move");
        let descendants: HashSet<String> = ["child-1".to_string(), "grandchild-1".to_string()].into();
        let error = folder.move_to(Some("child-1"), &descendants, t0()).unwrap_err();
        assert_eq!(error.code, "invalid_folder_move");
        let moved = folder.move_to(Some("other"), &descendants, t0()).unwrap();
        assert_eq!(moved.parent_id.as_deref(), Some("other"));
    }

    #[test]
    fn domain_pin_rules() {
        let plain = Folder::new("folder_a", "folder_a", None, t0(), t0()).unwrap();
        let pinned = plain.pin(2.0).unwrap();
        assert_eq!(pinned.pin_position, Some(2.0));
        assert_eq!(pinned.updated_at, t0());
        assert!(pinned.is_pinned());
        assert_eq!(pinned.unpin().pin_position, None);
        for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(plain.pin(invalid).unwrap_err().code, "validation_failed");
        }
        let trashed = plain.mark_deleted(t0());
        assert_eq!(trashed.pin(1.0).unwrap_err().code, "validation_failed");
        // Trashing keeps the position so a restore brings the pin back.
        assert_eq!(plain.pin(3.0).unwrap().mark_deleted(t0()).pin_position, Some(3.0));
        assert_eq!(next_pin_position([]), 1.0);
        assert_eq!(next_pin_position([0.5, 2.25]), 3.25);
        let invalid = Folder {
            pin_position: Some(f64::NAN),
            ..plain
        };
        assert!(invalid.validate().is_err());
    }
}
