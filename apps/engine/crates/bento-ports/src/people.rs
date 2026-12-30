//! People found in photos (`docs/design/people.md`): the store of faces, people and corrections, and the face
//! analyzer.

use std::collections::HashMap;
use std::path::Path;

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use bento_domain::errors::DomainError;
use bento_domain::people::{FaceLabel, FacesRecord, Group, GroupingFace, PersonRef};

/// A person row (the synced `person` entity).
#[derive(Debug, Clone, PartialEq)]
pub struct PersonRow {
    pub id: String,
    pub name: Option<String>,
    pub hidden: bool,
    pub merged_into: Option<String>,
    pub created_at: DateTime<Utc>,
    pub deleted_at: Option<DateTime<Utc>>,
}

/// What grouping reads, and the revision of the data it read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GroupingInput {
    pub faces: Vec<GroupingFace>,
    pub people: Vec<PersonRef>,
    pub labels: Vec<FaceLabel>,
    /// Face key (`asset:idx`) → the group the last round gave it.
    pub assigned: HashMap<String, String>,
    pub revision: i64,
}

/// One face shown as a group's or person's cover.
#[derive(Debug, Clone, PartialEq)]
pub struct CoverFace {
    pub asset_id: String,
    pub idx: u32,
    /// `[x, y, w, h]`, fractions of the analyzed image.
    pub bbox: [f32; 4],
}

/// A group as the people list shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupSummary {
    /// The person id, or the `grp_…` id of an unnamed group.
    pub id: String,
    pub person_id: Option<String>,
    pub name: Option<String>,
    pub hidden: bool,
    pub face_count: i64,
    pub photo_count: i64,
    pub cover: Option<CoverFace>,
    /// Newest `taken_local` among its photos (ordering of unnamed groups of the same size).
    pub newest: Option<String>,
}

/// A face of one photo, with the group and person it is in.
#[derive(Debug, Clone, PartialEq)]
pub struct AssetFace {
    pub idx: u32,
    pub bbox: [f32; 4],
    pub small: bool,
    pub group_id: Option<String>,
    pub person_id: Option<String>,
    pub name: Option<String>,
}

/// Analysis progress on this device.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PeopleCounts {
    /// Photos that can be analyzed (live images of the personal space).
    pub photos: i64,
    /// Of those, photos with a stored analysis (here or from a peer).
    pub analyzed: i64,
    /// Faces found in them.
    pub faces: i64,
}

#[async_trait]
pub trait PeopleStorePort: Send + Sync {
    /// This device's switch (on by default).
    async fn enabled(&self) -> Result<bool, DomainError>;

    async fn set_enabled(&self, enabled: bool) -> Result<(), DomainError>;

    /// Live personal-space images with a preview and no stored analysis, newest first, at most `limit`.
    async fn pending_assets(&self, limit: i64) -> Result<Vec<String>, DomainError>;

    async fn counts(&self) -> Result<PeopleCounts, DomainError>;

    /// Stores one photo's analysis (device-local tables; the caller publishes it).
    async fn save_faces(&self, asset_id: &str, record: &FacesRecord) -> Result<(), DomainError>;

    /// What grouping needs, or `None` when nothing changed since the last saved grouping.
    async fn grouping_input(&self) -> Result<Option<GroupingInput>, DomainError>;

    /// Replaces this device's grouping and marks `revision` as grouped.
    async fn save_groups(&self, groups: &[Group], revision: i64) -> Result<(), DomainError>;

    /// Every group, with its person's name and flags (unfiltered).
    async fn groups(&self) -> Result<Vec<GroupSummary>, DomainError>;

    /// The faces of a group (`asset_id`, `idx`).
    async fn group_faces(&self, group_id: &str) -> Result<Vec<(String, u32)>, DomainError>;

    /// The photos of a group, newest first, from `offset`, at most `limit`.
    async fn group_photos(&self, group_id: &str, offset: i64, limit: i64) -> Result<Vec<String>, DomainError>;

    async fn asset_faces(&self, asset_id: &str) -> Result<Vec<AssetFace>, DomainError>;

    async fn person(&self, person_id: &str) -> Result<Option<PersonRow>, DomainError>;

    /// Inserts or updates a person (synced).
    async fn save_person(&self, person: &PersonRow) -> Result<(), DomainError>;

    async fn labels(&self, asset_id: &str) -> Result<Vec<FaceLabel>, DomainError>;

    /// Replaces the corrections of one photo's faces (device-local tables; the caller publishes them).
    async fn set_labels(&self, asset_id: &str, labels: &[FaceLabel]) -> Result<(), DomainError>;

    /// Moves faces to a group on this device only (unnamed groups have no synced identity).
    async fn assign_faces(&self, faces: &[(String, u32)], group_id: &str) -> Result<(), DomainError>;

    /// Deletes every person (synced purges) and every stored face, label and group. Returns the photos that had
    /// faces or labels, so the caller can clear them on other devices.
    async fn delete_all(&self) -> Result<Vec<String>, DomainError>;
}

/// The face addon: detection and embeddings of a batch of images.
#[async_trait]
pub trait FaceAnalyzerPort: Send + Sync {
    /// Whether the addon is installed here.
    fn is_available(&self) -> bool;

    /// One result per path, in order: the faces found, or why that image could not be analyzed (`None`: the image
    /// is unreadable and is not tried again). An `Err` means the whole batch failed (addon missing or crashed).
    async fn analyze(&self, paths: &[&Path]) -> Result<Vec<Option<FacesRecord>>, DomainError>;
}
