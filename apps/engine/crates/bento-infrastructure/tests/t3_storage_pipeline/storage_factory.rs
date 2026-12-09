use bento_domain::assets::AssetMetadata;
use bento_domain::storage::{BlobKind, StorageBackend};
use bento_infrastructure::settings::Settings;
use bento_infrastructure::storage::create_blob_store;
use bento_ports::blob_store::StoreOptions;

use crate::support::sha256_hex;

#[tokio::test]
async fn ingestion_blob_store_is_always_local() {
    for backend in ["local", "telegram", "fake"] {
        let tmp = tempfile::tempdir().unwrap();
        let settings = Settings {
            storage_backend: backend.to_owned(),
            data_dir: tmp.path().to_string_lossy().into_owned(),
            ..Settings::default()
        };

        let blob_store = create_blob_store(&settings);

        let source = tmp.path().join("note.txt");
        std::fs::write(&source, b"hola").unwrap();
        let metadata = AssetMetadata::new("note.txt", "text/plain", 4, sha256_hex(b"hola")).unwrap();
        let blob = blob_store
            .store(
                source.to_str().unwrap(),
                None,
                BlobKind::Original,
                &metadata,
                StoreOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(blob.backend, StorageBackend::Local, "{backend}");
        assert!(tmp.path().join("uploads").join(&blob.object_key).is_file(), "{backend}");
        assert!(blob_store.probe().await.unwrap());
    }
}
