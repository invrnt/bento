//! The inbox over the fake cloud, real SQLite stores and the real upload ingestion.

use std::path::Path;
use std::sync::Arc;

use chrono::Duration;
use serde_json::{Value, json};

use bento_adapters::fake_telegram::{DocumentUpload, PostMessageOptions};
use bento_adapters::jobs::SQLiteJobQueue;
use bento_adapters::repositories::SQLiteAssetRepository;
use bento_adapters::telegram_mtproto::vault_state::SQLiteInboxItems;
use bento_application::inbox::{InboxService, IngestionPort};
use bento_domain::assets::AssetOrigin;
use bento_domain::jobs::{Job, JobType};
use bento_infrastructure::mtproto::wiring::WiredInboxItems;
use bento_ports::inbox::InboxState;
use bento_ports::jobs::JobQueuePort;
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::repositories::AssetRepositoryPort;
use bento_ports::telegram::VaultTransportPort;

use crate::support::{VaultDevice, local_ingestion, make_vault_device};

struct Inbox {
    service: InboxService,
    jobs: Arc<SQLiteJobQueue>,
    items: Arc<WiredInboxItems>,
}

fn inbox(device: &VaultDevice, keep_hours: i64) -> Inbox {
    let jobs = Arc::new(SQLiteJobQueue::new(device.db.clone(), device.clock.clone()));
    let items = Arc::new(WiredInboxItems(SQLiteInboxItems::new(device.db.clone())));
    let transport: Arc<dyn VaultTransportPort> = device.transport.clone();
    let ingestion: Arc<dyn IngestionPort> = local_ingestion(device);
    let service = InboxService::new(
        device.vault.clone(),
        Arc::new(move || Ok(Some(transport.clone()))),
        items.clone(),
        device.state.clone(),
        jobs.clone(),
        device.devices.clone(),
        ingestion,
        device.clock.clone(),
        device.data_dir.join("cache").join("telegram").join("inbox"),
        keep_hours,
    );
    Inbox { service, jobs, items }
}

async fn queued(jobs: &SQLiteJobQueue) -> Vec<Job> {
    let (items, _) = jobs.list(None, 100).await.unwrap();
    items
        .into_iter()
        .filter(|job| job.type_ == JobType::InboxImport)
        .collect()
}

async fn queued_ids(jobs: &SQLiteJobQueue) -> Vec<i64> {
    queued(jobs)
        .await
        .iter()
        .map(|job| job.payload["message_id"].as_i64().unwrap())
        .collect()
}

async fn ready(root: &Path, name: &str) -> VaultDevice {
    let device = make_vault_device(root, &root.join("cloud"), name);
    device.sign_in().await;
    device.vault.create().await.unwrap();
    device
}

fn post(device: &VaultDevice, inbox_id: i64, data: &[u8], filename: &str) -> i64 {
    device
        .cloud()
        .post_message(
            inbox_id,
            &PostMessageOptions {
                document: Some(DocumentUpload::from_bytes(data.to_vec(), filename)),
                date: Some(device.clock.now()),
                ..PostMessageOptions::default()
            },
            None,
        )
        .unwrap()
        .id
}

fn reactions(device: &VaultDevice, inbox_id: i64, message_id: i64) -> Vec<String> {
    device
        .cloud()
        .message(inbox_id, message_id, None)
        .unwrap()
        .unwrap()
        .reactions
}

#[tokio::test]
async fn inbox_lifecycle_import_react_and_delete_after_the_keep_window() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready(tmp.path(), "desk").await;
    let inbox_id = device.vault.require().await.unwrap().layout.inbox_channel_id;
    let Inbox { service, jobs, items } = inbox(&device, 24);
    let photo = post(&device, inbox_id, b"\xff\xd8 forwarded photo", "foto.jpg");
    device
        .cloud()
        .post_message(
            inbox_id,
            &PostMessageOptions {
                text: Some("just a comment".to_string()),
                ..PostMessageOptions::default()
            },
            None,
        )
        .unwrap();

    assert_eq!(service.scan().await.unwrap(), 1);
    assert_eq!(service.scan().await.unwrap(), 0); // recorded: never queued twice
    let mut found = queued(&jobs).await;
    assert_eq!(found.len(), 1);
    let job = found.remove(0);
    assert_eq!(
        Value::Object(job.payload.clone()),
        json!({"message_id": photo, "filename": "foto.jpg", "mime_type": "image/jpeg"})
    );
    assert_eq!(reactions(&device, inbox_id, photo), vec!["👀".to_string()]);

    let asset_id = service.import_item(&job).await.unwrap();

    let asset = SQLiteAssetRepository::new(device.db.clone())
        .get(&asset_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(asset.filename, "foto.jpg");
    // Telegram API terms: files from Telegram never feed OCR or embeddings.
    assert_eq!(asset.origin, Some(AssetOrigin::TelegramInbox));
    assert!(!asset.ai_indexing_allowed());
    assert_eq!(reactions(&device, inbox_id, photo), vec!["✅".to_string()]);
    let record = items.0.get(photo).await.unwrap().unwrap();
    assert_eq!(record.state, InboxState::Done);
    assert_eq!(record.asset_id.as_deref(), Some(asset_id.as_str()));
    assert_eq!(service.import_item(&job).await.unwrap(), asset_id); // idempotent on retries

    assert_eq!(service.cleanup().await.unwrap(), 0);
    device.clock.advance(Duration::hours(25));
    assert_eq!(service.cleanup().await.unwrap(), 1);
    assert!(device.cloud().message(inbox_id, photo, None).unwrap().is_none());
    assert_eq!(items.0.get(photo).await.unwrap().unwrap().state, InboxState::Deleted);
}

#[tokio::test]
async fn zero_keep_hours_deletes_right_after_import() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready(tmp.path(), "desk").await;
    let inbox_id = device.vault.require().await.unwrap().layout.inbox_channel_id;
    let Inbox { service, jobs, .. } = inbox(&device, 0);
    let message_id = post(&device, inbox_id, b"%PDF-1.4 recibo", "recibo.pdf");
    service.scan().await.unwrap();
    let job = queued(&jobs).await.remove(0);

    service.import_item(&job).await.unwrap();

    assert!(device.cloud().message(inbox_id, message_id, None).unwrap().is_none());
}

#[tokio::test]
async fn reactions_fall_back_when_the_channel_restricts_them() {
    let tmp = tempfile::tempdir().unwrap();
    let device = ready(tmp.path(), "desk").await;
    let inbox_id = device.vault.require().await.unwrap().layout.inbox_channel_id;
    let Inbox { service, jobs, items } = inbox(&device, 24);
    device.hooks().allowed_reaction = Some("👍".to_string());
    let message_id = post(&device, inbox_id, b"\xff\xd8 photo", "a.jpg");
    service.scan().await.unwrap();
    let job = queued(&jobs).await.remove(0);
    service.import_item(&job).await.unwrap();

    assert_eq!(reactions(&device, inbox_id, message_id), vec!["👍".to_string()]);
    assert_eq!(items.0.get(message_id).await.unwrap().unwrap().state, InboxState::Done);
}

#[tokio::test]
async fn devices_of_one_account_import_each_item_once() {
    let tmp = tempfile::tempdir().unwrap();
    let leader = ready(tmp.path(), "leader").await;
    let context = leader.vault.require().await.unwrap();
    let follower = make_vault_device(tmp.path(), &tmp.path().join("cloud"), "follower");
    follower.sign_in().await;
    follower.vault.install(&context.layout, &context.keyring).await.unwrap();
    let leader_row = leader.devices.list(false).await.unwrap().remove(0);
    let follower_row = follower.devices.list(false).await.unwrap().remove(0);
    // Each device knows the other (the sync engine replicates device rows); the leader joined first.
    let mut joined_later = follower_row.clone();
    joined_later.added_at = leader_row.added_at + Duration::hours(1);
    follower.devices.save(&joined_later).await.unwrap();
    let mut leader_elsewhere = leader_row.clone();
    leader_elsewhere.current = false;
    follower.devices.save(&leader_elsewhere).await.unwrap();
    let mut follower_elsewhere = joined_later.clone();
    follower_elsewhere.current = false;
    leader.devices.save(&follower_elsewhere).await.unwrap();
    let inbox_id = context.layout.inbox_channel_id;
    let leader_inbox = inbox(&leader, 24);
    let follower_inbox = inbox(&follower, 24);

    let fresh = post(&leader, inbox_id, b"\xff\xd8 new", "new.jpg");
    assert_eq!(follower_inbox.service.scan().await.unwrap(), 0); // the follower waits for the leader
    assert_eq!(leader_inbox.service.scan().await.unwrap(), 1);
    follower.clock.advance(Duration::minutes(5));
    assert_eq!(follower_inbox.service.scan().await.unwrap(), 0); // claimed by the leader (👀)
    assert_eq!(
        follower_inbox.items.0.get(fresh).await.unwrap().unwrap().state,
        InboxState::Skipped
    );

    let orphan = post(&leader, inbox_id, b"\xff\xd8 orphan", "orphan.jpg");
    follower.clock.advance(Duration::minutes(5));
    leader.cloud().set_reaction(inbox_id, orphan, "✅", None).unwrap();
    assert_eq!(follower_inbox.service.scan().await.unwrap(), 0); // already handled by another device
    let unclaimed = post(&follower, inbox_id, b"\xff\xd8 late", "late.jpg");
    follower.clock.advance(Duration::minutes(3));
    assert_eq!(follower_inbox.service.scan().await.unwrap(), 1); // the leader is away: the follower steps in
    assert_eq!(queued_ids(&follower_inbox.jobs).await, vec![unclaimed]);
    assert_eq!(queued_ids(&leader_inbox.jobs).await, vec![fresh]);
}
