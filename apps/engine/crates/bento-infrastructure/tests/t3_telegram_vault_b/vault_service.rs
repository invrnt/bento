//! The vault service cases that the in-memory unit tests of `bento_application::vault` do not
//! cover: real crypto and the fake cloud, discovery across devices, the storage-backend preference, device removal
//! through the real vault session and the sync signal.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Duration;
use parking_lot::Mutex;
use serde_json::Value;

use bento_adapters::settings::sqlite_settings::SQLiteSettingsRepository;
use bento_application::devices::DeviceService;
use bento_application::vault::{BOOTSTRAP_PENDING_KEY, SyncSignalPort, VaultStatePort};
use bento_domain::errors::DomainError;
use bento_domain::sync::{SyncState, SyncStatus};
use bento_domain::vault::VaultState;
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::settings::SettingsRepositoryPort;

use crate::support::{is_recovery_code, make_vault_device};

#[tokio::test]
async fn create_publishes_a_real_recovery_wrap_and_announces_the_device_model() {
    let tmp = tempfile::tempdir().unwrap();
    let cloud_dir = tmp.path().join("cloud");
    let device = make_vault_device(tmp.path(), &cloud_dir, "desk");
    device.sign_in().await;
    let code = device.vault.create().await.unwrap().recovery_code;
    assert!(is_recovery_code(&code));

    let context = device.vault.require().await.unwrap();
    let cloud = device.cloud();
    let pinned = cloud
        .chat(context.layout.sync_channel_id, None)
        .unwrap()
        .pinned_message_id
        .unwrap();
    let text = cloud
        .message(context.layout.sync_channel_id, pinned, None)
        .unwrap()
        .unwrap()
        .text
        .unwrap();
    assert!(!text.contains(&code));
    let payload: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(payload["recovery"]["alg"], "hkdf-aesgcm-v1");
    // Telegram lists this session as "Bento (<last 6 chars of the device id>)".
    let suffix: String = context
        .device
        .device_id
        .chars()
        .rev()
        .take(6)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let models: Vec<String> = cloud
        .authorizations(None)
        .unwrap()
        .into_iter()
        .map(|item| item.device_model)
        .collect();
    assert!(models.contains(&format!("Bento ({suffix})")), "{models:?}");
}

#[tokio::test]
async fn discovery_picks_the_newest_vault_and_counts_the_others() {
    let tmp = tempfile::tempdir().unwrap();
    let cloud_dir = tmp.path().join("cloud");
    let old = make_vault_device(tmp.path(), &cloud_dir, "desk");
    old.sign_in().await;
    old.vault.create().await.unwrap();
    let old_id = old.vault.status().await.unwrap().vault_id;
    let newer = make_vault_device(tmp.path(), &cloud_dir, "newer");
    newer.sign_in().await;
    // Simulate an account that already holds two vaults (e.g. created by two first-run devices).
    newer.clock.advance(Duration::days(3));
    newer.hooks().hide_vaults = true;
    let created = newer.vault.create().await.unwrap();
    newer.hooks().hide_vaults = false;
    let observer = make_vault_device(tmp.path(), &cloud_dir, "observer");
    observer.sign_in().await;

    let status = observer.vault.status().await.unwrap();

    assert_eq!(status.state, VaultState::Locked);
    assert_eq!(status.vault_id, created.status.vault_id);
    assert_ne!(status.vault_id, old_id);
    assert_eq!(status.other_vaults, 1);
}

#[tokio::test]
async fn a_saved_local_choice_becomes_telegram_once_a_vault_exists() {
    let tmp = tempfile::tempdir().unwrap();
    let device = make_vault_device(tmp.path(), &tmp.path().join("cloud"), "desk");
    let settings = SQLiteSettingsRepository::new(device.db.clone(), device.clock.clone(), None);
    let values = HashMap::from([("storage_backend".to_string(), "\"local\"".to_string())]);
    settings.compare_and_set(0, &values, &HashMap::new()).await.unwrap();
    device.sign_in().await;

    device.vault.create().await.unwrap();

    let persisted = settings.load().await.unwrap();
    let backend: Value = serde_json::from_str(&persisted.values["storage_backend"]).unwrap();
    assert_eq!(backend, "telegram");
    assert_eq!(persisted.revision, 2);
}

#[tokio::test]
async fn device_removal_rotates_keys_through_the_real_vault_session() {
    let tmp = tempfile::tempdir().unwrap();
    let cloud_dir = tmp.path().join("cloud");
    let first = make_vault_device(tmp.path(), &cloud_dir, "desk");
    first.sign_in().await;
    let old_code = first.vault.create().await.unwrap().recovery_code;
    let context = first.vault.require().await.unwrap();
    let guest = make_vault_device(tmp.path(), &cloud_dir, "guest");
    guest.sign_in().await;
    guest.vault.install(&context.layout, &context.keyring).await.unwrap();
    let mut guest_row = guest.devices.list(false).await.unwrap().remove(0);
    guest_row.current = false;
    first.devices.save(&guest_row).await.unwrap();
    let service = DeviceService::new(
        first.devices.clone(),
        first.vault.clone(),
        first.runtime.account.clone(),
        first.transport.clone(),
        first.crypto.clone(),
        None,
    );

    let removal = service.remove(&guest_row.id, &[]).await.unwrap();

    assert!(removal.device.removed_at.is_some());
    assert!(is_recovery_code(&removal.recovery_code));
    // Telegram matched the guest's session by its announced "Bento (<suffix>)" name.
    assert!(removal.telegram_session_closed);
    let rotated = first.vault.require().await.unwrap();
    assert_eq!(rotated.keyring.current_epoch, 2);
    let header = first.vault.read_header().await.unwrap().unwrap();
    assert_eq!(header.current_epoch, 2);
    assert!(!first.vault.verify_recovery_code(&old_code).await.unwrap());
    assert!(first.vault.verify_recovery_code(&removal.recovery_code).await.unwrap());
}

struct SyncStub {
    status: Mutex<SyncStatus>,
    requests: Mutex<usize>,
}

#[async_trait]
impl SyncSignalPort for SyncStub {
    async fn status(&self) -> Result<SyncStatus, DomainError> {
        Ok(self.status.lock().clone())
    }

    async fn request_sync(&self) -> Result<(), DomainError> {
        *self.requests.lock() += 1;
        Ok(())
    }
}

#[tokio::test]
async fn bootstrapping_follows_the_sync_engine_and_changes_request_a_sync() {
    let tmp = tempfile::tempdir().unwrap();
    let cloud_dir = tmp.path().join("cloud");
    let first = make_vault_device(tmp.path(), &cloud_dir, "desk");
    first.sign_in().await;
    let code = first.vault.create().await.unwrap().recovery_code;
    let laptop = make_vault_device(tmp.path(), &cloud_dir, "laptop");
    let sync = Arc::new(SyncStub {
        status: Mutex::new(SyncStatus::new(SyncState::Idle)),
        requests: Mutex::new(0),
    });
    *laptop.sync.lock() = Some(sync.clone());
    laptop.sign_in().await;

    // The worker has not pulled yet.
    assert_eq!(
        laptop.vault.unlock(&code).await.unwrap().state,
        VaultState::Bootstrapping
    );
    assert_eq!(*sync.requests.lock(), 1);
    *sync.status.lock() = SyncStatus::new(SyncState::Bootstrapping);
    assert_eq!(laptop.vault.status().await.unwrap().state, VaultState::Bootstrapping);
    laptop.clock.advance(Duration::seconds(5));
    let mut idle = SyncStatus::new(SyncState::Idle);
    idle.last_pull_at = Some(laptop.clock.now());
    *sync.status.lock() = idle;
    assert_eq!(laptop.vault.status().await.unwrap().state, VaultState::Ready);
    assert_eq!(
        laptop.state.get_value(BOOTSTRAP_PENDING_KEY).await.unwrap().as_deref(),
        Some("0")
    );
    let context = laptop.vault.require().await.unwrap();
    laptop.vault.install(&context.layout, &context.keyring).await.unwrap();
    assert_eq!(*sync.requests.lock(), 2);
}
