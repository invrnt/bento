//! Sender-authenticated `.bkeys` grants between three devices of one account on the fake cloud.
//!
//! The phone is removed while its Telegram session stays alive (no session matches its device model, like "session
//! too new"), so it can still post to the Sync channel with the old keys and every public key.
//!

mod sync_support;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bento_application::devices::DeviceService;
use bento_application::drive::CreateFolderCommand;
use bento_application::sync::keys::{build_keys_message, parse_keys_message};
use bento_domain::security::{DeviceIdentity, VaultKeyring};
use bento_domain::sync::{SyncEntity, SyncMessageKind};
use bento_domain::sync_codec::{b64url_decode, b64url_encode};
use bento_domain::vault::canonical_json;
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::repositories::ClockPort;
use serde_json::{Map, Value, json};
use sync_support::*;

type Trio = (SyncDevice, SyncDevice, SyncDevice);

/// Laptop (vault creator), desktop and phone, registered, synced twice, each knowing all three devices.
async fn trio(root: &std::path::Path) -> Trio {
    let (laptop, desktop, phone) = make_trio(root, &SyncClock::new()).await;
    let expected: BTreeSet<String> = [laptop.device_id(), desktop.device_id(), phone.device_id()].into();
    for device in [&laptop, &desktop, &phone] {
        let ids: BTreeSet<String> = device
            .devices()
            .list(false)
            .await
            .unwrap()
            .into_iter()
            .map(|item| item.id)
            .collect();
        assert_eq!(ids, expected);
    }
    (laptop, desktop, phone)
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

/// Any device signed in to the account can post to the Sync channel.
async fn post_keys(
    poster: &SyncDevice,
    sender: &DeviceIdentity,
    keyring: &VaultKeyring,
    recipients: &[&SyncDevice],
    removed: &[String],
) -> Vec<u8> {
    let keys: BTreeMap<String, Vec<u8>> = recipients
        .iter()
        .map(|item| (item.device_id(), item.vault.identity.public_key.clone()))
        .collect();
    let payload = build_keys_message(&*crypto(), sender, keyring, &keys, removed).unwrap();
    post_raw(poster, &payload).await;
    payload
}

async fn post_raw(poster: &SyncDevice, payload: &[u8]) {
    let layout = poster.vault.layout().unwrap();
    poster
        .runtime
        .transport
        .post_sync_document(&layout, SyncMessageKind::Keys, payload)
        .await
        .unwrap();
}

/// Agrees with every key the attacker knows, adds one it chose: the merge rules alone would accept it.
fn forged_keyring(known: &VaultKeyring, epoch: i64) -> VaultKeyring {
    let mut keys = known.keys.clone();
    keys.insert(epoch, vec![0x66; 32]);
    VaultKeyring {
        vault_id: known.vault_id.clone(),
        current_epoch: epoch,
        keys,
    }
}

fn epochs(device: &SyncDevice) -> (i64, BTreeSet<i64>) {
    let keyring = device.vault.keyring().expect("a keyring");
    (keyring.current_epoch, keyring.keys.keys().copied().collect())
}

fn epoch_set(values: &[i64]) -> BTreeSet<i64> {
    values.iter().copied().collect()
}

async fn remembered_removals(device: &SyncDevice) -> Vec<String> {
    match state_value(device, "removed_device_ids").await {
        Some(raw) => serde_json::from_str(&raw).unwrap(),
        None => Vec::new(),
    }
}

async fn device_ops(device: &SyncDevice, device_id: &str) -> Vec<Map<String, Value>> {
    device
        .adapters
        .outbox
        .page(0, 100_000)
        .await
        .unwrap()
        .into_iter()
        .filter(|entry| entry.operation.entity == SyncEntity::Device && entry.operation.entity_id == device_id)
        .map(|entry| entry.operation.fields)
        .collect()
}

/// The forged sealed box itself is valid: only the sender authentication can stop it.
fn assert_box_opens(raw: &[u8], recipient: &SyncDevice, expected: &VaultKeyring) {
    let message = parse_keys_message(raw).unwrap();
    let sealed = b64url_decode(&message.grants[&recipient.device_id()].sealed).unwrap();
    let opened = crypto()
        .open_sealed(&recipient.vault.identity, &sealed, message.vault_id.as_bytes())
        .unwrap();
    assert_eq!(&crypto().keyring_from_bytes(&opened).unwrap(), expected);
}

fn folder(name: &str) -> CreateFolderCommand {
    CreateFolderCommand {
        name: name.into(),
        parent_id: None,
        space_id: None,
    }
}

#[tokio::test]
async fn removal_rotation_reaches_the_remaining_devices_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, desktop, phone) = trio(tmp.path()).await;

    let removal = device_service(&laptop).remove(&phone.device_id(), &[]).await.unwrap();
    assert!(!removal.telegram_session_closed);
    assert!(phone.runtime.account.status().await.unwrap().authorized());

    // The keys message reaches the desktop before the laptop flushes its removal op.
    desktop.pull().await;
    assert_eq!(epochs(&desktop), (2, epoch_set(&[1, 2])));
    let phone_row = desktop.devices().get(&phone.device_id()).await.unwrap().unwrap();
    assert!(phone_row.removed_at.is_some());
    assert_eq!(remembered_removals(&desktop).await, vec![phone.device_id()]);
    assert_eq!(device_ops(&desktop, &phone.device_id()).await.len(), 1);

    // The laptop applies its own message: already removed locally, so no duplicate op.
    assert_eq!(device_ops(&laptop, &phone.device_id()).await.len(), 1);
    laptop.pull().await;
    assert_eq!(device_ops(&laptop, &phone.device_id()).await.len(), 1);
    assert_eq!(remembered_removals(&laptop).await, vec![phone.device_id()]);

    let from_laptop = laptop
        .drive()
        .create_folder(folder("Después de quitar el teléfono"))
        .await
        .unwrap();
    let from_desktop = desktop
        .drive()
        .create_folder(folder("Escritorio en época 2"))
        .await
        .unwrap();
    for _ in 0..2 {
        exchange(&[&laptop, &desktop]).await;
    }
    assert_eq!(synced_state(&laptop.db), synced_state(&desktop.db));
    let folders = synced_state(&desktop.db).folders;
    assert!(folders.contains_key(&from_laptop.id) && folders.contains_key(&from_desktop.id));

    // The phone sees a rotation without a grant for it: it stops syncing and forgets the vault keys.
    phone.pull().await;
    assert!(phone.vault.keyring().is_none());
    let flag = state_json(&phone, "device_removed").await;
    assert_eq!(flag["device_id"], json!(phone.device_id()));
    assert_eq!(flag["epoch"], json!(2));
    assert_eq!(flag["by"], json!(laptop.device_id()));
    let phone_folders = synced_state(&phone.db).folders;
    assert!(!phone_folders.contains_key(&from_laptop.id) && !phone_folders.contains_key(&from_desktop.id));
}

#[tokio::test]
async fn forged_grant_from_the_removed_device_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, desktop, phone) = trio(tmp.path()).await;

    device_service(&laptop).remove(&phone.device_id(), &[]).await.unwrap();
    laptop.push().await;
    desktop.pull().await;
    assert_eq!(epochs(&desktop), (2, epoch_set(&[1, 2])));

    let forged = forged_keyring(&phone.vault.keyring().unwrap(), 3);
    let raw = post_keys(&phone, &phone.vault.identity, &forged, &[&desktop, &laptop], &[]).await;
    assert_box_opens(&raw, &desktop, &forged);
    desktop.pull().await;
    laptop.pull().await;
    assert_eq!(epochs(&desktop), (2, epoch_set(&[1, 2])));
    assert_eq!(epochs(&laptop), (2, epoch_set(&[1, 2])));
}

#[tokio::test]
async fn forged_grant_from_an_unknown_device_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, desktop, phone) = trio(tmp.path()).await;

    let stranger = crypto().generate_device_identity();
    let forged = forged_keyring(&desktop.vault.keyring().unwrap(), 2);
    let raw = post_keys(&phone, &stranger, &forged, &[&laptop, &desktop], &[phone.device_id()]).await;
    assert_box_opens(&raw, &desktop, &forged);
    desktop.pull().await;
    laptop.pull().await;
    assert_eq!(epochs(&desktop), (1, epoch_set(&[1])));
    assert_eq!(epochs(&laptop), (1, epoch_set(&[1])));
    for device in [&laptop, &desktop] {
        let row = device.devices().get(&phone.device_id()).await.unwrap().unwrap();
        assert!(row.removed_at.is_none(), "an unauthenticated message removes nobody");
        assert!(remembered_removals(device).await.is_empty());
    }
}

#[tokio::test]
async fn tampered_grants_from_an_active_device_are_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, desktop, phone) = trio(tmp.path()).await;

    let context = laptop.context().await;
    let crypto = crypto();
    let rotated = crypto.rotate_keyring(&context.keyring).unwrap();
    let genuine = build_keys_message(
        &*crypto,
        &laptop.vault.identity,
        &rotated,
        &BTreeMap::from([(desktop.device_id(), desktop.vault.identity.public_key.clone())]),
        &[],
    )
    .unwrap();
    let data: Value = serde_json::from_slice(&genuine).unwrap();
    let grant = data["grants"][desktop.device_id()].clone();
    let forged = forged_keyring(&context.keyring, 2);
    let other_box = crypto
        .seal_for_device(
            &desktop.vault.identity.public_key,
            &crypto.keyring_to_bytes(&forged).unwrap(),
            context.layout.vault_id.as_bytes(),
        )
        .unwrap();
    let mut auth = b64url_decode(grant["auth"].as_str().unwrap()).unwrap();
    auth[0] ^= 1;

    let with_grant = |grant: Value| {
        let mut item = data.clone();
        let mut grants = Map::new();
        grants.insert(desktop.device_id(), grant);
        item["grants"] = Value::Object(grants);
        item
    };
    let mut sealed_swapped = grant.clone();
    sealed_swapped["sealed"] = json!(b64url_encode(&other_box));
    let mut auth_flipped = grant.clone();
    auth_flipped["auth"] = json!(b64url_encode(&auth));
    let mut removal_added = data.clone();
    removal_added["removed_device_ids"] = json!([phone.device_id()]);
    let mut sender_swapped = data.clone();
    sender_swapped["sender_device_id"] = json!(phone.device_id());
    for item in [
        with_grant(sealed_swapped),
        with_grant(auth_flipped),
        removal_added,
        sender_swapped,
    ] {
        post_raw(&phone, &canonical_json(&item)).await;
    }
    desktop.pull().await;
    assert_eq!(epochs(&desktop), (1, epoch_set(&[1])));
    let row = desktop.devices().get(&phone.device_id()).await.unwrap().unwrap();
    assert!(row.removed_at.is_none());

    post_raw(&laptop, &genuine).await;
    desktop.pull().await;
    assert_eq!(epochs(&desktop), (2, epoch_set(&[1, 2])));
    assert_eq!(desktop.vault.keyring(), Some(rotated));
}

#[tokio::test]
async fn removal_arriving_after_the_keys_message_still_blocks_later_grants() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, desktop, phone) = trio(tmp.path()).await;

    let old = phone.vault.keyring().unwrap();
    // The removal op stays in the laptop's outbox.
    device_service(&laptop).remove(&phone.device_id(), &[]).await.unwrap();
    post_keys(
        &phone,
        &phone.vault.identity,
        &forged_keyring(&old, 3),
        &[&desktop],
        &[laptop.device_id()],
    )
    .await;
    desktop.pull().await;
    assert_eq!(epochs(&desktop), (2, epoch_set(&[1, 2])));

    // The removal op arrives after the keys message and the forged grant.
    laptop.push().await;
    desktop.pull().await;
    let phone_row = desktop.devices().get(&phone.device_id()).await.unwrap().unwrap();
    assert!(phone_row.removed_at.is_some());

    // A stale or forged-HLC op re-activates the phone's row: the remembered removal still rejects it.
    desktop.exec(&format!(
        "UPDATE devices SET removed_at = NULL WHERE id = '{}'",
        phone.device_id()
    ));
    let reactivated = desktop.devices().get(&phone.device_id()).await.unwrap().unwrap();
    assert!(reactivated.active());
    post_keys(
        &phone,
        &phone.vault.identity,
        &forged_keyring(&old, 4),
        &[&desktop],
        &[laptop.device_id()],
    )
    .await;
    desktop.pull().await;
    assert_eq!(epochs(&desktop), (2, epoch_set(&[1, 2])));
    assert_eq!(remembered_removals(&desktop).await, vec![phone.device_id()]);
    let laptop_row = desktop.devices().get(&laptop.device_id()).await.unwrap().unwrap();
    assert!(laptop_row.active());
}

#[tokio::test]
async fn v1_keys_messages_are_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let (laptop, desktop, _phone) = trio(tmp.path()).await;

    let context = laptop.context().await;
    let crypto = crypto();
    let rotated = crypto.rotate_keyring(&context.keyring).unwrap();
    let sealed = crypto
        .seal_for_device(
            &desktop.vault.identity.public_key,
            &crypto.keyring_to_bytes(&rotated).unwrap(),
            context.layout.vault_id.as_bytes(),
        )
        .unwrap();
    let mut grants = Map::new();
    grants.insert(desktop.device_id(), json!(b64url_encode(&sealed)));
    let v1 = json!({
        "bento": "keys",
        "v": 1,
        "vault_id": context.layout.vault_id,
        "epoch": 2,
        "grants": grants,
    });
    post_raw(&laptop, &canonical_json(&v1)).await;
    desktop.pull().await;
    assert_eq!(epochs(&desktop), (1, epoch_set(&[1])));
}
