//! Sharing a decrypted copy and importing media from chats of the fake cloud.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;

use bento_adapters::fake_telegram::{DocumentUpload, FAKE_USER, PostMessageOptions};
use bento_adapters::jobs::SQLiteJobQueue;
use bento_adapters::repositories::SQLiteAssetRepository;
use bento_adapters::sync::SQLiteSyncStateStore;
use bento_application::inbox::IngestionPort;
use bento_application::ingestion::UploadedAssetFile;
use bento_application::sharing::{ShareVersion, SharingService, TelegramSendTracker};
use bento_application::telegram_import::{ChatsResolver, PAGE_SIZE, TelegramImportService};
use bento_domain::activity::TelegramSendState;
use bento_domain::assets::AssetOrigin;
use bento_domain::errors::DomainError;
use bento_domain::jobs::JobType;
use bento_domain::telegram::TelegramChatKind;
use bento_ports::content::AssetContentPort;
use bento_ports::jobs::JobQueuePort;
use bento_ports::telegram::TelegramChatsPort;

use crate::support::{VaultDevice, local_ingestion, make_vault_device};

const CARLOS: i64 = 777_000_002;

struct LocalContent {
    paths: HashMap<String, PathBuf>,
}

#[async_trait]
impl AssetContentPort for LocalContent {
    async fn materialize_original(&self, asset_id: &str) -> Result<PathBuf, DomainError> {
        Ok(self.paths[asset_id].clone())
    }

    async fn read_range(&self, asset_id: &str, start: i64, length: i64) -> Result<Vec<u8>, DomainError> {
        let bytes = std::fs::read(&self.paths[asset_id]).unwrap();
        let start = (start as usize).min(bytes.len());
        let end = (start + length as usize).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }
}

/// Content that is never there: a share that still goes out did not read the file.
struct NoContent;

#[async_trait]
impl AssetContentPort for NoContent {
    async fn materialize_original(&self, _: &str) -> Result<PathBuf, DomainError> {
        Err(DomainError::storage_unavailable("telegram"))
    }

    async fn read_range(&self, _: &str, _: i64, _: i64) -> Result<Vec<u8>, DomainError> {
        Err(DomainError::storage_unavailable("telegram"))
    }
}

fn chats(device: &VaultDevice) -> ChatsResolver {
    let chats: Arc<dyn TelegramChatsPort> = device.runtime.chats.clone();
    Arc::new(move || Ok(Some(chats.clone())))
}

#[tokio::test]
async fn sharing_sends_a_decrypted_copy_with_the_visible_name() {
    let tmp = tempfile::tempdir().unwrap();
    let device = make_vault_device(tmp.path(), &tmp.path().join("cloud"), "desk");
    device.sign_in().await;
    let source = tmp.path().join("upload.tmp");
    std::fs::write(&source, b"factura de luz").unwrap();
    let mut file = UploadedAssetFile::new(&source, "factura.txt");
    file.declared_mime_type = Some("text/plain".to_string());
    let result = local_ingestion(&device).upload_file(file).await.unwrap();
    let cached = tmp.path().join("cache-copy");
    std::fs::write(&cached, b"factura de luz").unwrap();
    let content = Arc::new(LocalContent {
        paths: HashMap::from([(result.asset.id.clone(), cached)]),
    });
    let assets = Arc::new(SQLiteAssetRepository::new(device.db.clone()));
    let sharing = SharingService::new(
        assets.clone(),
        Arc::new(move || content.clone() as Arc<dyn AssetContentPort>),
        chats(&device),
    );

    sharing
        .share(&result.asset.id, CARLOS, Some("  Para ti "), ShareVersion::Original)
        .await
        .unwrap();

    let cloud = device.cloud();
    let message = cloud.read_chat(CARLOS, None).unwrap().1.pop().unwrap();
    assert_eq!(message.media.as_ref().unwrap().filename, "factura.txt");
    assert_eq!(message.text.as_deref(), Some("Para ti"));
    assert_eq!(
        std::fs::read(cloud.document_path(CARLOS, message.id, None).unwrap()).unwrap(),
        b"factura de luz"
    );
    assert_eq!(
        sharing
            .share("asset_missing", CARLOS, None, ShareVersion::Original)
            .await
            .unwrap_err()
            .code,
        "asset_not_found"
    );
    let long = "x".repeat(1025);
    assert_eq!(
        sharing
            .share(&result.asset.id, CARLOS, Some(&long), ShareVersion::Original)
            .await
            .unwrap_err()
            .code,
        "validation_failed"
    );
    let offline = SharingService::new(
        assets,
        Arc::new(|| Arc::new(LocalContent { paths: HashMap::new() }) as Arc<dyn AssetContentPort>),
        Arc::new(|| Ok(None)),
    );
    assert_eq!(
        offline
            .share(&result.asset.id, CARLOS, None, ShareVersion::Original)
            .await
            .unwrap_err()
            .code,
        "storage_unavailable"
    );
}

#[tokio::test]
async fn import_lists_media_queues_a_job_and_dedupes() {
    let tmp = tempfile::tempdir().unwrap();
    let device = make_vault_device(tmp.path(), &tmp.path().join("cloud"), "desk");
    device.sign_in().await;
    device.vault.create().await.unwrap();
    let jobs = Arc::new(SQLiteJobQueue::new(device.db.clone(), device.clock.clone()));
    let ingestion: Arc<dyn IngestionPort> = local_ingestion(&device);
    let service = TelegramImportService::new(
        chats(&device),
        jobs.clone(),
        Some(ingestion),
        Some(device.data_dir.join("cache").join("telegram").join("import")),
    );
    let me = FAKE_USER.user_id;

    let listed = service.list_chats(None, 30).await.unwrap();
    assert_eq!(listed[0].kind, TelegramChatKind::Saved);
    assert_eq!(listed[0].id, me);
    assert!(listed.iter().all(|chat| !chat.title.starts_with("Bento ·")));
    let page = service.list_media(me, None, "all").await.unwrap();
    let names: Vec<&str> = page.items.iter().map(|item| item.filename.as_str()).collect();
    assert_eq!(names, vec!["atardecer.jpg", "recibo-cafe.pdf"]);
    assert!(page.next_cursor.is_none());
    assert_eq!(
        service.list_media(me, None, "photo").await.unwrap().items[0].filename,
        "atardecer.jpg"
    );
    assert_eq!(
        service.list_media(me, Some("abc"), "all").await.unwrap_err().code,
        "validation_failed"
    );
    assert_eq!(
        service.enqueue(me, &[], false, None).await.unwrap_err().code,
        "validation_failed"
    );
    assert_eq!(
        service.enqueue(me, &[999], false, None).await.unwrap_err().code,
        "validation_failed"
    );

    let queued = service.enqueue(me, &[], true, None).await.unwrap();
    assert_eq!(queued.queued, 2);
    let job = jobs.get(&queued.job_id).await.unwrap().unwrap();
    assert_eq!(job.type_, JobType::TelegramImport);

    let result = service.run(&job).await.unwrap();

    assert_eq!((result.imported, result.duplicates, result.failed), (2, 0, 0));
    let imported: HashMap<String, Option<AssetOrigin>> = SQLiteAssetRepository::new(device.db.clone())
        .list_live(None, 100)
        .unwrap()
        .into_iter()
        .map(|asset| (asset.filename, asset.origin))
        .collect();
    assert_eq!(
        imported,
        HashMap::from([
            ("atardecer.jpg".to_string(), Some(AssetOrigin::TelegramImport)),
            ("recibo-cafe.pdf".to_string(), Some(AssetOrigin::TelegramImport)),
        ])
    );
    let queued_types: Vec<JobType> = jobs
        .list(None, 50)
        .await
        .unwrap()
        .0
        .into_iter()
        .map(|job| job.type_)
        .collect();
    assert!(!queued_types.contains(&JobType::Ocr));
    assert!(!queued_types.contains(&JobType::Embedding));
    let again = service.run(&job).await.unwrap();
    assert_eq!((again.imported, again.duplicates), (0, 2));
    // Original messages are untouched.
    let (_, messages) = device.cloud().read_chat(me, None).unwrap();
    assert_eq!(messages.iter().filter(|message| message.media.is_some()).count(), 2);
    assert_eq!(service.enqueue(CARLOS, &[2], false, None).await.unwrap().queued, 1);
}

#[tokio::test]
async fn import_pages_through_long_chats() {
    let tmp = tempfile::tempdir().unwrap();
    let device = make_vault_device(tmp.path(), &tmp.path().join("cloud"), "desk");
    device.sign_in().await;
    let cloud = device.cloud();
    for index in 0..PAGE_SIZE + 5 {
        cloud
            .post_message(
                CARLOS,
                &PostMessageOptions {
                    document: Some(DocumentUpload::from_bytes(
                        format!("nota {index}").into_bytes(),
                        format!("nota-{index}.txt"),
                    )),
                    ..PostMessageOptions::default()
                },
                None,
            )
            .unwrap();
    }
    let service = TelegramImportService::new(
        chats(&device),
        Arc::new(SQLiteJobQueue::new(device.db.clone(), device.clock.clone())),
        None,
        None,
    );

    let first = service.list_media(CARLOS, None, "all").await.unwrap();
    assert_eq!(first.items.len() as i64, PAGE_SIZE);
    let cursor = first.next_cursor.clone().unwrap();
    let second = service.list_media(CARLOS, Some(&cursor), "all").await.unwrap();
    let first_ids: HashSet<i64> = first.items.iter().map(|item| item.message_id).collect();
    assert!(second.items.iter().all(|item| !first_ids.contains(&item.message_id)));
    assert_eq!(
        service.enqueue(CARLOS, &[], true, None).await.unwrap().queued,
        PAGE_SIZE + 5 + 2
    );
}

#[tokio::test]
async fn a_second_share_reuses_telegrams_copy_until_it_is_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let device = make_vault_device(tmp.path(), &tmp.path().join("cloud"), "desk");
    device.sign_in().await;
    let source = tmp.path().join("upload.tmp");
    std::fs::write(&source, b"video largo").unwrap();
    let result = local_ingestion(&device)
        .upload_file(UploadedAssetFile::new(&source, "paseo.bin"))
        .await
        .unwrap();
    let cached = tmp.path().join("cache-copy");
    std::fs::write(&cached, b"video largo").unwrap();
    let assets = Arc::new(SQLiteAssetRepository::new(device.db.clone()));
    let copies = Arc::new(SQLiteSyncStateStore::new(device.db.clone()));
    let tracker = Arc::new(TelegramSendTracker::default());
    let with_content = |content: Arc<dyn AssetContentPort>| {
        SharingService::new(assets.clone(), Arc::new(move || content.clone()), chats(&device))
            .with_copies(copies.clone())
            .with_tracker(tracker.clone())
    };
    let readable = with_content(Arc::new(LocalContent {
        paths: HashMap::from([(result.asset.id.clone(), cached)]),
    }));
    let unreadable = with_content(Arc::new(NoContent));
    let me = FAKE_USER.user_id;
    let id = result.asset.id.as_str();

    let first = readable.share(id, CARLOS, None, ShareVersion::Original).await.unwrap();
    let second = unreadable
        .share(id, me, Some("otra vez"), ShareVersion::Original)
        .await
        .unwrap();

    assert!(!first.reused);
    assert!(second.reused);
    let cloud = device.cloud();
    let resent = cloud.read_chat(me, None).unwrap().1.pop().unwrap();
    assert_eq!(resent.media.as_ref().unwrap().filename, "paseo.bin");
    assert_eq!(resent.text.as_deref(), Some("otra vez"));
    assert_eq!(
        std::fs::read(cloud.document_path(me, resent.id, None).unwrap()).unwrap(),
        b"video largo"
    );

    // Deleting the first message only means the next share uploads again.
    let sent = cloud.read_chat(CARLOS, None).unwrap().1.pop().unwrap();
    cloud.delete_messages(CARLOS, &[sent.id], None).unwrap();
    assert_eq!(
        unreadable
            .share(id, CARLOS, None, ShareVersion::Original)
            .await
            .unwrap_err()
            .code,
        "storage_unavailable"
    );
    // Activity shows the failed send for a while; a send that goes through leaves nothing behind.
    let failed = tracker.snapshot();
    assert_eq!(failed.len(), 1);
    assert_eq!(
        (
            failed[0].state,
            failed[0].filename.as_str(),
            failed[0].error_code.as_deref()
        ),
        (TelegramSendState::Failed, "paseo.bin", Some("storage_unavailable"))
    );
    assert!(
        !readable
            .share(id, CARLOS, None, ShareVersion::Original)
            .await
            .unwrap()
            .reused
    );
    assert!(tracker.snapshot().is_empty());
    assert!(
        unreadable
            .share(id, me, None, ShareVersion::Original)
            .await
            .unwrap()
            .reused
    );
    // Without a playback copy there is no lighter version to send.
    assert_eq!(
        readable
            .share(id, CARLOS, None, ShareVersion::Playback)
            .await
            .unwrap_err()
            .code,
        "playback_unavailable"
    );
}

#[tokio::test]
async fn an_imported_document_goes_out_again_from_the_message_it_came_from() {
    let tmp = tempfile::tempdir().unwrap();
    let device = make_vault_device(tmp.path(), &tmp.path().join("cloud"), "desk");
    device.sign_in().await;
    device.vault.create().await.unwrap();
    let jobs = Arc::new(SQLiteJobQueue::new(device.db.clone(), device.clock.clone()));
    let copies = Arc::new(SQLiteSyncStateStore::new(device.db.clone()));
    let ingestion: Arc<dyn IngestionPort> = local_ingestion(&device);
    let service = TelegramImportService::new(
        chats(&device),
        jobs.clone(),
        Some(ingestion),
        Some(device.data_dir.join("cache").join("telegram").join("import")),
    )
    .with_copies(copies.clone());
    let me = FAKE_USER.user_id;
    let queued = service.enqueue(me, &[], true, None).await.unwrap();
    let job = jobs.get(&queued.job_id).await.unwrap().unwrap();
    service.run(&job).await.unwrap();
    let assets = Arc::new(SQLiteAssetRepository::new(device.db.clone()));
    let by_name: HashMap<String, String> = assets
        .list_live(None, 100)
        .unwrap()
        .into_iter()
        .map(|asset| (asset.filename, asset.id))
        .collect();
    let sharing = SharingService::new(
        assets,
        Arc::new(|| Arc::new(NoContent) as Arc<dyn AssetContentPort>),
        chats(&device),
    )
    .with_copies(copies);

    let shared = sharing
        .share(&by_name["recibo-cafe.pdf"], CARLOS, None, ShareVersion::Original)
        .await
        .unwrap();

    assert!(shared.reused);
    let sent = device.cloud().read_chat(CARLOS, None).unwrap().1.pop().unwrap();
    assert_eq!(sent.media.unwrap().filename, "recibo-cafe.pdf");
    // Photos stay compressed in Telegram, so they are not remembered: the original goes out.
    assert_eq!(
        sharing
            .share(&by_name["atardecer.jpg"], CARLOS, None, ShareVersion::Original)
            .await
            .unwrap_err()
            .code,
        "storage_unavailable"
    );
}
