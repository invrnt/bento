//! Pinned folders and the Drive "Acceso rápido" (`docs/design/drive-explorer.md` § Backend).

use std::sync::Arc;

use bento_domain::assets::{Asset, AssetMode};
use bento_domain::drive::{Folder, PinnedFolder, next_pin_position};
use bento_domain::errors::DomainError;
use bento_domain::spaces::SpaceScope;
use bento_ports::repositories::{PinnedFolderRepositoryPort, RecentAssetsPort};

use crate::spaces::access::SpaceAccess;

pub const QUICK_ACCESS_DEFAULT_LIMIT: i64 = 8;
pub const QUICK_ACCESS_MAX_LIMIT: i64 = 50;

#[derive(Debug, Clone, PartialEq)]
pub struct QuickAccess {
    pub pinned: Vec<PinnedFolder>,
    pub recent: Vec<Asset>,
    pub starred: Vec<Asset>,
}

pub fn clamp_quick_access_limit(value: i64) -> i64 {
    value.clamp(1, QUICK_ACCESS_MAX_LIMIT)
}

#[derive(Clone)]
pub struct DriveQuickAccessUseCases {
    folders: Arc<dyn PinnedFolderRepositoryPort>,
    assets: Arc<dyn RecentAssetsPort>,
    spaces: SpaceAccess,
}

impl DriveQuickAccessUseCases {
    pub fn new(folders: Arc<dyn PinnedFolderRepositoryPort>, assets: Arc<dyn RecentAssetsPort>) -> Self {
        Self {
            folders,
            assets,
            spaces: SpaceAccess::default(),
        }
    }

    pub fn with_spaces(mut self, spaces: SpaceAccess) -> Self {
        self.spaces = spaces;
        self
    }

    /// Pin (or move a pin) to `position`; without one, after the last pinned folder. Deleted: not found.
    pub async fn pin(&self, folder_id: &str, position: Option<f64>) -> Result<Folder, DomainError> {
        let folder = self.require_folder(folder_id).await?;
        let position = match position {
            Some(position) => position,
            None => {
                if folder.pin_position.is_some() {
                    return Ok(folder);
                }
                next_pin_position(self.folders.max_pin_position(&folder.space_id).await?)
            }
        };
        let updated = folder.pin(position)?;
        if updated != folder {
            self.folders.save(&updated).await?;
        }
        Ok(updated)
    }

    pub async fn unpin(&self, folder_id: &str) -> Result<Folder, DomainError> {
        let folder = self.require_folder(folder_id).await?;
        if folder.pin_position.is_none() {
            return Ok(folder);
        }
        let updated = folder.unpin();
        self.folders.save(&updated).await?;
        Ok(updated)
    }

    /// Live pinned folders by position; live Drive-mode assets, most recently updated first (starred: favorites).
    pub async fn quick_access(
        &self,
        recent_limit: i64,
        starred_limit: i64,
        scope: &SpaceScope,
    ) -> Result<QuickAccess, DomainError> {
        Ok(QuickAccess {
            pinned: self.folders.list_pinned(scope).await?,
            recent: self
                .assets
                .list_recent(AssetMode::Drive, clamp_quick_access_limit(recent_limit), false, scope)
                .await?,
            starred: self
                .assets
                .list_recent(AssetMode::Drive, clamp_quick_access_limit(starred_limit), true, scope)
                .await?,
        })
    }

    async fn require_folder(&self, folder_id: &str) -> Result<Folder, DomainError> {
        match self.folders.get(folder_id).await? {
            Some(folder) if !folder.is_deleted() => {
                self.spaces.require_mounted(&folder.space_id).await?;
                Ok(folder)
            }
            _ => Err(DomainError::folder_not_found(folder_id)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use async_trait::async_trait;
    use chrono::{DateTime, TimeZone, Utc};

    use super::*;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 6, 12, 0, 0).unwrap()
    }

    fn folder(folder_id: &str) -> Folder {
        Folder::new(folder_id, folder_id, None, now(), now()).unwrap()
    }

    #[derive(Default)]
    struct FakeFolders {
        rows: Mutex<BTreeMap<String, Folder>>,
        saves: Mutex<usize>,
    }

    impl FakeFolders {
        fn with(folders: Vec<Folder>) -> Arc<Self> {
            Arc::new(Self {
                rows: Mutex::new(folders.into_iter().map(|item| (item.id.clone(), item)).collect()),
                saves: Mutex::new(0),
            })
        }

        fn saves(&self) -> usize {
            *self.saves.lock().unwrap()
        }
    }

    #[async_trait]
    impl PinnedFolderRepositoryPort for FakeFolders {
        async fn get(&self, folder_id: &str) -> Result<Option<Folder>, DomainError> {
            Ok(self
                .rows
                .lock()
                .unwrap()
                .get(folder_id)
                .filter(|row| !row.is_deleted())
                .cloned())
        }

        async fn save(&self, folder: &Folder) -> Result<(), DomainError> {
            *self.saves.lock().unwrap() += 1;
            self.rows.lock().unwrap().insert(folder.id.clone(), folder.clone());
            Ok(())
        }

        async fn max_pin_position(&self, space_id: &str) -> Result<Option<f64>, DomainError> {
            Ok(self
                .rows
                .lock()
                .unwrap()
                .values()
                .filter(|row| row.space_id == space_id)
                .filter_map(|row| row.pin_position)
                .reduce(f64::max))
        }

        async fn list_pinned(&self, scope: &SpaceScope) -> Result<Vec<PinnedFolder>, DomainError> {
            let mut live: Vec<Folder> = self
                .rows
                .lock()
                .unwrap()
                .values()
                .filter(|row| row.pin_position.is_some() && !row.is_deleted() && scope.includes(&row.space_id))
                .cloned()
                .collect();
            live.sort_by(|a, b| {
                a.pin_position
                    .partial_cmp(&b.pin_position)
                    .unwrap()
                    .then_with(|| a.id.cmp(&b.id))
            });
            Ok(live
                .into_iter()
                .map(|folder| PinnedFolder { folder, item_count: 0 })
                .collect())
        }
    }

    #[derive(Default)]
    struct FakeAssets {
        calls: Mutex<Vec<(AssetMode, i64, bool)>>,
    }

    #[async_trait]
    impl RecentAssetsPort for FakeAssets {
        async fn list_recent(
            &self,
            mode: AssetMode,
            limit: i64,
            favorite_only: bool,
            _scope: &SpaceScope,
        ) -> Result<Vec<Asset>, DomainError> {
            self.calls.lock().unwrap().push((mode, limit, favorite_only));
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn pin_without_position_goes_last_and_is_idempotent() {
        let trashed = Folder {
            pin_position: Some(7.0),
            ..folder("folder_t").mark_deleted(now())
        };
        let folders = FakeFolders::with(vec![folder("folder_a"), folder("folder_b"), trashed]);
        let use_cases = DriveQuickAccessUseCases::new(folders.clone(), Arc::new(FakeAssets::default()));

        // After the trashed pin too.
        assert_eq!(use_cases.pin("folder_a", None).await.unwrap().pin_position, Some(8.0));
        assert_eq!(use_cases.pin("folder_b", None).await.unwrap().pin_position, Some(9.0));
        let saves = folders.saves();
        assert_eq!(use_cases.pin("folder_a", None).await.unwrap().pin_position, Some(8.0));
        assert_eq!(folders.saves(), saves);
        assert_eq!(
            use_cases.pin("folder_b", Some(7.5)).await.unwrap().pin_position,
            Some(7.5)
        );
        let pinned = folders.list_pinned(&SpaceScope::default()).await.unwrap();
        assert_eq!(
            pinned.iter().map(|item| item.folder.id.as_str()).collect::<Vec<_>>(),
            ["folder_b", "folder_a"]
        );
        assert_eq!(use_cases.unpin("folder_b").await.unwrap().pin_position, None);
        assert_eq!(
            use_cases.pin("folder_t", None).await.unwrap_err().code,
            "folder_not_found"
        );
        assert_eq!(
            use_cases.unpin("folder_missing").await.unwrap_err().code,
            "folder_not_found"
        );
        assert_eq!(
            use_cases.pin("folder_a", Some(f64::NAN)).await.unwrap_err().code,
            "validation_failed"
        );
    }

    #[tokio::test]
    async fn quick_access_clamps_limits_and_reads_drive_mode_only() {
        let assets = Arc::new(FakeAssets::default());
        let use_cases = DriveQuickAccessUseCases::new(FakeFolders::with(Vec::new()), assets.clone());

        use_cases.quick_access(0, 500, &SpaceScope::default()).await.unwrap();

        assert_eq!(
            *assets.calls.lock().unwrap(),
            vec![(AssetMode::Drive, 1, false), (AssetMode::Drive, 50, true)]
        );
        assert_eq!(clamp_quick_access_limit(8), 8);
    }
}
