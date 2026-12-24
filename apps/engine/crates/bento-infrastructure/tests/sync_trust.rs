//! Sync under a hostile Sync channel, three devices of one account on the fake cloud.
//!
//! The phone plays the attacker the threat model allows: it holds the vault keys (before its removal, or the old
//! epochs after it), shares the Telegram account, and can post anything to the Sync channel.
//!

mod sync_support;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use bento_adapters::backup::activity::SQLiteActivitySource;
use bento_adapters::sync::mapping::format_datetime;
use bento_application::devices::DeviceService;
use bento_application::drive::{CreateFolderCommand, RenameFolderCommand};
use bento_application::sync::SyncStatusService;
use bento_application::sync::engine::SyncPolicy;
use bento_application::sync::keys::{build_keys_message, parse_keys_message};
use bento_domain::errors::DomainError;
use bento_domain::security::VaultKeyring;
use bento_domain::sync::{SyncEntity, SyncMessageKind, SyncMessageRef, SyncState};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::telegram::InboxItem;
use bento_domain::vault::VaultLayout;
use bento_ports::device::{NotifierEvent, NotifierPort};
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::repositories::ClockPort;
use bento_ports::telegram::{OnChannel, VaultTransportPort};
use bento_ports::vault::VaultSessionPort;
use chrono::{Duration, Utc};
use parking_lot::Mutex;
use serde_json::{Value, json};
use sync_support::*;

const POISON: &str = "9999999999999999-999999-dev_zzzz";

fn folder(name: &str) -> CreateFolderCommand {
    CreateFolderCommand {
        name: name.into(),
        parent_id: None,
        space_id: None,
    }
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

fn phone_public_key(phone: &SyncDevice) -> String {
    b64url_encode(&phone.vault.identity.public_key)
}

async fn last_applied(device: &SyncDevice) -> i64 {
    state_int(device, "last_applied_message_id").await
}

#[tokio::test]
async fn a_far_future_clock_cannot_freeze_folders_or_the_device_registry() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, desktop, phone) = make_trio(tmp.path(), &SyncClock::new()).await;

    let docs = laptop.drive().create_folder(folder("Documentos")).await.unwrap();
    laptop.push().await;
    for device in [&desktop, &phone] {
        device.pull().await;
    }
    let keyring = phone.vault.keyring().unwrap();

    // One poisoned op used to win every later LWW comparison on every device (and overflow local HLCs).
    post_batch(
        &phone,
        &keyring,
        vec![
            raw_op(
                SyncEntity::Folder,
                &docs.id,
                POISON,
                json!({"name": "Congelada"}),
                "dev_zzzz",
            ),
            raw_op(
                SyncEntity::Device,
                &phone.device_id(),
                POISON,
                json!({"removed_at": null, "name": "Inamovible"}),
                "dev_zzzz",
            ),
        ],
    )
    .await;
    for device in [&laptop, &desktop] {
        device.pull().await;
        assert_eq!(folder_names(device)[&docs.id], "Documentos");
        assert_eq!(state_int(device, "skipped_ops").await, 2);
    }

    laptop.clock.tick();
    laptop
        .drive()
        .rename_folder(RenameFolderCommand {
            folder_id: docs.id.clone(),
            name: "Papeles".into(),
        })
        .await
        .unwrap();
    let removal = device_service(&laptop).remove(&phone.device_id(), &[]).await.unwrap();
    laptop.push().await;
    desktop.pull().await;

    assert_eq!(folder_names(&desktop)[&docs.id], "Papeles");
    let row = desktop.devices().get(&phone.device_id()).await.unwrap().unwrap();
    assert!(row.removed_at.is_some());
    assert_ne!(row.name, "Inamovible");
    assert!(!removal.recovery_code.is_empty());
    assert_eq!(desktop.vault.keyring().unwrap().current_epoch, 2);
}

#[tokio::test]
async fn ops_stamped_ahead_of_the_telegram_message_date_are_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    // The shared device clock runs an hour ahead of the (real-time) fake cloud: every op is "from the future".
    let clock = SyncClock::at(Utc::now() + Duration::hours(1));
    let cloud = tmp.path().join("cloud");
    let laptop = make_cloud_device(tmp.path(), &cloud, "laptop", &clock);
    let desktop = make_cloud_device(tmp.path(), &cloud, "desktop", &clock);

    create_vault(&laptop).await;
    join_vault(&desktop, &laptop).await;
    laptop.sync().await;
    desktop.sync().await;
    let future = laptop.drive().create_folder(folder("Del futuro")).await.unwrap();
    laptop.push().await;
    desktop.pull().await;

    assert!(!folder_names(&desktop).contains_key(&future.id));
    assert!(state_int(&desktop, "skipped_ops").await >= 1);
    assert!(last_applied(&desktop).await > 0);
}

#[tokio::test]
async fn a_key_holder_cannot_rewrite_keys_and_unknown_devices_can_be_left_out() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, desktop, phone) = make_trio(tmp.path(), &SyncClock::new()).await;

    let keyring = phone.vault.keyring().unwrap();
    let laptop_key = desktop
        .devices()
        .get(&laptop.device_id())
        .await
        .unwrap()
        .unwrap()
        .public_key;
    let phantom = crypto().generate_device_identity();
    let stamp = desktop.clock.now();
    let hlc = format!("{:016}-000001-{}", stamp.timestamp_millis(), phone.device_id());
    post_batch(
        &phone,
        &keyring,
        vec![
            raw_op(
                SyncEntity::Device,
                &laptop.device_id(),
                &hlc,
                json!({"public_key": "YXR0YWNrZXI"}),
                &phone.device_id(),
            ),
            raw_op(
                SyncEntity::Device,
                &desktop.device_id(),
                &hlc,
                json!({"name": "Pirata"}),
                &phone.device_id(),
            ),
            raw_op(
                SyncEntity::Device,
                &phantom.device_id,
                &hlc,
                json!({
                    "name": "Tablet",
                    "platform": "linux",
                    "public_key": phone_public_key(&phone),
                    "added_at": format_datetime(&stamp),
                }),
                &phone.device_id(),
            ),
        ],
    )
    .await;
    desktop.pull().await;

    let devices = desktop.devices();
    assert_eq!(
        devices.get(&laptop.device_id()).await.unwrap().unwrap().public_key,
        laptop_key
    );
    assert_eq!(
        devices.get(&desktop.device_id()).await.unwrap().unwrap().name,
        "desktop · Linux"
    );
    let planted = devices.get(&phantom.device_id).await.unwrap().unwrap();
    assert!(planted.needs_review());
    assert_eq!(planted.introduced_by, Some(phone.device_id()));
    let activity = SQLiteActivitySource::new(desktop.db.clone())
        .snapshot(desktop.clock.now())
        .await
        .unwrap();
    // The phone joined through the laptop, so the desktop first saw it through sync as well.
    assert_eq!(
        activity
            .new_devices
            .iter()
            .map(|item| item.device_id.clone())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([phantom.device_id.clone(), phone.device_id()])
    );

    let service = device_service(&desktop);
    let preview = service.removal_preview(&phone.device_id()).await.unwrap();
    assert_eq!(preview[0].id, desktop.device_id());
    assert_eq!(
        preview.iter().map(|device| device.id.clone()).collect::<BTreeSet<_>>(),
        BTreeSet::from([desktop.device_id(), laptop.device_id(), phantom.device_id.clone()])
    );

    let removal = service
        .remove(&phone.device_id(), &[phantom.device_id.clone()])
        .await
        .unwrap();

    assert_eq!(
        removal
            .excluded
            .iter()
            .map(|device| device.id.clone())
            .collect::<Vec<_>>(),
        vec![phantom.device_id.clone()]
    );
    let keys = list_sync(&desktop)
        .await
        .into_iter()
        .filter(|message| message.kind == SyncMessageKind::Keys)
        .next_back()
        .unwrap();
    let document = desktop
        .runtime
        .transport
        .download_sync_document(&desktop.vault.layout().unwrap(), keys.message_id, None)
        .await
        .unwrap();
    let message = parse_keys_message(&document).unwrap();
    assert_eq!(
        message.grants.keys().cloned().collect::<BTreeSet<_>>(),
        BTreeSet::from([desktop.device_id(), laptop.device_id()])
    );
    let removed: BTreeSet<String> = message.removed_device_ids.iter().cloned().collect();
    assert!(removed.contains(&phone.device_id()) && removed.contains(&phantom.device_id));
    let acknowledged = service.acknowledge(&phantom.device_id).await.unwrap();
    assert!(acknowledged.reviewed_at.is_some() && !acknowledged.needs_review());

    laptop.pull().await;
    assert_eq!(laptop.vault.keyring().unwrap().current_epoch, 2);
    for device_id in [phone.device_id(), phantom.device_id.clone()] {
        let row = laptop.devices().get(&device_id).await.unwrap().unwrap();
        assert!(row.removed_at.is_some(), "{device_id}");
    }
}

#[tokio::test]
async fn a_removed_device_locks_itself_out_and_forged_removals_do_not() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, desktop, phone) = make_trio(tmp.path(), &SyncClock::new()).await;
    let crypto = crypto();

    // Forged "rotations" without a grant for the desktop: from a stranger, and later from the removed phone.
    let stranger = crypto.generate_device_identity();
    let layout = desktop.vault.layout().unwrap();
    let mut forged_keys = desktop.vault.keyring().unwrap().keys;
    forged_keys.insert(2, vec![1u8; 32]);
    let forged = VaultKeyring {
        vault_id: layout.vault_id.clone(),
        current_epoch: 2,
        keys: forged_keys,
    };
    let laptop_recipient = BTreeMap::from([(laptop.device_id(), laptop.vault.identity.public_key.clone())]);
    phone
        .runtime
        .transport
        .post_sync_document(
            &layout,
            SyncMessageKind::Keys,
            &build_keys_message(&*crypto, &stranger, &forged, &laptop_recipient, &[]).unwrap(),
        )
        .await
        .unwrap();
    desktop.pull().await;
    assert_eq!(state_value(&desktop, "device_removed").await, None);

    device_service(&laptop).remove(&phone.device_id(), &[]).await.unwrap();
    desktop.pull().await;
    assert_eq!(desktop.vault.keyring().unwrap().current_epoch, 2);
    let mut stale_keys = phone.vault.keyring().unwrap().keys;
    stale_keys.insert(3, vec![2u8; 32]);
    let stale = VaultKeyring {
        vault_id: layout.vault_id.clone(),
        current_epoch: 3,
        keys: stale_keys,
    };
    phone
        .runtime
        .transport
        .post_sync_document(
            &layout,
            SyncMessageKind::Keys,
            &build_keys_message(&*crypto, &phone.vault.identity, &stale, &laptop_recipient, &[]).unwrap(),
        )
        .await
        .unwrap();
    desktop.pull().await;
    assert_eq!(state_value(&desktop, "device_removed").await, None);
    assert_eq!(desktop.vault.keyring().unwrap().current_epoch, 2);

    let cursor_before = last_applied(&phone).await;
    let context = phone.context().await;
    let (_, result) = phone.engine.pull(context.clone()).await.unwrap();

    assert!(result.device_removed);
    assert!(phone.vault.keyring().is_none());
    let flag = state_json(&phone, "device_removed").await;
    assert_eq!(flag["device_id"], json!(phone.device_id()));
    assert_eq!(flag["by"], json!(laptop.device_id()));
    assert_eq!(flag["epoch"], json!(2));
    // The keys message stays after the cursor: re-joining reads it again (and raises the floor then).
    let cursor = last_applied(&phone).await;
    let flag_message = flag["message_id"].as_i64().unwrap();
    assert!(
        cursor_before <= cursor && cursor < flag_message,
        "{cursor_before} {cursor} {flag_message}"
    );
    let status = SyncStatusService::new(
        true,
        phone.adapters.state.clone(),
        phone.adapters.outbox.clone(),
        phone.clock.clone(),
    )
    .status()
    .await
    .unwrap();
    assert_eq!(status.state, SyncState::Paused);
    assert_eq!(status.error_code.as_deref(), Some("device_removed"));
    phone.drive().create_folder(folder("Sin sincronizar")).await.unwrap();
    assert_eq!(phone.engine.flush(&context, true, None).await.unwrap(), 0);
    let (_, again) = phone.engine.pull(context).await.unwrap();
    assert!(again.device_removed);
    assert_eq!(again.messages, 0);
}

#[tokio::test]
async fn bootstrap_sets_the_epoch_floor_from_the_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = SyncClock::new();
    let (laptop, desktop, phone) = make_trio(tmp.path(), &clock).await;
    let tablet = make_cloud_device(tmp.path(), &tmp.path().join("cloud"), "tablet", &clock);

    let old_keyring = phone.vault.keyring().unwrap();
    laptop.drive().create_folder(folder("Antes")).await.unwrap();
    device_service(&laptop).remove(&phone.device_id(), &[]).await.unwrap();
    laptop.sync().await;
    desktop.sync().await;
    let context = laptop.context().await;
    assert_eq!(context.keyring.current_epoch, 2);
    laptop.engine.pull(context.clone()).await.unwrap();
    assert!(laptop.engine.maybe_snapshot(&context, true).await.unwrap());
    let header = laptop.vault.read_header().await.unwrap().unwrap();
    let snapshot = header.snapshot.clone().unwrap();

    // After the snapshot, the removed phone posts with the epoch it kept.
    let evil_hlc = format!("{:016}-000009-{}", clock.now_ms(), phone.device_id());
    post_batch(
        &phone,
        &old_keyring,
        vec![raw_op(
            SyncEntity::Folder,
            "folder_evil",
            &evil_hlc,
            json!({"name": "evil", "created_at": format_datetime(&clock.now())}),
            &phone.device_id(),
        )],
    )
    .await;

    join_vault(&tablet, &laptop).await;
    tablet.sync().await;

    let floor = state_json(&tablet, "epoch_floor").await;
    assert_eq!(
        floor,
        json!({"epoch": 2, "message_id": snapshot.covers_through_message_id})
    );
    let names = folder_names(&tablet);
    assert!(!names.contains_key("folder_evil"));
    assert!(names.values().any(|name| name == "Antes"));
    assert_eq!(
        state_json(&tablet, "last_skipped").await["reason"],
        json!("below_epoch_floor")
    );
}

/// The device's transport that records every document download.
struct CountingTransport {
    inner: Arc<dyn VaultTransportPort>,
    downloads: Mutex<Vec<i64>>,
}

impl CountingTransport {
    fn downloads(&self) -> Vec<i64> {
        self.downloads.lock().clone()
    }
}

#[async_trait]
impl VaultTransportPort for CountingTransport {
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
        self.inner.list_sync_messages(layout, after_message_id, limit).await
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

#[tokio::test]
async fn oversized_bombs_and_below_floor_documents_are_skipped_cheaply_and_never_retried() {
    let tmp = tempfile::tempdir().unwrap();
    let policy = SyncPolicy {
        post_interval_seconds: 0.0,
        max_batch_document_bytes: 4096,
        max_keys_document_bytes: 2048,
        max_batch_json_bytes: 8192,
        ..SyncPolicy::default()
    };
    let (laptop, mut desktop, phone) = make_trio_with(tmp.path(), &SyncClock::new(), policy.clone()).await;

    let layout = desktop.vault.layout().unwrap();
    let old_keyring = phone.vault.keyring().unwrap();
    device_service(&laptop).remove(&phone.device_id(), &[]).await.unwrap();
    desktop.pull().await;
    let counting_crypto = CountingCrypto::new();
    let transport = Arc::new(CountingTransport {
        inner: desktop.runtime.transport.clone(),
        downloads: Mutex::new(Vec::new()),
    });
    desktop.rebuild_engine(EngineSetup {
        policy,
        crypto: Some(counting_crypto.clone()),
        transport: Some(transport.clone()),
        ..EngineSetup::default()
    });
    let stamp = desktop.clock.now_ms();
    let mut big_document = b"BENV".to_vec();
    big_document.extend(vec![0u8; 8192]);
    let big = phone
        .runtime
        .transport
        .post_sync_document(&layout, SyncMessageKind::Batch, &big_document)
        .await
        .unwrap();
    let bomb_ops = (0..12)
        .map(|index| {
            raw_op(
                SyncEntity::Folder,
                &format!("folder_{index}"),
                &format!("{stamp:016}-{index:06}-{}", laptop.device_id()),
                json!({"name": "x".repeat(900)}),
                &laptop.device_id(),
            )
        })
        .collect();
    let bomb = post_batch(&laptop, &desktop.vault.keyring().unwrap(), bomb_ops).await;
    let below = post_batch(
        &phone,
        &old_keyring,
        vec![raw_op(
            SyncEntity::Folder,
            "folder_evil",
            &format!("{stamp:016}-000001-{}", phone.device_id()),
            json!({"name": "evil"}),
            &phone.device_id(),
        )],
    )
    .await;
    let mut keys_document = b"{".to_vec();
    keys_document.extend(vec![b' '; 4096]);
    keys_document.push(b'}');
    let big_keys = phone
        .runtime
        .transport
        .post_sync_document(&layout, SyncMessageKind::Keys, &keys_document)
        .await
        .unwrap();
    let good = laptop.drive().create_folder(folder("Después")).await.unwrap();
    laptop.push().await;

    desktop.pull().await;

    let downloads = transport.downloads();
    assert!(!downloads.contains(&big.message_id) && !downloads.contains(&big_keys.message_id));
    assert!(downloads.contains(&bomb) && downloads.contains(&below));
    // The bomb (inflation capped) and the genuine batch; never the below-floor one.
    assert_eq!(counting_crypto.opened().len(), 2);
    let names = folder_names(&desktop);
    assert!(names.contains_key(&good.id) && !names.contains_key("folder_evil"));
    assert!(!names.keys().any(|id| id.starts_with("folder_") && id.len() < 12));
    assert_eq!(state_int(&desktop, "skipped_messages").await, 4);
    let cursor = last_applied(&desktop).await;
    assert!(cursor >= big.message_id.max(bomb).max(below).max(big_keys.message_id));

    transport.downloads.lock().clear();
    desktop.pull().await;
    assert!(transport.downloads().is_empty());
    assert_eq!(state_int(&desktop, "skipped_messages").await, 4);
}

#[tokio::test]
async fn own_batches_are_tracked_until_pulled() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, desktop, _phone) = make_trio(tmp.path(), &SyncClock::new()).await;

    laptop.drive().create_folder(folder("Propia")).await.unwrap();
    laptop.push().await;
    let own = state_json(&laptop, "own_batch_message_ids").await;
    assert_eq!(own.as_array().map(Vec::len), Some(1), "{own}");
    laptop.pull().await;
    assert_eq!(state_json(&laptop, "own_batch_message_ids").await, json!([]));
    desktop.pull().await;
    assert!(folder_names(&desktop).values().any(|name| name == "Propia"));
}

#[tokio::test]
async fn snapshot_device_rows_need_no_review_on_a_bootstrapping_device() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = SyncClock::new();
    let (laptop, desktop, _phone) = make_trio(tmp.path(), &clock).await;
    let tablet = make_cloud_device(tmp.path(), &tmp.path().join("cloud"), "tablet", &clock);

    let context = laptop.context().await;
    laptop.engine.pull(context.clone()).await.unwrap();
    assert!(laptop.engine.maybe_snapshot(&context, true).await.unwrap());
    join_vault(&tablet, &laptop).await;
    tablet.register().await;
    tablet.sync().await;

    let rows = tablet.devices().list(false).await.unwrap();
    let ids: BTreeSet<String> = rows.iter().map(|device| device.id.clone()).collect();
    assert!(ids.contains(&laptop.device_id()) && ids.contains(&desktop.device_id()));
    assert!(!rows.iter().any(|device| device.needs_review()));
    assert!(
        SQLiteActivitySource::new(tablet.db.clone())
            .snapshot(clock.now())
            .await
            .unwrap()
            .new_devices
            .is_empty()
    );
}

#[derive(Default)]
struct RecordingNotifier {
    events: Mutex<Vec<NotifierEvent>>,
}

impl NotifierPort for RecordingNotifier {
    fn emit(&self, event: NotifierEvent) {
        self.events.lock().push(event);
    }
}

#[tokio::test]
async fn a_pull_that_introduces_a_device_emits_new_device_once() {
    let tmp = tempfile::tempdir().unwrap();
    let (_laptop, mut desktop, phone) = make_trio(tmp.path(), &SyncClock::new()).await;
    let notifier = Arc::new(RecordingNotifier::default());
    desktop.rebuild_engine(EngineSetup {
        notifier: Some(notifier.clone()),
        ..EngineSetup::default()
    });

    let keyring = phone.vault.keyring().unwrap();
    desktop.pull().await;
    // Devices already introduced before this test's op.
    notifier.events.lock().clear();
    let tablet = crypto().generate_device_identity();
    let stamp = desktop.clock.now();
    let hlc = format!("{:016}-000002-{}", stamp.timestamp_millis(), phone.device_id());
    post_batch(
        &phone,
        &keyring,
        vec![raw_op(
            SyncEntity::Device,
            &tablet.device_id,
            &hlc,
            json!({
                "name": "Tablet",
                "platform": "android",
                "public_key": phone_public_key(&phone),
                "added_at": format_datetime(&stamp),
            }),
            &phone.device_id(),
        )],
    )
    .await;
    desktop.pull().await;
    let events: Vec<(String, Value)> = notifier
        .events
        .lock()
        .iter()
        .map(|event| (event.name.clone(), Value::Object(event.payload.clone())))
        .collect();
    assert_eq!(
        events,
        vec![(
            "new_device".to_string(),
            json!({"device_id": tablet.device_id, "name": "Tablet"})
        )]
    );
    desktop.pull().await;
    assert_eq!(notifier.events.lock().len(), 1);
}
