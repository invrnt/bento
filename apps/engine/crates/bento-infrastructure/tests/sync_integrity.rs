//! Edited Sync messages, snapshot digests, op size caps, and clock skew, between devices on the fake cloud.
//!
//! Every device shares one Telegram account, so a removed device whose session is still alive can edit any Sync
//! channel post (even replace its document). Bento never edits Sync messages: an edited one is invalid.
//!

mod sync_support;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use bento_adapters::backup::activity::SQLiteActivitySource;
use bento_adapters::fake_telegram::cloud::FakeTelegramCloud;
use bento_adapters::fake_telegram::model::DocumentUpload;
use bento_application::activity::{ActivityInputs, build_activity};
use bento_application::devices::DeviceService;
use bento_application::drive::CreateFolderCommand;
use bento_application::sync::keys::build_keys_message;
use bento_application::sync::{AssetIndexRecorder, SyncPolicy, SyncStatusService};
use bento_domain::activity::AttentionKind;
use bento_domain::backup::BackupPolicy;
use bento_domain::errors::DomainError;
use bento_domain::security::{SealPurpose, VaultKeyring};
use bento_domain::sync::{SyncEntity, SyncMessageKind, SyncMessageRef};
use bento_domain::sync_index::MAX_INDEX_TEXT_BYTES;
use bento_domain::telegram::{InboxItem, TelegramMediaKind};
use bento_domain::vault::{VaultHeader, VaultLayout};
use bento_ports::repositories::ClockPort;
use bento_ports::telegram::{OnChannel, VaultTransportPort};
use bento_ports::vault::VaultSessionPort;
use chrono::{Duration, Utc};
use parking_lot::Mutex;
use serde_json::{Value, json};
use sync_support::*;

fn cloud_of(root: &Path) -> FakeTelegramCloud {
    FakeTelegramCloud::new(root.join("cloud"))
}

/// What a removed device with a live session can do: edit a Sync post and swap its document.
fn replace_document(cloud: &FakeTelegramCloud, device: &SyncDevice, message_id: i64, payload: &[u8], suffix: &str) {
    let layout = device.vault.layout().unwrap();
    replace_in_channel(cloud, layout.sync_channel_id, message_id, payload, suffix);
}

fn replace_in_channel(cloud: &FakeTelegramCloud, channel_id: i64, message_id: i64, payload: &[u8], suffix: &str) {
    let document = DocumentUpload::from_bytes(payload.to_vec(), format!("swapped{suffix}"))
        .with_mime_type("application/octet-stream")
        .with_kind(TelegramMediaKind::Document);
    cloud
        .edit_message(channel_id, message_id, None, Some(&document), None)
        .unwrap();
}

fn hlc_now(device: &SyncDevice, counter: i64) -> String {
    format!("{:016}-{counter:06}-{}", device.clock.now_ms(), device.device_id())
}

fn status_service(device: &SyncDevice) -> SyncStatusService {
    SyncStatusService::new(
        true,
        device.adapters.state.clone(),
        device.adapters.outbox.clone(),
        device.clock.clone(),
    )
}

fn device_service(device: &SyncDevice) -> DeviceService {
    let clock = device.clock.clone();
    DeviceService::new(
        device.devices(),
        device.vault.clone(),
        device.runtime.account.clone(),
        device.runtime.transport.clone(),
        crypto(),
        Some(Arc::new(move || clock.now())),
    )
}

fn folder(name: &str) -> CreateFolderCommand {
    CreateFolderCommand {
        name: name.into(),
        parent_id: None,
        space_id: None,
    }
}

async fn last_of_kind(device: &SyncDevice, kind: SyncMessageKind) -> i64 {
    list_sync(device)
        .await
        .into_iter()
        .filter(|message| message.kind == kind)
        .map(|message| message.message_id)
        .next_back()
        .unwrap()
}

type AfterList = Box<dyn Fn(&[SyncMessageRef]) + Send + Sync>;

/// The device's transport, recording the message ids whose documents it downloads, with
/// an optional hook that runs after every listing.
struct WatchedTransport {
    inner: Arc<dyn VaultTransportPort>,
    downloads: Mutex<Vec<i64>>,
    after_list: Option<AfterList>,
}

impl WatchedTransport {
    fn new(inner: Arc<dyn VaultTransportPort>, after_list: Option<AfterList>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            downloads: Mutex::new(Vec::new()),
            after_list,
        })
    }

    fn downloads(&self) -> Vec<i64> {
        self.downloads.lock().clone()
    }
}

#[async_trait]
impl VaultTransportPort for WatchedTransport {
    async fn find_vaults(&self) -> Result<Vec<VaultLayout>, DomainError> {
        self.inner.find_vaults().await
    }

    async fn create_vault(&self, vault_id: &str, on_channel: Option<OnChannel>) -> Result<VaultLayout, DomainError> {
        self.inner.create_vault(vault_id, on_channel).await
    }

    async fn read_header_text(&self, layout: &VaultLayout) -> Result<Option<String>, DomainError> {
        self.inner.read_header_text(layout).await
    }

    async fn publish_header_text(&self, layout: &VaultLayout, text: &str) -> Result<i64, DomainError> {
        self.inner.publish_header_text(layout, text).await
    }

    async fn post_sync_document(
        &self,
        layout: &VaultLayout,
        kind: SyncMessageKind,
        payload: &[u8],
    ) -> Result<SyncMessageRef, DomainError> {
        self.inner.post_sync_document(layout, kind, payload).await
    }

    async fn post_sync_text(
        &self,
        layout: &VaultLayout,
        kind: SyncMessageKind,
        text: &str,
    ) -> Result<SyncMessageRef, DomainError> {
        self.inner.post_sync_text(layout, kind, text).await
    }

    async fn list_sync_messages(
        &self,
        layout: &VaultLayout,
        after_message_id: i64,
        limit: i64,
    ) -> Result<Vec<SyncMessageRef>, DomainError> {
        let refs = self.inner.list_sync_messages(layout, after_message_id, limit).await?;
        if let Some(hook) = &self.after_list {
            hook(&refs);
        }
        Ok(refs)
    }

    async fn download_sync_document(
        &self,
        layout: &VaultLayout,
        message_id: i64,
        max_bytes: Option<i64>,
    ) -> Result<Vec<u8>, DomainError> {
        self.downloads.lock().push(message_id);
        self.inner.download_sync_document(layout, message_id, max_bytes).await
    }

    async fn delete_sync_messages(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
        self.inner.delete_sync_messages(layout, message_ids).await
    }

    async fn wait_for_activity(&self, layout: &VaultLayout, timeout_seconds: f64) -> Result<bool, DomainError> {
        self.inner.wait_for_activity(layout, timeout_seconds).await
    }

    async fn list_inbox(
        &self,
        layout: &VaultLayout,
        after_message_id: i64,
        limit: i64,
    ) -> Result<Vec<InboxItem>, DomainError> {
        self.inner.list_inbox(layout, after_message_id, limit).await
    }

    async fn download_inbox_item(
        &self,
        layout: &VaultLayout,
        message_id: i64,
        destination: &Path,
    ) -> Result<PathBuf, DomainError> {
        self.inner.download_inbox_item(layout, message_id, destination).await
    }

    async fn react_inbox_item(&self, layout: &VaultLayout, message_id: i64, emoji: &str) -> Result<(), DomainError> {
        self.inner.react_inbox_item(layout, message_id, emoji).await
    }

    async fn delete_inbox_items(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
        self.inner.delete_inbox_items(layout, message_ids).await
    }
}

/// Count `device`'s document downloads from now on (rebuilds its engine over a watched transport).
fn count_downloads(device: &mut SyncDevice) -> Arc<WatchedTransport> {
    let watched = WatchedTransport::new(device.runtime.transport.clone(), None);
    device.rebuild_engine(EngineSetup {
        transport: Some(watched.clone()),
        ..EngineSetup::default()
    });
    watched
}

#[tokio::test]
async fn an_edited_batch_is_skipped_counted_and_passed_over() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, mut desktop, phone) = make_trio(tmp.path(), &SyncClock::new()).await;
    let cloud = cloud_of(tmp.path());

    let original = laptop.drive().create_folder(folder("Original")).await.unwrap();
    laptop.push().await;
    let batch_id = last_of_kind(&laptop, SyncMessageKind::Batch).await;
    let skipped_before = state_int(&desktop, "skipped_messages").await;

    // The phone still holds the current keys: its replacement opens and parses like a genuine batch.
    let evil = sealed_batch(
        &phone.device_id(),
        &phone.vault.keyring().unwrap(),
        vec![
            raw_op(
                SyncEntity::Folder,
                &original.id,
                &hlc_now(&phone, 5),
                json!({"name": "Reescrita"}),
                &phone.device_id(),
            ),
            raw_op(
                SyncEntity::Folder,
                "folder_planted",
                &hlc_now(&phone, 6),
                json!({"name": "Plantada"}),
                &phone.device_id(),
            ),
        ],
    );
    replace_document(&cloud, &phone, batch_id, &evil, ".bsync");
    let edited: Vec<SyncMessageRef> = list_sync(&desktop)
        .await
        .into_iter()
        .filter(|message| message.message_id == batch_id)
        .collect();
    assert_eq!(edited.len(), 1);
    assert!(edited[0].edited);

    let later = laptop.drive().create_folder(folder("Después")).await.unwrap();
    laptop.push().await;
    let watched = count_downloads(&mut desktop);
    desktop.pull().await;

    assert!(
        !watched.downloads().contains(&batch_id),
        "passed over from the listing, never downloaded"
    );
    let names = folder_names(&desktop);
    assert!(
        !names.contains_key(&original.id) && !names.contains_key("folder_planted"),
        "nothing of the edited batch applies"
    );
    assert_eq!(names[&later.id], "Después");
    assert_eq!(state_int(&desktop, "skipped_messages").await, skipped_before + 1);
    assert_eq!(state_json(&desktop, "last_skipped").await["reason"], json!("edited"));
    assert!(state_int(&desktop, "last_applied_message_id").await > batch_id);
}

#[tokio::test]
async fn a_batch_edited_after_it_was_listed_is_refused_at_download() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, mut desktop, phone) = make_trio(tmp.path(), &SyncClock::new()).await;

    let raced = laptop.drive().create_folder(folder("Carrera")).await.unwrap();
    laptop.push().await;
    let cloud = cloud_of(tmp.path());
    let channel_id = phone.vault.layout().unwrap().sync_channel_id;
    let hook: AfterList = Box::new(move |refs: &[SyncMessageRef]| {
        for message in refs {
            if message.kind == SyncMessageKind::Batch && !message.edited {
                // The edit lands between the listing and the download.
                let mut payload = b"BENV".to_vec();
                payload.extend([0u8; 64]);
                replace_in_channel(&cloud, channel_id, message.message_id, &payload, ".bsync");
            }
        }
    });
    let watched = WatchedTransport::new(desktop.runtime.transport.clone(), Some(hook));
    desktop.rebuild_engine(EngineSetup {
        transport: Some(watched),
        ..EngineSetup::default()
    });
    desktop.pull().await;

    assert!(!folder_names(&desktop).contains_key(&raced.id));
    assert_eq!(state_json(&desktop, "last_skipped").await["reason"], json!("edited"));
}

#[tokio::test]
async fn an_edited_keys_message_neither_rekeys_nor_removes_a_device() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, desktop, phone) = make_trio(tmp.path(), &SyncClock::new()).await;
    let cloud = cloud_of(tmp.path());

    let layout = desktop.vault.layout().unwrap();
    let desktop_keyring = desktop.vault.keyring().unwrap();
    device_service(&laptop).remove(&phone.device_id(), &[]).await.unwrap();
    let keys_id = last_of_kind(&laptop, SyncMessageKind::Keys).await;
    // The removed phone swaps the rotation for one "from itself" that leaves the desktop out.
    let mut keys = desktop_keyring.keys.clone();
    keys.insert(2, vec![7u8; 32]);
    let forged = VaultKeyring {
        vault_id: layout.vault_id.clone(),
        current_epoch: 2,
        keys,
    };
    let message = build_keys_message(
        &*crypto(),
        &phone.vault.identity,
        &forged,
        &BTreeMap::from([(phone.device_id(), phone.vault.identity.public_key.clone())]),
        &[],
    )
    .unwrap();
    replace_document(&cloud, &phone, keys_id, &message, ".bkeys");

    desktop.pull().await;

    assert_eq!(state_value(&desktop, "device_removed").await, None);
    assert_eq!(desktop.vault.keyring().unwrap().current_epoch, 1);
    assert!(desktop.vault.keyring_updates.lock().is_empty());
    let skipped = state_json(&desktop, "last_skipped").await;
    assert_eq!(skipped["message_id"], json!(keys_id));
    assert_eq!(skipped["kind"], json!("keys"));
    assert_eq!(skipped["reason"], json!("edited"));
}

#[tokio::test]
async fn an_edited_pinned_header_is_invalid_and_new_devices_replay_the_channel() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = SyncClock::new();
    let (laptop, desktop, _phone) = make_trio(tmp.path(), &clock).await;
    let mut tablet = make_cloud_device(tmp.path(), &tmp.path().join("cloud"), "tablet", &clock);
    let cloud = cloud_of(tmp.path());

    let before = laptop
        .drive()
        .create_folder(folder("Antes del snapshot"))
        .await
        .unwrap();
    laptop.sync().await;
    let context = laptop.context().await;
    laptop.engine.pull(context.clone()).await.unwrap();
    assert!(laptop.engine.maybe_snapshot(&context, true).await.unwrap());
    let layout = laptop.vault.layout().unwrap();
    let pinned = cloud
        .chat(layout.sync_channel_id, None)
        .unwrap()
        .pinned_message_id
        .unwrap();
    let text = laptop
        .runtime
        .transport
        .read_header_text(&layout)
        .await
        .unwrap()
        .unwrap();
    let snapshot = VaultHeader::from_json(&text).unwrap().snapshot.unwrap();

    // Even an edit that keeps the exact text makes the header invalid: Bento never edits it.
    cloud
        .edit_message(layout.sync_channel_id, pinned, Some(&text), None, None)
        .unwrap();

    assert_eq!(laptop.runtime.transport.read_header_text(&layout).await.unwrap(), None);
    assert!(laptop.vault.read_header().await.unwrap().is_none());
    desktop.pull().await;
    let skipped = state_json(&desktop, "last_skipped").await;
    assert_eq!(skipped["reason"], json!("edited"));
    assert_eq!(skipped["kind"], json!("header"));

    let watched = count_downloads(&mut tablet);
    join_vault(&tablet, &laptop).await;
    tablet.sync().await;
    assert_eq!(
        folder_names(&tablet)[&before.id],
        "Antes del snapshot",
        "replayed from the start of the channel"
    );
    assert!(!watched.downloads().contains(&snapshot.message_id));
}

async fn snapshot_trio(root: &Path) -> (SyncDevice, SyncDevice, SyncDevice, SyncDevice) {
    let clock = SyncClock::new();
    let (laptop, desktop, phone) = make_trio(root, &clock).await;
    let tablet = make_cloud_device(root, &root.join("cloud"), "tablet", &clock);
    (laptop, desktop, phone, tablet)
}

async fn take_snapshot(laptop: &SyncDevice) -> VaultHeader {
    laptop.drive().create_folder(folder("En el snapshot")).await.unwrap();
    laptop.sync().await;
    let context = laptop.context().await;
    laptop.engine.pull(context.clone()).await.unwrap();
    assert!(laptop.engine.maybe_snapshot(&context, true).await.unwrap());
    let header = laptop.vault.read_header().await.unwrap().unwrap();
    assert!(header.snapshot.as_ref().unwrap().sha256.is_some());
    header
}

fn has_name(device: &SyncDevice, name: &str) -> bool {
    folder_names(device).values().any(|value| value == name)
}

#[tokio::test]
async fn an_edited_snapshot_is_skipped_and_the_device_replays_the_channel() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, _desktop, phone, tablet) = snapshot_trio(tmp.path()).await;
    let cloud = cloud_of(tmp.path());

    let header = take_snapshot(&laptop).await;
    let snapshot = header.snapshot.unwrap();
    let mut payload = b"BENV".to_vec();
    payload.extend([0u8; 128]);
    replace_document(&cloud, &phone, snapshot.message_id, &payload, ".bsnap");

    join_vault(&tablet, &laptop).await;
    tablet.sync().await;

    assert!(has_name(&tablet, "En el snapshot"));
    let skipped = state_json(&tablet, "last_skipped").await;
    assert_eq!(skipped["message_id"], json!(snapshot.message_id));
    assert_eq!(skipped["kind"], json!("snapshot"));
    assert_eq!(skipped["reason"], json!("edited"));
    assert_eq!(
        state_int(&tablet, "skipped_messages").await,
        1,
        "the replay does not count the snapshot again"
    );
}

#[tokio::test]
async fn a_snapshot_swapped_without_an_edit_mark_fails_its_digest_and_falls_back() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, _desktop, phone, mut tablet) = snapshot_trio(tmp.path()).await;
    let cloud = cloud_of(tmp.path());

    let header = take_snapshot(&laptop).await;
    let snapshot = header.snapshot.unwrap();
    let layout = laptop.vault.layout().unwrap();
    // Telegram itself can serve other bytes for a message without flagging an edit.
    let planted = crypto()
        .seal_json(
            &phone.vault.keyring().unwrap(),
            SealPurpose::Snapshot,
            &json!({"bento": "sync-snapshot", "v": 1}),
            layout.vault_id.as_bytes(),
        )
        .unwrap();
    let document = cloud
        .document_path(layout.sync_channel_id, snapshot.message_id, None)
        .unwrap();
    std::fs::write(document, &planted).unwrap();
    let counting = CountingCrypto::new();
    tablet.rebuild_engine(EngineSetup {
        crypto: Some(counting.clone()),
        ..EngineSetup::default()
    });

    join_vault(&tablet, &laptop).await;
    tablet.sync().await;

    assert!(has_name(&tablet, "En el snapshot"));
    assert_eq!(
        state_json(&tablet, "last_skipped").await["reason"],
        json!("snapshot_sha256")
    );
    assert!(
        !counting.opened().contains(&planted),
        "the digest is checked before decrypting"
    );
}

#[tokio::test]
async fn a_snapshot_pointer_without_a_digest_is_not_trusted() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, _desktop, _phone, tablet) = snapshot_trio(tmp.path()).await;

    let header = take_snapshot(&laptop).await;
    let mut legacy = header.snapshot.unwrap();
    legacy.sha256 = None;
    let pointer = legacy.clone();
    let mutate = move |current: VaultHeader| VaultHeader {
        snapshot: Some(pointer.clone()),
        ..current
    };
    laptop.vault.update_header(&mutate).await.unwrap();
    let reread = laptop.vault.read_header().await.unwrap().unwrap();
    assert_eq!(reread.snapshot, Some(legacy));

    join_vault(&tablet, &laptop).await;
    tablet.sync().await;

    assert!(has_name(&tablet, "En el snapshot"));
    assert_eq!(
        state_json(&tablet, "last_skipped").await["reason"],
        json!("snapshot_sha256_missing")
    );
}

async fn joined_pair(root: &Path, clock: &Arc<SyncClock>, setup: EngineSetup) -> (SyncDevice, SyncDevice) {
    let cloud = root.join("cloud");
    let laptop = make_cloud_device_with(root, &cloud, "laptop", clock, setup.clone());
    let desktop = make_cloud_device_with(root, &cloud, "desktop", clock, setup);
    create_vault(&laptop).await;
    join_vault(&desktop, &laptop).await;
    (laptop, desktop)
}

#[tokio::test]
async fn a_huge_ocr_result_is_cut_to_the_sync_cap_and_reaches_peers() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, desktop) = joined_pair(tmp.path(), &SyncClock::new(), EngineSetup::default()).await;
    laptop.sync().await;
    desktop.sync().await;
    laptop.add_asset("asset_tome", "tomo.pdf").await;
    let recorder = AssetIndexRecorder::new(
        laptop.adapters.outbox.clone(),
        laptop.adapters.hlc.clone(),
        laptop.adapters.state.clone(),
    );
    // 320 KB per page, 20 pages: far beyond one op, and beyond the 16 MiB inflate limit.
    let page = "palabra ".repeat(40_000);
    let pages: Vec<(i64, String)> = (1..=20)
        .map(|number| (number, format!("página {number} {page}")))
        .collect();
    let joined = pages
        .iter()
        .map(|(_, text)| text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    recorder
        .record_ocr("asset_tome", &joined.repeat(4), &pages, None)
        .await
        .unwrap();
    let skipped_before = state_int(&desktop, "skipped_messages").await;
    let published = laptop.push().await;
    desktop.pull().await;

    assert!(published >= 1);
    assert_eq!(
        state_int(&desktop, "skipped_messages").await,
        skipped_before,
        "peers never drop the op"
    );
    let texts: Vec<String> = desktop
        .strings("SELECT text FROM ocr_blocks WHERE asset_id = 'asset_tome'")
        .into_iter()
        .map(Option::unwrap)
        .collect();
    assert!(!texts.is_empty() && texts[0].starts_with("página 1 "));
    let total: usize = texts
        .iter()
        .map(|text| serde_json::to_string(text).unwrap().len())
        .sum();
    assert!(total <= MAX_INDEX_TEXT_BYTES, "{total}");
}

#[tokio::test]
async fn batches_are_split_to_fit_the_receivers_limits() {
    // Receivers (and this sender) inflate at most 6 KiB of batch JSON; planning alone would allow 512 KiB.
    let setup = EngineSetup {
        policy: SyncPolicy {
            max_batch_json_bytes: 6 * 1024,
            ..test_policy()
        },
        ..EngineSetup::default()
    };
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, desktop) = joined_pair(tmp.path(), &SyncClock::new(), setup).await;
    laptop.sync().await;
    desktop.sync().await;
    let mut created = BTreeSet::new();
    for index in 0..40 {
        let made = laptop
            .drive()
            .create_folder(folder(&format!("carpeta {index} {}", "x".repeat(400))))
            .await
            .unwrap();
        created.insert(made.id);
    }
    let skipped_before = state_int(&desktop, "skipped_messages").await;
    let batches_before = sync_message_ids(&laptop, SyncMessageKind::Batch).await.len();

    assert!(laptop.push().await >= 40);
    desktop.pull().await;

    let batches = sync_message_ids(&laptop, SyncMessageKind::Batch).await.len() - batches_before;
    assert!(batches >= 4, "{batches}");
    let names: BTreeSet<String> = folder_names(&desktop).into_keys().collect();
    assert!(created.is_subset(&names));
    assert_eq!(state_int(&desktop, "skipped_messages").await, skipped_before);
}

#[tokio::test]
async fn a_fast_clock_is_reported_until_it_is_fixed() {
    // The device clock runs an hour ahead of the (real-time) fake cloud: peers drop every op it publishes.
    let clock = SyncClock::at(Utc::now() + Duration::hours(1));
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, desktop) = joined_pair(tmp.path(), &clock, EngineSetup::default()).await;
    laptop.drive().create_folder(folder("Del futuro")).await.unwrap();
    laptop.push().await;

    let skew = state_json(&laptop, "clock_skew").await;
    let skew_ms = skew["skew_ms"].as_i64().unwrap();
    assert!(55 * 60_000 < skew_ms && skew_ms <= 61 * 60_000, "{skew_ms}");
    let status = status_service(&laptop).status().await.unwrap();
    assert_eq!(status.error_code.as_deref(), Some("clock_skew"));
    assert_eq!(status.clock_skew_ms, Some(skew_ms));
    let snapshot = SQLiteActivitySource::new(laptop.db.clone())
        .snapshot(clock.now())
        .await
        .unwrap();
    let activity = build_activity(&ActivityInputs {
        sync: Some(status),
        now: Some(clock.now()),
        ..ActivityInputs::new(snapshot, BackupPolicy::default())
    });
    let items: Vec<_> = activity
        .attention
        .iter()
        .filter(|item| item.kind == AttentionKind::ClockSkew)
        .collect();
    assert_eq!(items.len(), 1);
    let item = items[0];
    assert_eq!(item.id, "clock_skew");
    assert_eq!(item.title_key, "activity.attention.clock_skew");
    assert_eq!(item.action.as_str(), "none");
    assert_eq!(item.params["direction"], json!("ahead"));
    assert_eq!(item.params["skew_minutes"], json!(60));

    // A recent Telegram message proves the clock is no longer ahead once the person fixes it.
    clock.set(Utc::now());
    desktop.drive().create_folder(folder("Ahora")).await.unwrap();
    desktop.push().await;
    laptop.pull().await;
    assert_eq!(state_json(&laptop, "clock_skew").await, Value::Null);
    assert_eq!(status_service(&laptop).status().await.unwrap().error_code, None);
}

#[tokio::test]
async fn a_slow_clock_is_reported_and_cleared_by_the_next_post() {
    let clock = SyncClock::at(Utc::now() - Duration::minutes(30));
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, desktop) = joined_pair(tmp.path(), &clock, EngineSetup::default()).await;
    laptop.drive().create_folder(folder("Lenta")).await.unwrap();
    laptop.push().await;
    desktop.pull().await;

    let skew = state_json(&desktop, "clock_skew").await;
    assert!(skew["skew_ms"].as_i64().unwrap() < -25 * 60_000, "{skew}");
    let status = status_service(&desktop).status().await.unwrap();
    assert_eq!(status.error_code.as_deref(), Some("clock_skew"));
    assert!(status.clock_skew_ms.unwrap() < 0);

    clock.set(Utc::now());
    desktop.drive().create_folder(folder("Corregida")).await.unwrap();
    desktop.push().await;
    assert_eq!(state_json(&desktop, "clock_skew").await, Value::Null);
}
