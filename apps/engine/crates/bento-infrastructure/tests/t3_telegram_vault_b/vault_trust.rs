//! Headers are current only at this device's epoch, older ones never pass their
//! recovery wrap (or unverified snapshot pointer) forward, discovery never trusts the unauthenticated `created_at`,
//! and a removed device locks itself out and joins again under a fresh identity.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use chrono::{Duration, TimeZone, Utc};
use serde_json::{Value, json};

use bento_adapters::fake_telegram::FakeTelegramCloud;
use bento_application::devices::DeviceService;
use bento_application::vault::{LAYOUT_KEY, VaultStatePort};
use bento_domain::errors::DomainError;
use bento_domain::security::VaultKeyring;
use bento_domain::sync_state::DEVICE_REMOVED;
use bento_domain::vault::{DEVICE_REMOVED_REASON, SnapshotPointer, VaultHeader, VaultLayout, VaultState};
use bento_ports::key_store::{KeyStorePort, VAULT_KEYRING};
use bento_ports::pairing::DeviceRepositoryPort;

use crate::support::{VaultDevice, last_group, make_vault_device};

const DIGEST: &str = "LXEWQrcmsEQBYnyp-6wy9chTD7GQPMTbAiWHF5IaSIE";

fn devices(device: &VaultDevice) -> DeviceService {
    let clock = device.clock.clone();
    DeviceService::new(
        device.devices.clone(),
        device.vault.clone(),
        device.runtime.account.clone(),
        device.transport.clone(),
        device.crypto.clone(),
        Some(Arc::new(move || clock.now())),
    )
}

fn what(error: &DomainError) -> Option<&str> {
    error.details.get("what").and_then(Value::as_str)
}

async fn host_and_guest(root: &Path) -> (VaultDevice, VaultDevice, String) {
    let cloud_dir = root.join("cloud");
    let host = make_vault_device(root, &cloud_dir, "desk");
    host.sign_in().await;
    let code = host.vault.create().await.unwrap().recovery_code;
    let guest = make_vault_device(root, &cloud_dir, "laptop");
    guest.sign_in().await;
    let context = host.vault.require().await.unwrap();
    guest.vault.install(&context.layout, &context.keyring).await.unwrap();
    let mut guest_row = guest.devices.list(false).await.unwrap().remove(0);
    guest_row.current = false;
    host.devices.save(&guest_row).await.unwrap();
    (host, guest, code)
}

/// What a removed device can still do: MAC a header with the epoch it kept and pin it, with its own kit.
async fn pin_forged_header(
    device: &VaultDevice,
    layout: &VaultLayout,
    keyring: &VaultKeyring,
    snapshot: Option<SnapshotPointer>,
) -> String {
    let code = device.crypto.generate_recovery_code();
    let mut header = VaultHeader {
        vault_id: layout.vault_id.clone(),
        created_at: Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap(),
        layout: layout.clone(),
        current_epoch: keyring.current_epoch,
        recovery: device.crypto.wrap_for_recovery(keyring, &code).unwrap(),
        snapshot,
        mac: None,
    };
    header.mac = Some(
        device
            .crypto
            .header_mac(keyring, &header.canonical_unsigned_bytes())
            .unwrap(),
    );
    device
        .runtime
        .transport
        .publish_header_text(layout, &header.to_json())
        .await
        .unwrap();
    code
}

#[tokio::test]
async fn an_older_epoch_header_is_never_current_and_never_carries_its_kit_forward() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, guest, _) = host_and_guest(tmp.path()).await;
    let old = guest.vault.require().await.unwrap();
    let removal = devices(&host).remove(&old.device.device_id, &[]).await.unwrap();
    guest.sign_in().await; // its session was closed, but the account itself is still at hand
    let layout = old.layout.clone();
    let attacker_code = pin_forged_header(
        &guest,
        &layout,
        &old.keyring,
        Some(SnapshotPointer {
            message_id: 1,
            covers_through_message_id: 999,
            created_at: host.clock.now(),
            sha256: None,
        }),
    )
    .await;
    host.vault.invalidate();

    assert!(host.vault.read_header().await.unwrap().is_none());
    let status = host.vault.status().await.unwrap();
    assert!(!status.recovery_kit_saved);
    assert!(status.recovery_kit_stale);
    assert!(!host.vault.verify_recovery_code(&attacker_code).await.unwrap());
    let error = host
        .vault
        .update_header(&|mut header: VaultHeader| {
            header.snapshot = None;
            header
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, "integrity_failed");
    assert_eq!(what(&error), Some("vault_header_stale"));

    // "Genera un nuevo kit": a fresh wrap may build one epoch back, without the forged snapshot pointer.
    let fresh = host.vault.rotate_recovery_code().await.unwrap();
    let header = host.vault.read_header().await.unwrap().unwrap();
    assert_eq!(header.current_epoch, 2);
    assert!(header.snapshot.is_none());
    assert!(host.vault.verify_recovery_code(&fresh).await.unwrap());
    assert!(!host.vault.verify_recovery_code(&removal.recovery_code).await.unwrap());
    assert!(!host.vault.status().await.unwrap().recovery_kit_stale);

    // Two epochs back is never a base, not even for a fresh kit.
    pin_forged_header(&guest, &layout, &old.keyring, None).await;
    let rotated = host
        .crypto
        .rotate_keyring(&host.vault.require().await.unwrap().keyring)
        .unwrap();
    host.vault.update_keyring(&rotated).await.unwrap();
    let error = host.vault.rotate_recovery_code().await.unwrap_err();
    assert_eq!(error.code, "integrity_failed");
    assert_eq!(what(&error), Some("vault_header"));
}

#[tokio::test]
async fn the_rotating_device_keeps_the_snapshot_pointer_it_verified() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, guest, _) = host_and_guest(tmp.path()).await;
    let pointer = SnapshotPointer {
        message_id: 3,
        covers_through_message_id: 2,
        created_at: host.clock.now(),
        sha256: Some(DIGEST.to_string()),
    };
    let set = pointer.clone();
    host.vault
        .update_header(&move |mut header: VaultHeader| {
            header.snapshot = Some(set.clone());
            header
        })
        .await
        .unwrap();

    let guest_id = guest.vault.require().await.unwrap().device.device_id;
    devices(&host).remove(&guest_id, &[]).await.unwrap();

    let header = host.vault.read_header().await.unwrap().unwrap();
    assert_eq!(header.current_epoch, 2);
    assert_eq!(header.snapshot, Some(pointer));
}

#[tokio::test]
async fn published_headers_never_carry_a_snapshot_pointer_without_its_digest() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, _, _) = host_and_guest(tmp.path()).await;
    let legacy = SnapshotPointer {
        message_id: 3,
        covers_through_message_id: 2,
        created_at: host.clock.now(),
        sha256: None,
    };

    host.vault
        .update_header(&move |mut header: VaultHeader| {
            header.snapshot = Some(legacy.clone());
            header
        })
        .await
        .unwrap();

    let header = host.vault.read_header().await.unwrap().unwrap();
    assert!(header.snapshot.is_none());
}

#[tokio::test]
async fn the_rotated_kit_can_be_confirmed_on_the_removing_device() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, guest, _) = host_and_guest(tmp.path()).await;
    let guest_id = guest.vault.require().await.unwrap().device.device_id;
    let removal = devices(&host).remove(&guest_id, &[]).await.unwrap();

    let status = host
        .vault
        .confirm_recovery_kit(&last_group(&removal.recovery_code))
        .await
        .unwrap();

    assert!(status.recovery_kit_saved);
}

#[tokio::test]
async fn discovery_ignores_naive_timestamps_and_unlock_opens_the_header_the_code_unwraps() {
    let tmp = tempfile::tempdir().unwrap();
    let cloud_dir = tmp.path().join("cloud");
    let host = make_vault_device(tmp.path(), &cloud_dir, "desk");
    host.sign_in().await;
    let code = host.vault.create().await.unwrap().recovery_code;
    let genuine = host.vault.require().await.unwrap().layout;

    // Anyone with the account can create a look-alike vault with a newer (unauthenticated) `created_at`.
    let transport = host.runtime.transport.clone();
    let decoy_layout = transport.create_vault("vlt_decoy", None).await.unwrap();
    let decoy_keyring = host.crypto.generate_keyring("vlt_decoy").unwrap();
    let mut decoy = VaultHeader {
        vault_id: "vlt_decoy".to_string(),
        created_at: Utc.with_ymd_and_hms(2030, 1, 1, 0, 0, 0).unwrap(),
        layout: decoy_layout.clone(),
        current_epoch: 1,
        recovery: host
            .crypto
            .wrap_for_recovery(&decoy_keyring, &host.crypto.generate_recovery_code())
            .unwrap(),
        snapshot: None,
        mac: None,
    };
    decoy.mac = Some(
        host.crypto
            .header_mac(&decoy_keyring, &decoy.canonical_unsigned_bytes())
            .unwrap(),
    );
    transport
        .publish_header_text(&decoy_layout, &decoy.to_json())
        .await
        .unwrap();
    let naive_layout = transport.create_vault("vlt_naive", None).await.unwrap();
    let mut naive_header = decoy.clone();
    naive_header.vault_id = "vlt_naive".to_string();
    naive_header.layout = naive_layout.clone();
    let mut naive: Value = serde_json::from_str(&naive_header.to_json()).unwrap();
    naive["created_at"] = json!("2031-01-01T00:00:00");
    transport
        .publish_header_text(&naive_layout, &naive.to_string())
        .await
        .unwrap();

    let observer = make_vault_device(tmp.path(), &cloud_dir, "observer");
    observer.sign_in().await;
    let locked = observer.vault.status().await.unwrap();
    assert_eq!(locked.state, VaultState::Locked);
    assert_eq!(locked.vault_id.as_deref(), Some("vlt_decoy"));
    assert_eq!(locked.other_vaults, 1);

    observer.vault.unlock(&code).await.unwrap();

    assert_eq!(observer.vault.require().await.unwrap().layout, genuine);
    // A device holding keys picks the vault its keyring authenticates, whatever the timestamps say.
    host.state.delete_value(LAYOUT_KEY).await.unwrap();
    host.vault.invalidate();
    assert_eq!(
        host.vault.status().await.unwrap().vault_id.as_deref(),
        Some(genuine.vault_id.as_str())
    );
    let error = observer
        .vault
        .unlock(&host.crypto.generate_recovery_code())
        .await
        .unwrap_err();
    assert_eq!(error.code, "recovery_code_invalid");
}

#[tokio::test]
async fn a_removed_device_locks_itself_out_and_rejoins_with_a_fresh_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, guest, _) = host_and_guest(tmp.path()).await;
    let old = guest.vault.require().await.unwrap();
    devices(&host).remove(&old.device.device_id, &[]).await.unwrap();
    guest.sign_in().await; // a session younger than 24 h cannot be closed by the other device
    // What the sync engine does when a keys message rotates the vault without this device.
    guest
        .state
        .set_value(
            DEVICE_REMOVED,
            &json!({"device_id": old.device.device_id, "epoch": 2}).to_string(),
        )
        .await
        .unwrap();
    guest.vault.forget_keys_after_removal().await.unwrap();

    assert!(guest.key_store.get(VAULT_KEYRING).await.unwrap().is_none());
    let status = guest.vault.status().await.unwrap();
    assert_eq!(status.state, VaultState::Locked);
    assert_eq!(status.reason.as_deref(), Some(DEVICE_REMOVED_REASON));
    assert_eq!(status.vault_id.as_deref(), Some(old.layout.vault_id.as_str()));
    assert!(guest.vault.current().await.unwrap().is_none());
    assert_eq!(guest.vault.require().await.unwrap_err().code, "vault_locked");

    // Joining again (pairing reads the identity first) uses a new id peers never saw removed.
    let fresh = guest.vault.device_identity().await.unwrap();
    assert_ne!(fresh.device_id, old.device.device_id);
    assert!(guest.vault.device_identity().await.unwrap() == fresh);
    let keyring = host.vault.require().await.unwrap().keyring;
    guest.vault.install(&old.layout, &keyring).await.unwrap();

    let state = guest.vault.status().await.unwrap().state;
    assert!(
        matches!(state, VaultState::Ready | VaultState::Bootstrapping),
        "{state:?}"
    );
    assert!(guest.state.get_value(DEVICE_REMOVED).await.unwrap().is_none());
    let context = guest.vault.require().await.unwrap();
    assert!(context.device == fresh);
    assert_eq!(context.keyring.current_epoch, 2);
    let current: Vec<String> = guest
        .devices
        .list(false)
        .await
        .unwrap()
        .into_iter()
        .filter(|device| device.current)
        .map(|device| device.id)
        .collect();
    assert_eq!(current, vec![fresh.device_id.clone()]);
}

#[tokio::test]
async fn recovery_unlock_of_a_removed_device_installs_a_fresh_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let (_host, guest, code) = host_and_guest(tmp.path()).await;
    let old = guest.vault.require().await.unwrap();
    let mut own = guest
        .devices
        .list(false)
        .await
        .unwrap()
        .into_iter()
        .find(|device| device.current)
        .unwrap();
    // The removal op reached the guest; the person then opens the vault with the kit.
    own.removed_at = Some(guest.clock.now() - Duration::minutes(1));
    guest.devices.save(&own).await.unwrap();
    guest.key_store.delete(VAULT_KEYRING).await.unwrap();
    guest.vault.invalidate();

    guest.vault.unlock(&code).await.unwrap();

    let context = guest.vault.require().await.unwrap();
    assert_ne!(context.device.device_id, old.device.device_id);
    let registered: HashMap<String, _> = guest
        .devices
        .list(true)
        .await
        .unwrap()
        .into_iter()
        .map(|device| (device.id.clone(), device))
        .collect();
    let new_row = &registered[&context.device.device_id];
    assert!(new_row.current && new_row.active());
    assert!(registered[&old.device.device_id].removed_at.is_some());
}

/// Bento never edits the header; a removed device with a live session can, so an edited header is invalid.
#[tokio::test]
async fn an_edited_pinned_header_is_not_a_header_at_all() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, _, code) = host_and_guest(tmp.path()).await;
    let layout = host.vault.require().await.unwrap().layout;
    let cloud = FakeTelegramCloud::new(tmp.path().join("cloud"));
    assert!(host.vault.read_header().await.unwrap().is_some());
    let pinned = cloud
        .chat(layout.sync_channel_id, None)
        .unwrap()
        .pinned_message_id
        .unwrap();
    let text = host.runtime.transport.read_header_text(&layout).await.unwrap().unwrap();

    cloud
        .edit_message(layout.sync_channel_id, pinned, Some(&text), None, None)
        .unwrap(); // even unchanged

    host.vault.invalidate();
    assert!(host.vault.read_header().await.unwrap().is_none());
    assert_eq!(
        host.vault.update_header(&|header| header).await.unwrap_err().code,
        "integrity_failed"
    );
    assert!(!host.vault.verify_recovery_code(&code).await.unwrap());
    let stranger = make_vault_device(tmp.path(), &tmp.path().join("cloud"), "tablet");
    stranger.sign_in().await;
    assert_eq!(stranger.vault.status().await.unwrap().state, VaultState::NoVault);
}
