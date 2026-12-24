//! Batch read queries used to address the Drive by path (CLI support). Every method ignores trashed rows.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;

use bento_domain::assets::Asset;
use bento_domain::drive::Folder;
use bento_domain::errors::DomainError;
use bento_domain::spaces::SpaceScope;

#[async_trait]
pub trait FolderTreeQueryPort: Send + Sync {
    async fn get_many(&self, folder_ids: &[String]) -> Result<HashMap<String, Folder>, DomainError>;

    /// Folders whose parent is one of `parent_ids` (`None` = the root) and that belong to `scope`.
    async fn list_children(
        &self,
        parent_ids: &[Option<String>],
        scope: &SpaceScope,
    ) -> Result<Vec<Folder>, DomainError>;

    /// The subset of `folder_ids` that contain at least one folder (or asset, when `include_assets`).
    async fn ids_with_children(
        &self,
        folder_ids: &[String],
        include_assets: bool,
    ) -> Result<HashSet<String>, DomainError>;
}

#[async_trait]
pub trait AssetTreeQueryPort: Send + Sync {
    async fn get_many(&self, asset_ids: &[String]) -> Result<HashMap<String, Asset>, DomainError>;

    /// The newest asset of `scope` per hash, matching `AssetRepositoryPort::get_by_sha256`.
    async fn get_many_by_sha256(
        &self,
        sha256s: &[String],
        scope: &SpaceScope,
    ) -> Result<HashMap<String, Asset>, DomainError>;

    /// Assets directly inside `folder_ids` (`None` = the root) of `scope`, at most `limit` rows (default
    /// `None` = no cap), ordered by folder id (root first), then filename and id, so a capped result is complete
    /// for every folder id below the last row's.
    async fn list_in_folders(
        &self,
        folder_ids: &[Option<String>],
        limit: Option<i64>,
        scope: &SpaceScope,
    ) -> Result<Vec<Asset>, DomainError>;
}
