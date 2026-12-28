//! D4: a phone photo edited in place becomes one item.
//!
//! The new asset (already ingested) inherits favorite, albums, folder, placement and capture time of the old one;
//! the old asset goes to the Papelera with `replaced_by` pointing at the new one (restorable for the trash retention).

use std::sync::Arc;

use serde_json::json;

use bento_domain::assets::Asset;
use bento_domain::errors::DomainError;
use bento_domain::manifest::{ManifestEntityType, ManifestEventType};
use bento_domain::photo_layout::unique_filename;
use bento_domain::spaces::{SpaceScope, require_same_space};
use bento_ports::manifest::ManifestJournalPort;
use bento_ports::repositories::{AlbumRepositoryPort, AssetRepositoryPort, AssetSourceRepositoryPort, ClockPort};

use crate::photo_placement::object;

const ALBUM_PAGE: i64 = 200;

pub struct PhotoVersionService {
    assets: Arc<dyn AssetRepositoryPort>,
    albums: Arc<dyn AlbumRepositoryPort>,
    sources: Arc<dyn AssetSourceRepositoryPort>,
    manifest: Arc<dyn ManifestJournalPort>,
    clock: Arc<dyn ClockPort>,
}

impl PhotoVersionService {
    pub fn new(
        assets: Arc<dyn AssetRepositoryPort>,
        albums: Arc<dyn AlbumRepositoryPort>,
        sources: Arc<dyn AssetSourceRepositoryPort>,
        manifest: Arc<dyn ManifestJournalPort>,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        Self {
            assets,
            albums,
            sources,
            manifest,
            clock,
        }
    }

    /// Returns the new asset as saved, or `None` when the old or the new one was purged meanwhile. `old` and `new` must
    /// be different assets of the same space.
    ///
    /// The assets themselves change in one atomic step of the repository, which reads the inherited fields from the
    /// stored old asset and leaves the rest as stored: the new asset's thumbnail, OCR and embedding jobs are already
    /// running, and a copy of either asset read earlier could be stale.
    pub async fn replace_with_edit(&self, old: &Asset, new: &Asset) -> Result<Option<Asset>, DomainError> {
        if old.id == new.id {
            return Ok(Some(new.clone()));
        }
        require_same_space(&old.space_id, &new.space_id)?;
        let mut taken = self
            .assets
            .names_in_folder(old.folder_id.as_deref(), &old.space_id)
            .await?;
        taken.remove(&old.filename);
        if new.folder_id == old.folder_id {
            taken.remove(&new.filename);
        }
        // The edit is the same item: it keeps the old name (ingestion renamed it "… (2)" while the old one
        // still held it), including a rename made in Bento.
        let filename = unique_filename(&old.filename, &taken);
        // Albums and sources first: copying them again is harmless, and the old asset goes to the trash last, so a
        // retry after a failure here still finds it live and does it all again.
        self.copy_albums(&old.id, new).await?;
        self.sources.copy(&old.id, &new.id).await?;
        let Some(replacement) = self
            .assets
            .replace_with_edit(&old.id, &new.id, &filename, self.clock.now())
            .await?
        else {
            return Ok(None);
        };
        let inherited = replacement.asset;
        self.manifest
            .append(
                ManifestEventType::AssetUpdated,
                ManifestEntityType::Asset,
                &inherited.id,
                object(json!({
                    "folder_id": inherited.folder_id,
                    "filename": inherited.filename,
                    "favorite": inherited.favorite,
                    "placement": inherited.placement.as_str(),
                })),
            )
            .await?;
        if replacement.trashed_old {
            self.manifest
                .append(
                    ManifestEventType::AssetDeleted,
                    ManifestEntityType::Asset,
                    &old.id,
                    object(json!({ "replaced_by": inherited.id })),
                )
                .await?;
        }
        Ok(Some(inherited))
    }

    async fn copy_albums(&self, old_id: &str, new: &Asset) -> Result<(), DomainError> {
        let new_id = new.id.as_str();
        let scope = SpaceScope::one(new.space_id.as_str());
        let mut cursor: Option<String> = None;
        loop {
            let (albums, next) = self.albums.list(cursor.as_deref(), ALBUM_PAGE, &scope).await?;
            for album in albums {
                if !album.asset_ids.contains(old_id) {
                    continue;
                }
                let now = self.clock.now();
                let mut updated = album.add_asset(new_id, now)?;
                if album.cover_asset_id.as_deref() == Some(old_id) {
                    updated = updated.with_cover(Some(new_id), now)?;
                }
                self.albums.save(&updated).await?;
            }
            cursor = next;
            if cursor.is_none() {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photo_placement::test_fakes::*;
    use bento_domain::assets::ProcessingState;
    use bento_domain::photo_layout::Placement;
    use bento_domain::photos::Album;
    use bento_domain::spaces::PERSONAL_SPACE_ID;
    use chrono::{DateTime, Utc};

    fn now() -> DateTime<Utc> {
        at(2026, 11, 29, 12, 0)
    }

    #[tokio::test]
    async fn replace_with_edit_keeps_the_old_name_instead_of_the_collision_suffix() {
        let old = photo(
            "old",
            now(),
            PhotoOptions {
                folder_id: Some("folder_mine"),
                ..Default::default()
            },
        );
        let mut new = photo(
            "new",
            now(),
            PhotoOptions {
                folder_id: Some("folder_mine"),
                sha: 'b',
                ..Default::default()
            },
        );
        new.filename = "IMG_1 (2).jpg".to_string();
        let assets = Assets::with(vec![old.clone(), new.clone()]);
        let versions = PhotoVersionService::new(
            assets,
            Albums::with(vec![]),
            Sources::new(),
            Manifest::new(),
            Clock::at(now()),
        );

        let result = versions.replace_with_edit(&old, &new).await.unwrap().unwrap();

        assert_eq!(result.filename, "IMG_1.jpg");
    }

    #[tokio::test]
    async fn replace_with_edit_inherits_and_trashes_old() {
        let mut old = photo(
            "old",
            now(),
            PhotoOptions {
                folder_id: Some("folder_mine"),
                placement: Placement::Manual,
                ..Default::default()
            },
        );
        old.favorite = true;
        let mut new = photo(
            "new",
            now(),
            PhotoOptions {
                folder_id: Some("fld_other"),
                sha: 'b',
                taken_local: Some("2026-11-30T08:00:00.000000"),
                ..Default::default()
            },
        );
        new.metadata.width = Some(4000);
        let assets = Assets::with(vec![old.clone(), new.clone()]);
        let album = Album {
            id: "al".to_string(),
            title: "Viaje".to_string(),
            asset_ids: ["old".to_string()].into_iter().collect(),
            created_at: now(),
            updated_at: now(),
            deleted_at: None,
            cover_asset_id: Some("old".to_string()),
            space_id: PERSONAL_SPACE_ID.to_string(),
        };
        let (albums, sources, manifest) = (Albums::with(vec![album]), Sources::new(), Manifest::new());
        let versions = PhotoVersionService::new(
            assets.clone(),
            albums.clone(),
            sources.clone(),
            manifest.clone(),
            Clock::at(now()),
        );

        let result = versions.replace_with_edit(&old, &new).await.unwrap().unwrap();

        assert!(result.favorite);
        assert_eq!(result.folder_id.as_deref(), Some("folder_mine"));
        assert_eq!(result.placement, Placement::Manual);
        assert_eq!(result.filename, "IMG_1.jpg");
        assert_eq!(result.metadata.taken_local, old.metadata.taken_local);
        assert_eq!(result.metadata.taken_source, old.metadata.taken_source);
        assert_eq!(result.metadata.width, Some(4000));
        let stored = albums.by_id.lock()["al"].clone();
        assert!(stored.asset_ids.contains("old") && stored.asset_ids.contains("new"));
        assert_eq!(stored.asset_ids.len(), 2);
        assert_eq!(stored.cover_asset_id.as_deref(), Some("new"));
        assert_eq!(
            sources.copies.lock().clone(),
            vec![("old".to_string(), "new".to_string())]
        );
        let trashed = assets.get_now("old").unwrap();
        assert_eq!(trashed.deleted_at, Some(now()));
        assert_eq!(trashed.replaced_by.as_deref(), Some("new"));
        let last = manifest.events.lock().last().cloned().unwrap();
        assert_eq!(
            (last.0, last.1, last.2.as_str()),
            (ManifestEventType::AssetDeleted, ManifestEntityType::Asset, "old")
        );
    }

    #[tokio::test]
    async fn replace_with_edit_keeps_what_changed_since_the_copies_were_read() {
        let old = photo(
            "old",
            now(),
            PhotoOptions {
                folder_id: Some("folder_mine"),
                ..Default::default()
            },
        );
        let mut new = photo(
            "new",
            now(),
            PhotoOptions {
                folder_id: Some("folder_mine"),
                sha: 'b',
                ..Default::default()
            },
        );
        new.processing_state = ProcessingState::ThumbnailPending;
        let assets = Assets::with(vec![old.clone(), new.clone()]);
        // After the caller read both copies: the new photo's jobs finished, and the old one was made a favorite.
        {
            let mut by_id = assets.by_id.lock();
            let stored_new = by_id.get_mut("new").unwrap();
            stored_new.processing_state = ProcessingState::Indexed;
            stored_new.metadata.thumbhash = Some("aGFzaA==".to_string());
            by_id.get_mut("old").unwrap().favorite = true;
        }
        let versions = PhotoVersionService::new(
            assets.clone(),
            Albums::with(vec![]),
            Sources::new(),
            Manifest::new(),
            Clock::at(now()),
        );

        let result = versions.replace_with_edit(&old, &new).await.unwrap().unwrap();

        assert_eq!(result, assets.get_now("new").unwrap());
        assert_eq!(result.processing_state, ProcessingState::Indexed);
        assert_eq!(result.metadata.thumbhash.as_deref(), Some("aGFzaA=="));
        assert!(result.favorite);
        assert_eq!(assets.get_now("old").unwrap().replaced_by.as_deref(), Some("new"));
    }

    #[tokio::test]
    async fn replace_with_edit_only_relinks_an_old_version_trashed_meanwhile() {
        let old = photo("old", now(), PhotoOptions::default());
        let new = photo(
            "new",
            now(),
            PhotoOptions {
                sha: 'b',
                ..Default::default()
            },
        );
        let assets = Assets::with(vec![old.clone(), new.clone()]);
        let earlier = now() - chrono::Duration::minutes(1);
        assets.by_id.lock().get_mut("old").unwrap().deleted_at = Some(earlier);
        let manifest = Manifest::new();
        let versions = PhotoVersionService::new(
            assets.clone(),
            Albums::with(vec![]),
            Sources::new(),
            manifest.clone(),
            Clock::at(now()),
        );

        versions.replace_with_edit(&old, &new).await.unwrap().unwrap();

        let stored_old = assets.get_now("old").unwrap();
        assert_eq!(stored_old.deleted_at, Some(earlier));
        assert_eq!(stored_old.replaced_by.as_deref(), Some("new"));
        let events = manifest.events.lock().clone();
        assert!(events.iter().all(|event| event.0 != ManifestEventType::AssetDeleted));
    }

    #[tokio::test]
    async fn replace_with_edit_does_not_bring_back_a_purged_version() {
        let old = photo("old", now(), PhotoOptions::default());
        let new = photo(
            "new",
            now(),
            PhotoOptions {
                sha: 'b',
                ..Default::default()
            },
        );
        let assets = Assets::with(vec![old.clone()]);
        let versions = PhotoVersionService::new(
            assets.clone(),
            Albums::with(vec![]),
            Sources::new(),
            Manifest::new(),
            Clock::at(now()),
        );

        assert_eq!(versions.replace_with_edit(&old, &new).await.unwrap(), None);
        assert_eq!(assets.get_now("new"), None);
        assert_eq!(assets.get_now("old"), Some(old));
    }
}
