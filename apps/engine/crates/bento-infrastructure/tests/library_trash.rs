//! Trash lifecycle through the real storage pipeline components (local storage, migrated SQLite data dir).
//!
//! The remote-deletion and vault-unavailable
//! cases are covered with fakes in `bento-application/src/trash.rs` (`purge_deletes_remote_parts_and_local_copies`,
//! `unavailable_remote_defers_the_item_and_queues_a_retry`); here the catalog, local files and cache run for real.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bento_application::drive::CreateFolderCommand;
use bento_application::ingestion::assets::UploadedAssetFile;
use bento_application::storage_pipeline::RemoteStoreProvider;
use bento_domain::assets::Asset;
use bento_domain::spaces::SpaceScope;
use bento_domain::storage::{BlobKind, BlobRef};
use bento_domain::trash::TrashItemType;
use bento_infrastructure::db::migrate::run_migrations;
use bento_infrastructure::settings::Settings;
use bento_infrastructure::storage_pipeline::{
    BuildStoragePipelineOptions, StoragePipelineComponents, build_storage_pipeline,
};
use bento_ports::repositories::AssetRepositoryPort;
use chrono::TimeDelta;

struct Library {
    dir: tempfile::TempDir,
    data_dir: PathBuf,
    components: Arc<StoragePipelineComponents>,
}

fn library() -> Library {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    let settings = Settings {
        data_dir: data_dir.to_string_lossy().into_owned(),
        storage_backend: "local".to_owned(),
        ..Settings::default()
    };
    run_migrations(&settings).unwrap();
    let offline: RemoteStoreProvider = Arc::new(|| None);
    let options = BuildStoragePipelineOptions {
        remote: Some(offline),
        ..BuildStoragePipelineOptions::default()
    };
    let components = build_storage_pipeline(&settings, options).unwrap();
    Library {
        dir,
        data_dir,
        components,
    }
}

impl Library {
    async fn upload(&self, name: &str, content: &[u8], folder_id: Option<&str>) -> (Asset, BlobRef) {
        let source = self.dir.path().join("in").join(name);
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, content).unwrap();
        let mut file = UploadedAssetFile::new(&source, name);
        file.folder_id = folder_id.map(str::to_owned);
        let result = self.components.ingestion.upload_file(file).await.unwrap();
        let original = self
            .components
            .blob_refs
            .latest_for_asset(&result.asset.id, BlobKind::Original)
            .await
            .unwrap()
            .expect("original blob ref");
        (result.asset, original)
    }

    async fn folder(&self, name: &str, parent_id: Option<&str>) -> String {
        let command = CreateFolderCommand {
            name: name.to_owned(),
            parent_id: parent_id.map(str::to_owned),
            space_id: None,
        };
        self.components.drive.create_folder(command).await.unwrap().id
    }

    async fn trash_ids(&self) -> Vec<String> {
        let (entries, _) = self
            .components
            .trash
            .list(None, 50, &SpaceScope::default())
            .await
            .unwrap();
        entries.into_iter().map(|entry| entry.item.id).collect()
    }

    fn count(&self, sql: &str, id: &str) -> i64 {
        let connection = rusqlite::Connection::open(self.data_dir.join("db").join("bento.sqlite3")).unwrap();
        connection.query_row(sql, [id], |row| row.get(0)).unwrap()
    }
}

fn ids(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn local_path(library: &Library, blob_ref: &BlobRef) -> PathBuf {
    library.components.local_resolver.resolve(blob_ref).unwrap()
}

fn exists(path: &Path) -> bool {
    path.try_exists().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trash_lists_restores_and_purges_folder_trees_with_their_files() {
    let library = library();
    let trash = &library.components.trash;
    let album = library.folder("Viajes", None).await;
    let nested = library.folder("2024", Some(&album)).await;
    let (loose, loose_ref) = library.upload("nota.txt", b"nota", None).await;
    let (inside, inside_ref) = library.upload("mapa.pdf", b"%PDF mapa", Some(&nested)).await;
    let inside_path = local_path(&library, &inside_ref);
    assert!(exists(&inside_path));

    let deleted = library.components.files.delete_asset(&loose.id).await.unwrap();
    library.components.drive.delete_folder(&album).await.unwrap();
    let (entries, cursor) = trash.list(None, 50, &SpaceScope::default()).await.unwrap();
    assert_eq!(cursor, None);
    let listed: Vec<(String, TrashItemType)> = entries
        .iter()
        .map(|entry| (entry.item.id.clone(), entry.item.type_.clone()))
        .collect();
    assert_eq!(
        listed,
        vec![
            (album.clone(), TrashItemType::Folder),
            (loose.id.clone(), TrashItemType::Asset)
        ]
    );
    let (folder_entry, asset_entry) = (&entries[0], &entries[1]);
    assert_eq!(folder_entry.item.size_bytes, b"%PDF mapa".len() as i64);
    assert_eq!(
        asset_entry.item.purge_at - asset_entry.item.deleted_at,
        TimeDelta::days(30)
    );
    // The catalog keeps microseconds.
    assert_eq!(
        Some(asset_entry.item.deleted_at.timestamp_micros()),
        deleted.deleted_at.map(|at| at.timestamp_micros())
    );

    assert_eq!(trash.restore(&ids(&[&loose.id, "unknown"])).await.unwrap(), 1);
    assert!(
        library
            .components
            .assets
            .get(&loose.id)
            .await
            .unwrap()
            .unwrap()
            .deleted_at
            .is_none()
    );
    assert_eq!(library.trash_ids().await, vec![album.clone()]);

    let result = trash.purge(&ids(&[&album]), true).await.unwrap();
    assert_eq!((result.purged, result.deferred), (1, Vec::<String>::new()));
    assert!(!exists(&inside_path));
    assert_eq!(
        library.count("SELECT count(*) FROM assets WHERE id = ?1", &inside.id),
        0
    );
    assert_eq!(
        library.count("SELECT count(*) FROM blob_refs WHERE id = ?1", &inside_ref.id),
        0
    );
    assert_eq!(library.count("SELECT count(*) FROM folders WHERE id = ?1", &album), 0);
    assert_eq!(library.count("SELECT count(*) FROM folders WHERE id = ?1", &nested), 0);
    assert!(library.trash_ids().await.is_empty());
    // The restored file kept its local copy.
    assert!(exists(&local_path(&library, &loose_ref)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retention_purges_only_expired_items_and_empty_purges_everything() {
    let library = library();
    let components = &library.components;
    let (old, old_ref) = library.upload("old.txt", b"old", None).await;
    let (recent, _) = library.upload("recent.txt", b"recent", None).await;
    let (keep, _) = library.upload("keep.txt", b"keep", None).await;
    let old_path = local_path(&library, &old_ref);
    let mut deleted = components.files.delete_asset(&old.id).await.unwrap();
    deleted.deleted_at = deleted.deleted_at.map(|at| at - TimeDelta::days(31));
    components.assets.save(&deleted).await.unwrap();
    components.files.delete_asset(&recent.id).await.unwrap();

    let result = components.trash.purge_expired(100).await.unwrap();

    assert_eq!(result.purged, 1);
    assert!(!exists(&old_path));
    assert_eq!(library.trash_ids().await, vec![recent.id.clone()]);
    assert_eq!(components.trash.empty(&SpaceScope::default()).await.unwrap().purged, 1);
    assert!(library.trash_ids().await.is_empty());
    assert!(components.assets.get(&keep.id).await.unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn purging_keeps_local_files_shared_with_another_asset() {
    let library = library();
    let components = &library.components;
    let (first, first_ref) = library.upload("a.txt", b"same bytes", None).await;
    components.files.delete_asset(&first.id).await.unwrap();
    // Re-uploading trashed bytes restores the trashed asset, so the second live asset sharing the local blob arrives
    // like a peer-synced copy: its own row and blob ref, same object key.
    let mut second = first.clone();
    second.id = components.assets.next_id().await.unwrap();
    second.filename = "b.txt".to_owned();
    second.deleted_at = None;
    components.assets.add(&second).await.unwrap();
    let second_ref = BlobRef {
        id: format!("{}-copy", first_ref.id),
        asset_id: Some(second.id.clone()),
        ..first_ref.clone()
    };
    components.blob_refs.add(&second_ref).await.unwrap();
    assert_eq!(second_ref.object_key, first_ref.object_key);

    components.trash.purge(&ids(&[&first.id]), true).await.unwrap();

    assert_eq!(std::fs::read(local_path(&library, &second_ref)).unwrap(), b"same bytes");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restoring_an_item_whose_folder_is_still_trashed_moves_it_to_the_root() {
    let library = library();
    let components = &library.components;
    let folder = library.folder("Docs", None).await;
    let child = library.folder("Sub", Some(&folder)).await;
    let (asset, _) = library.upload("a.txt", b"a", Some(&child)).await;
    components.files.delete_asset(&asset.id).await.unwrap();
    components.drive.delete_folder(&child).await.unwrap();
    components.drive.delete_folder(&folder).await.unwrap();

    assert_eq!(components.trash.restore(&ids(&[&asset.id, &child])).await.unwrap(), 2);
    assert_eq!(
        library.count(
            "SELECT count(*) FROM folders WHERE id = ?1 AND parent_id IS NULL AND deleted_at IS NULL",
            &child
        ),
        1
    );
    let restored = components.assets.get(&asset.id).await.unwrap().unwrap();
    assert_eq!(restored.folder_id.as_deref(), Some(child.as_str()));
    assert!(restored.deleted_at.is_none());
}
