//! Device removal on the real stack: Telegram session termination and vault key rotation on the fake cloud.
//!
//! Each device is its own data
//! directory wired like production (`wiring::vault_session`, the cached fake Telegram runtime, the SQLite device
//! table); every device signs in to the same fake account in one shared cloud directory.

use std::path::Path;
use std::sync::Arc;

use bento_adapters::fake_telegram::cloud::FakeTelegramCloud;
use bento_adapters::fake_telegram::options::{FAKE_LOGIN_CODE, FakeTelegramOptions};
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_application::devices::{DeviceService, telegram_device_model};
use bento_application::sync::keys::{grant_auth_payload, parse_keys_message};
use bento_application::vault::VaultService;
use bento_domain::devices::{Device, DevicePlatform};
use bento_domain::security::{DeviceIdentity, SealPurpose, VaultKeyring};
use bento_domain::sync::SyncMessageKind;
use bento_domain::sync_codec::{b64url_decode, b64url_encode};
use bento_domain::vault::{VaultHeader, VaultLayout};
use bento_infrastructure::db::migrate::run_migrations;
use bento_infrastructure::mtproto::wiring::{key_store, telegram_runtime, try_session_factory, vault_session};
use bento_infrastructure::runtime::{
    FakeTelegramRuntimeOptions, TelegramRuntime, bento_device_model, create_fake_telegram_runtime,
};
use bento_infrastructure::settings::Settings;
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::security::VaultCryptoPort;
use bento_ports::telegram::TelegramAccountPort;
use chrono::Utc;
use serde_json::Value;

struct TestDevice {
    settings: Settings,
    vault: Arc<VaultService>,
    runtime: Arc<TelegramRuntime>,
    devices: Arc<SQLiteDeviceRepository>,
    crypto: Arc<dyn VaultCryptoPort>,
}

impl TestDevice {
    fn new(root: &Path, name: &str) -> Self {
        let settings = Settings {
            data_dir: root.join(name).to_string_lossy().into_owned(),
            storage_backend: "fake".to_owned(),
            fake_telegram_dir: root.join("cloud").to_string_lossy().into_owned(),
            ..Settings::default()
        };
        run_migrations(&settings).expect("migrations");
        let runtime = telegram_runtime(&settings).unwrap().expect("fake runtime");
        Self {
            vault: vault_session(&settings),
            devices: Arc::new(SQLiteDeviceRepository::new(try_session_factory(&settings).unwrap())),
            crypto: bento_infrastructure::mtproto::wiring::vault_crypto(),
            runtime,
            settings,
        }
    }

    async fn sign_in(&self) {
        self.runtime
            .account
            .start_phone_login("+57 300 000 0001")
            .await
            .unwrap();
        let status = self.runtime.account.submit_code(FAKE_LOGIN_CODE).await.unwrap();
        assert!(status.authorized());
    }

    /// The removal service, wired like `routes_pairing::pairing_components`; `account` replaces the runtime's.
    fn device_service(&self, account: Option<Arc<dyn TelegramAccountPort>>) -> DeviceService {
        DeviceService::new(
            self.devices.clone(),
            self.vault.clone(),
            account.unwrap_or_else(|| self.runtime.account.clone()),
            self.runtime.transport.clone(),
            self.crypto.clone(),
            None,
        )
    }

    /// An account on this device's session whose Telegram refuses to close other sessions (`SESSION_TOO_NEW`).
    fn too_new_account(&self) -> Arc<dyn TelegramAccountPort> {
        let store = key_store(&self.settings).unwrap();
        let options = FakeTelegramOptions {
            session_too_new: true,
            ..FakeTelegramOptions::default()
        };
        create_fake_telegram_runtime(
            &self.settings.fake_telegram_dir,
            store.clone(),
            FakeTelegramRuntimeOptions {
                options: Some(options),
                device_model: Some(bento_device_model(store)),
                ..Default::default()
            },
        )
        .account
    }

    async fn context(&self) -> (VaultLayout, VaultKeyring, DeviceIdentity) {
        let context = self.vault.current().await.unwrap().expect("vault installed");
        (context.layout, context.keyring, context.device)
    }

    async fn keyring(&self) -> VaultKeyring {
        self.context().await.1
    }

    async fn keys_messages(&self) -> Vec<Value> {
        let (layout, _, _) = self.context().await;
        let transport = &self.runtime.transport;
        let mut documents = Vec::new();
        for item in transport.list_sync_messages(&layout, 0, 1000).await.unwrap() {
            if item.kind == SyncMessageKind::Keys {
                let raw = transport
                    .download_sync_document(&layout, item.message_id, None)
                    .await
                    .unwrap();
                documents.push(serde_json::from_slice(&raw).unwrap());
            }
        }
        documents
    }
}

struct World {
    _root: tempfile::TempDir,
    cloud_dir: std::path::PathBuf,
    host: TestDevice,
    removed: TestDevice,
    kept: TestDevice,
    recovery_code: String,
}

/// A vault created by `host`; `laptop` and `desktop` hold the keyring and are listed on the host.
async fn vault_with_three_devices() -> World {
    let root = tempfile::tempdir().unwrap();
    let host = TestDevice::new(root.path(), "host");
    host.sign_in().await;
    let created = host.vault.create().await.unwrap();
    let (layout, keyring, _) = host.context().await;
    let mut others = Vec::new();
    for name in ["laptop", "desktop"] {
        let device = TestDevice::new(root.path(), name);
        device.sign_in().await;
        device.vault.install(&layout, &keyring).await.unwrap();
        let (_, _, identity) = device.context().await;
        host.devices
            .save(&Device::new(
                identity.device_id.clone(),
                format!("{name} · Linux"),
                DevicePlatform::Linux,
                b64url_encode(&identity.public_key),
                Utc::now(),
            ))
            .await
            .unwrap();
        others.push(device);
    }
    let kept = others.pop().unwrap();
    let removed = others.pop().unwrap();
    World {
        cloud_dir: root.path().join("cloud"),
        _root: root,
        host,
        removed,
        kept,
        recovery_code: created.recovery_code,
    }
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item.as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_a_device_rotates_keys_for_the_remaining_devices() {
    let world = vault_with_three_devices().await;
    let (host, removed, kept) = (&world.host, &world.removed, &world.kept);
    let (layout, old_keyring, host_identity) = host.context().await;
    let (_, removed_keyring, removed_identity) = removed.context().await;
    let (_, _, kept_identity) = kept.context().await;
    let crypto = host.crypto.clone();

    let removal = host
        .device_service(None)
        .remove(&removed_identity.device_id, &[])
        .await
        .unwrap();

    assert_eq!(removal.device.id, removed_identity.device_id);
    assert!(removal.device.removed_at.is_some());
    assert!(removal.telegram_session_closed);
    assert_ne!(removal.recovery_code, world.recovery_code);
    assert!(!removed.runtime.account.status().await.unwrap().authorized());
    let models: Vec<String> = FakeTelegramCloud::new(&world.cloud_dir)
        .authorizations(None)
        .unwrap()
        .into_iter()
        .map(|item| item.device_model)
        .collect();
    assert!(!models.contains(&telegram_device_model(&removed_identity.device_id)));
    assert!(models.contains(&telegram_device_model(&kept_identity.device_id)));

    let new_keyring = host.keyring().await;
    assert_eq!(new_keyring.current_epoch, old_keyring.current_epoch + 1);
    assert_eq!(
        new_keyring.keys[&old_keyring.current_epoch],
        old_keyring.keys[&old_keyring.current_epoch]
    );

    let messages = host.keys_messages().await;
    assert_eq!(messages.len(), 1);
    let keys = &messages[0];
    assert_eq!(keys["bento"], "keys");
    assert_eq!(keys["v"], 2);
    assert_eq!(keys["vault_id"], layout.vault_id.as_str());
    assert_eq!(keys["epoch"], new_keyring.current_epoch);
    assert_eq!(keys["sender_device_id"], host_identity.device_id.as_str());
    assert_eq!(
        strings(&keys["removed_device_ids"]),
        vec![removed_identity.device_id.clone()]
    );
    let message = parse_keys_message(&serde_json::to_vec(keys).unwrap()).unwrap();
    let mut recipients: Vec<&String> = message.grants.keys().collect();
    recipients.sort();
    let mut expected = vec![&host_identity.device_id, &kept_identity.device_id];
    expected.sort();
    assert_eq!(recipients, expected);

    let kept_grant = &message.grants[&kept_identity.device_id];
    let payload = grant_auth_payload(&message, &kept_identity.device_id, &kept_grant.sealed);
    assert!(crypto.verify_grant_auth(&kept_identity, &host_identity.public_key, &payload, &kept_grant.auth));
    assert!(
        !crypto.verify_grant_auth(&kept_identity, &removed_identity.public_key, &payload, &kept_grant.auth),
        "grants are authenticated by the sender's identity"
    );
    let aad = layout.vault_id.as_bytes();
    let granted = crypto
        .open_sealed(&kept_identity, &b64url_decode(&kept_grant.sealed).unwrap(), aad)
        .unwrap();
    let granted_keyring = crypto.keyring_from_bytes(&granted).unwrap();
    assert_eq!(granted_keyring, new_keyring);
    for grant in message.grants.values() {
        let error = crypto
            .open_sealed(&removed_identity, &b64url_decode(&grant.sealed).unwrap(), aad)
            .unwrap_err();
        assert_eq!(error.code, "integrity_failed");
    }

    let batch = crypto
        .seal(&new_keyring, SealPurpose::Sync, b"new batch after removal", b"")
        .unwrap();
    assert_eq!(
        crypto
            .open(&removed_keyring, SealPurpose::Sync, &batch, b"")
            .unwrap_err()
            .code,
        "integrity_failed"
    );
    assert_eq!(
        crypto.open(&granted_keyring, SealPurpose::Sync, &batch, b"").unwrap(),
        b"new batch after removal"
    );

    let text = host.runtime.transport.read_header_text(&layout).await.unwrap().unwrap();
    let header = VaultHeader::from_json(&text).unwrap();
    assert_eq!(header.current_epoch, new_keyring.current_epoch);
    assert!(crypto.verify_header_mac(&new_keyring, &header.canonical_unsigned_bytes(), header.mac.as_deref()));
    assert_eq!(
        crypto
            .unwrap_with_recovery(&header.recovery, &world.recovery_code, &layout.vault_id)
            .unwrap_err()
            .code,
        "recovery_code_invalid"
    );
    assert_eq!(
        crypto
            .unwrap_with_recovery(&header.recovery, &removal.recovery_code, &layout.vault_id)
            .unwrap(),
        new_keyring
    );

    let service = host.device_service(None);
    let listed = service.list(false).await.unwrap();
    let mut ids: Vec<&String> = listed.iter().map(|device| &device.id).collect();
    ids.sort();
    assert_eq!(ids, expected);
    let current: Vec<bool> = listed
        .iter()
        .filter(|device| device.id == host_identity.device_id)
        .map(|device| device.current)
        .collect();
    assert_eq!(current, vec![true]);
    let everything = service.list(true).await.unwrap();
    assert!(everything.iter().any(|device| device.id == removed_identity.device_id));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removal_continues_when_telegram_says_the_session_is_too_new() {
    let world = vault_with_three_devices().await;
    let (host, removed) = (&world.host, &world.removed);
    let (_, _, removed_identity) = removed.context().await;
    let service = host.device_service(Some(host.too_new_account()));

    let removal = service.remove(&removed_identity.device_id, &[]).await.unwrap();
    assert!(!removal.telegram_session_closed);
    assert!(removed.runtime.account.status().await.unwrap().authorized());
    assert_eq!(host.keyring().await.current_epoch, 2);

    // Retrying the removal rotates again and returns another recovery code.
    let retry = service.remove(&removed_identity.device_id, &[]).await.unwrap();
    assert_ne!(retry.recovery_code, removal.recovery_code);
    assert_eq!(host.keyring().await.current_epoch, 3);
    assert_eq!(host.keys_messages().await.len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removal_guards() {
    let world = vault_with_three_devices().await;
    let host = &world.host;
    let (_, _, identity) = host.context().await;
    let service = host.device_service(None);
    assert_eq!(
        service.remove(&identity.device_id, &[]).await.unwrap_err().code,
        "device_is_current"
    );
    assert_eq!(
        service.remove("dev_missing", &[]).await.unwrap_err().code,
        "device_not_found"
    );
    assert_eq!(host.keyring().await.current_epoch, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rename_validates_and_persists() {
    let world = vault_with_three_devices().await;
    let host = &world.host;
    let (_, _, laptop) = world.removed.context().await;
    let (_, _, identity) = host.context().await;
    let service = host.device_service(None);

    let renamed = service.rename(&laptop.device_id, "  Portátil   de Ana ").await.unwrap();
    assert_eq!(renamed.name, "Portátil de Ana");
    let stored = host.devices.get(&laptop.device_id).await.unwrap().unwrap();
    assert_eq!(stored.name, "Portátil de Ana");
    let current = service.rename(&identity.device_id, "Oficina").await.unwrap();
    assert!(current.current && current.last_seen_at.is_some());
}

/// #153: a new recovery kit rotates the vault keys like a removal, but every device keeps access, and a leaked old
/// kit (code plus its header) only opens the keys from before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_kit_rotates_keys_for_every_device_and_the_old_kit_stays_behind() {
    let world = vault_with_three_devices().await;
    let (host, laptop, desktop) = (&world.host, &world.removed, &world.kept);
    let (layout, old_keyring, host_identity) = host.context().await;
    let (_, _, laptop_identity) = laptop.context().await;
    let (_, _, desktop_identity) = desktop.context().await;
    let crypto = host.crypto.clone();
    let old_text = host.runtime.transport.read_header_text(&layout).await.unwrap().unwrap();
    let old_header = VaultHeader::from_json(&old_text).unwrap();

    let code = host.device_service(None).rotate_for_new_kit().await.unwrap();

    assert_ne!(code, world.recovery_code);
    for device in [host, laptop, desktop] {
        assert!(device.runtime.account.status().await.unwrap().authorized());
    }
    let new_keyring = host.keyring().await;
    assert_eq!(new_keyring.current_epoch, old_keyring.current_epoch + 1);

    let messages = host.keys_messages().await;
    assert_eq!(messages.len(), 1);
    assert!(
        messages[0]["removed_device_ids"]
            .as_array()
            .is_none_or(|items| items.is_empty())
    );
    let message = parse_keys_message(&serde_json::to_vec(&messages[0]).unwrap()).unwrap();
    let mut recipients: Vec<&String> = message.grants.keys().collect();
    recipients.sort();
    let mut expected = vec![
        &host_identity.device_id,
        &laptop_identity.device_id,
        &desktop_identity.device_id,
    ];
    expected.sort();
    assert_eq!(recipients, expected, "every device keeps access");
    let grant = &message.grants[&laptop_identity.device_id];
    let granted = crypto
        .open_sealed(
            &laptop_identity,
            &b64url_decode(&grant.sealed).unwrap(),
            layout.vault_id.as_bytes(),
        )
        .unwrap();
    assert_eq!(crypto.keyring_from_bytes(&granted).unwrap(), new_keyring);

    // The leaked old kit: its code still opens the old header (a copy may survive), but only the old keys.
    let leaked = crypto
        .unwrap_with_recovery(&old_header.recovery, &world.recovery_code, &layout.vault_id)
        .unwrap();
    assert_eq!(leaked.current_epoch, old_keyring.current_epoch);
    assert!(!leaked.keys.contains_key(&new_keyring.current_epoch));
    let batch = crypto
        .seal(&new_keyring, SealPurpose::Sync, b"written after the new kit", b"")
        .unwrap();
    assert_eq!(
        crypto.open(&leaked, SealPurpose::Sync, &batch, b"").unwrap_err().code,
        "integrity_failed"
    );

    let text = host.runtime.transport.read_header_text(&layout).await.unwrap().unwrap();
    let header = VaultHeader::from_json(&text).unwrap();
    assert_eq!(header.current_epoch, new_keyring.current_epoch);
    assert_eq!(
        crypto
            .unwrap_with_recovery(&header.recovery, &world.recovery_code, &layout.vault_id)
            .unwrap_err()
            .code,
        "recovery_code_invalid"
    );
    assert_eq!(
        crypto
            .unwrap_with_recovery(&header.recovery, &code, &layout.vault_id)
            .unwrap(),
        new_keyring
    );
    let listed = host.device_service(None).list(false).await.unwrap();
    assert_eq!(listed.len(), 3, "nobody was removed");
}
