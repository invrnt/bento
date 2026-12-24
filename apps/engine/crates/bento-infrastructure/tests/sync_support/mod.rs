//! Two (or more) Bento devices of one account in one process: separate SQLite catalogs and key stores on a shared
//! fake Telegram cloud, each with a test `VaultSessionPort` built on the fake transport and `VaultCrypto`.
//!
//! Every integration test file of the sync area includes it
//! with `mod sync_support;`.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use bento_adapters::db::engine::{Database, DbError};
use bento_adapters::fake_telegram::options::{FAKE_LOGIN_CODE, FakeTelegramOptions};
use bento_adapters::media::catalog::SQLiteBlobRefCatalog;
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_adapters::repositories::{SQLiteAlbumRepository, SQLiteAssetRepository, SQLiteFolderRepository};
use bento_adapters::security::key_store::InMemoryKeyStore;
use bento_adapters::security::vault_crypto::VaultCrypto;
use bento_adapters::sync::{SQLiteSyncAdapters, SQLiteSyncAdaptersOptions, install_change_capture_with};
use bento_application::drive::DriveUseCases;
use bento_application::photos::{PhotosUseCases, PhotosUseCasesOptions};
use bento_application::sync::engine::{DeviceRemovalPort, SyncEngine, SyncEngineDeps, SyncEngineOptions, SyncPolicy};
use bento_domain::account::TelegramAccount;
use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, ProcessingState};
use bento_domain::devices::{Device, DevicePlatform};
use bento_domain::errors::DomainError;
use bento_domain::manifest::{ManifestEntityType, ManifestEvent, ManifestEventType};
use bento_domain::security::{DeviceIdentity, EncryptionMetadata, EncryptionMode, SealPurpose, VaultKeyring};
use bento_domain::storage::{BlobKind, BlobPart, BlobRef, StorageBackend};
use bento_domain::sync::{SyncBatch, SyncEntity, SyncMessageKind, SyncMessageRef, SyncOpKind, SyncOperation};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::vault::{VaultHeader, VaultLayout, VaultState, VaultStatus};
use bento_infrastructure::runtime::{FakeTelegramRuntimeOptions, TelegramRuntime, create_fake_telegram_runtime};
use bento_ports::device::NotifierPort;
use bento_ports::manifest::ManifestJournalPort;
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::repositories::{AssetRepositoryPort, ClockPort};
use bento_ports::security::VaultCryptoPort;
use bento_ports::sync::SyncOutboxStorePort;
use bento_ports::telegram::VaultTransportPort;
use bento_ports::vault::{HeaderMutation, VaultContext, VaultSessionPort};
use chrono::{DateTime, Duration, NaiveDateTime, TimeZone, Utc};
use parking_lot::Mutex;
use rusqlite::types::ValueRef;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

pub const VAULT_ID: &str = "vlt_sync_test";

pub fn account() -> TelegramAccount {
    TelegramAccount::new(777_000_001, "Ana Demo")
}

pub fn crypto() -> Arc<dyn VaultCryptoPort> {
    static CRYPTO: once_cell::sync::Lazy<Arc<VaultCrypto>> =
        once_cell::sync::Lazy::new(|| Arc::new(VaultCrypto::default()));
    CRYPTO.clone()
}

pub fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

// Clock --------------------------------------------------------------------------------------------------------

/// Shared wall clock of every device (ms for HLCs, datetimes for rows).
pub struct SyncClock {
    current: Mutex<DateTime<Utc>>,
}

impl SyncClock {
    pub fn new() -> Arc<Self> {
        Self::at(Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap())
    }

    pub fn at(current: DateTime<Utc>) -> Arc<Self> {
        Arc::new(Self {
            current: Mutex::new(current),
        })
    }

    pub fn now_ms(&self) -> i64 {
        self.current.lock().timestamp_millis()
    }

    /// Default: one second.
    pub fn advance(&self, seconds: f64) {
        let mut current = self.current.lock();
        *current += Duration::microseconds((seconds * 1_000_000.0).round() as i64);
    }

    pub fn tick(&self) {
        self.advance(1.0);
    }

    pub fn set(&self, value: DateTime<Utc>) {
        *self.current.lock() = value;
    }
}

impl ClockPort for SyncClock {
    fn now(&self) -> DateTime<Utc> {
        *self.current.lock()
    }
}

pub struct NoopManifest;

#[async_trait]
impl ManifestJournalPort for NoopManifest {
    async fn next_id(&self) -> Result<String, DomainError> {
        Ok(format!("evt_{}", uuid::Uuid::new_v4().simple()))
    }

    async fn append(
        &self,
        r#type: ManifestEventType,
        entity_type: ManifestEntityType,
        entity_id: &str,
        payload: Map<String, Value>,
    ) -> Result<ManifestEvent, DomainError> {
        Ok(ManifestEvent {
            id: "evt_noop".into(),
            type_: r#type,
            entity_type,
            entity_id: entity_id.to_string(),
            payload,
            created_at: Utc::now(),
        })
    }

    async fn export_jsonl(&self) -> Result<(), DomainError> {
        Ok(())
    }
}

// Vault session ------------------------------------------------------------------------------------------------

/// `VaultSessionPort` test double: layout and keyring in memory, header through the fake transport.
pub struct FakeVaultSession {
    pub runtime: TelegramRuntime,
    pub identity: DeviceIdentity,
    pub layout: Mutex<Option<VaultLayout>>,
    pub keyring: Mutex<Option<VaultKeyring>>,
    pub keyring_updates: Mutex<Vec<VaultKeyring>>,
}

impl FakeVaultSession {
    pub fn new(runtime: TelegramRuntime, identity: DeviceIdentity) -> Self {
        Self {
            runtime,
            identity,
            layout: Mutex::new(None),
            keyring: Mutex::new(None),
            keyring_updates: Mutex::new(Vec::new()),
        }
    }

    pub fn layout(&self) -> Option<VaultLayout> {
        self.layout.lock().clone()
    }

    pub fn keyring(&self) -> Option<VaultKeyring> {
        self.keyring.lock().clone()
    }

    pub fn set_keyring(&self, keyring: Option<VaultKeyring>) {
        *self.keyring.lock() = keyring;
    }
}

#[async_trait]
impl VaultSessionPort for FakeVaultSession {
    async fn status(&self) -> Result<VaultStatus, DomainError> {
        let Some(layout) = self.layout() else {
            return Ok(VaultStatus::new(VaultState::NoVault));
        };
        let state = if self.keyring().is_none() {
            VaultState::Locked
        } else {
            VaultState::Ready
        };
        Ok(VaultStatus {
            vault_id: Some(layout.vault_id),
            ..VaultStatus::new(state)
        })
    }

    async fn current(&self) -> Result<Option<VaultContext>, DomainError> {
        match (self.layout(), self.keyring()) {
            (Some(layout), Some(keyring)) => Ok(Some(VaultContext::personal(
                layout,
                keyring,
                self.identity.clone(),
                account(),
            ))),
            _ => Ok(None),
        }
    }

    async fn require(&self) -> Result<VaultContext, DomainError> {
        Ok(self.current().await?.expect("the vault is ready"))
    }

    async fn device_identity(&self) -> Result<DeviceIdentity, DomainError> {
        Ok(self.identity.clone())
    }

    async fn install(&self, layout: &VaultLayout, keyring: &VaultKeyring) -> Result<VaultStatus, DomainError> {
        *self.layout.lock() = Some(layout.clone());
        *self.keyring.lock() = Some(keyring.clone());
        self.status().await
    }

    async fn update_keyring(&self, keyring: &VaultKeyring) -> Result<(), DomainError> {
        *self.keyring.lock() = Some(keyring.clone());
        self.keyring_updates.lock().push(keyring.clone());
        Ok(())
    }

    async fn read_header(&self) -> Result<Option<VaultHeader>, DomainError> {
        let layout = self.layout().expect("a vault");
        let keyring = self.keyring().expect("a keyring");
        let Some(text) = self.runtime.transport.read_header_text(&layout).await? else {
            return Ok(None);
        };
        let header = VaultHeader::from_json(&text)?;
        // A header is MACed with the epoch it declares; after a local rotation that is older than ours.
        if !keyring.keys.contains_key(&header.current_epoch) {
            return Ok(None);
        }
        let at_epoch = VaultKeyring {
            current_epoch: header.current_epoch,
            ..keyring
        };
        if !crypto().verify_header_mac(&at_epoch, &header.canonical_unsigned_bytes(), header.mac.as_deref()) {
            return Ok(None);
        }
        Ok(Some(header))
    }

    async fn update_header(&self, mutate: HeaderMutation<'_>) -> Result<VaultHeader, DomainError> {
        let layout = self.layout().expect("a vault");
        let keyring = self.keyring().expect("a keyring");
        let current = self.read_header().await?.expect("a valid header");
        let updated = mutate(current);
        let signed = sign_header(updated, &keyring);
        self.runtime
            .transport
            .publish_header_text(&layout, &signed.to_json())
            .await?;
        Ok(signed)
    }
}

#[async_trait]
impl DeviceRemovalPort for FakeVaultSession {
    /// What `VaultService` does once sync learns this device was removed.
    async fn forget_keys_after_removal(&self) -> Result<(), DomainError> {
        *self.keyring.lock() = None;
        Ok(())
    }
}

pub fn sign_header(header: VaultHeader, keyring: &VaultKeyring) -> VaultHeader {
    let mac = crypto()
        .header_mac(keyring, &header.canonical_unsigned_bytes())
        .unwrap();
    VaultHeader {
        mac: Some(mac),
        ..header
    }
}

// Device -------------------------------------------------------------------------------------------------------

pub struct SyncDevice {
    pub name: String,
    pub dir: PathBuf,
    pub db: Database,
    pub adapters: SQLiteSyncAdapters,
    pub vault: Arc<FakeVaultSession>,
    pub runtime: TelegramRuntime,
    pub engine: Arc<SyncEngine>,
    pub clock: Arc<SyncClock>,
}

impl SyncDevice {
    pub fn device_id(&self) -> String {
        self.vault.identity.device_id.clone()
    }

    pub fn assets(&self) -> Arc<SQLiteAssetRepository> {
        Arc::new(SQLiteAssetRepository::new(self.db.clone()))
    }

    pub fn folders(&self) -> Arc<SQLiteFolderRepository> {
        Arc::new(SQLiteFolderRepository::new(self.db.clone()))
    }

    pub fn albums(&self) -> Arc<SQLiteAlbumRepository> {
        Arc::new(SQLiteAlbumRepository::new(self.db.clone()))
    }

    pub fn devices(&self) -> Arc<SQLiteDeviceRepository> {
        Arc::new(SQLiteDeviceRepository::new(self.db.clone()))
    }

    pub fn blob_refs(&self) -> SQLiteBlobRefCatalog {
        SQLiteBlobRefCatalog::new(self.db.clone(), self.clock.clone())
    }

    pub fn drive(&self) -> DriveUseCases {
        DriveUseCases::new(
            self.assets(),
            self.folders(),
            Arc::new(NoopManifest),
            self.clock.clone(),
        )
    }

    pub fn photos(&self) -> PhotosUseCases {
        PhotosUseCases::new(
            self.assets(),
            self.albums(),
            self.clock.clone(),
            PhotosUseCasesOptions::default(),
        )
    }

    /// What `VaultSessionPort` does on create/unlock/install: record this device in its own registry.
    pub async fn register(&self) {
        self.devices()
            .save(&Device {
                id: self.device_id(),
                name: format!("{} · Linux", self.name),
                platform: DevicePlatform::Linux,
                public_key: b64url_encode(&self.vault.identity.public_key),
                added_at: self.clock.now(),
                telegram_auth_hash: None,
                last_seen_at: None,
                removed_at: None,
                current: true,
                introduced_by: None,
                first_seen_at: None,
                reviewed_at: None,
            })
            .await
            .unwrap();
    }

    pub async fn context(&self) -> VaultContext {
        self.vault.require().await.unwrap()
    }

    /// One full cycle: attach, flush everything pending, pull to the tip, snapshot check.
    pub async fn sync(&self) {
        self.engine.sync_once(self.context().await, true).await.unwrap();
    }

    pub async fn try_sync(&self) -> Result<VaultContext, DomainError> {
        let context = self.vault.require().await?;
        self.engine.sync_once(context, true).await
    }

    pub async fn push(&self) -> i64 {
        let context = self.engine.prepare(self.context().await).await.unwrap();
        self.engine.flush(&context, true, None).await.unwrap()
    }

    pub async fn pull(&self) -> bento_application::sync::PullResult {
        let context = self.engine.prepare(self.context().await).await.unwrap();
        self.engine.pull(context).await.unwrap().1
    }

    pub fn new_asset(&self, asset_id: &str, filename: &str, folder_id: Option<&str>) -> Asset {
        let now = self.clock.now();
        let mut exif = Map::new();
        exif.insert("camera".into(), json!("test"));
        Asset::new(
            asset_id,
            AssetKind::Image,
            AssetMode::Photos,
            folder_id.map(str::to_string),
            filename,
            AssetMetadata {
                taken_at: Some(now),
                exif: Some(exif),
                ..AssetMetadata::new(filename, "image/jpeg", 1234, sha256_hex(asset_id)).unwrap()
            },
            ProcessingState::Indexed,
            false,
            now,
            now,
        )
        .unwrap()
    }

    /// Adds an asset with a remote blob.
    pub async fn add_asset_with(&self, asset_id: &str, filename: &str, folder_id: Option<&str>, remote: bool) -> Asset {
        let asset = self.new_asset(asset_id, filename, folder_id);
        self.assets().add(&asset).await.unwrap();
        if remote {
            self.store_remote_original(asset_id, None).await;
        }
        asset
    }

    pub async fn add_asset(&self, asset_id: &str, filename: &str) -> Asset {
        self.add_asset_with(asset_id, filename, None, true).await
    }

    pub fn remote_original(&self, asset_id: &str, blob_id: Option<&str>) -> BlobRef {
        let id = blob_id
            .map(str::to_string)
            .unwrap_or_else(|| format!("blob_{asset_id}"));
        BlobRef {
            sha256: Some(sha256_hex(asset_id)),
            encryption: EncryptionMetadata {
                key_epoch: Some(1),
                format_version: 2,
                ..EncryptionMetadata::new(EncryptionMode::AesGcmStream)
            },
            parts: vec![BlobPart {
                index: 0,
                channel_id: "-1001000000001".into(),
                message_id: "7".into(),
                size_bytes: 1290,
            }],
            ..BlobRef::new(
                id.clone(),
                Some(asset_id.to_string()),
                StorageBackend::Telegram,
                BlobKind::Original,
                format!("vault/{id}"),
                1290,
            )
            .unwrap()
        }
    }

    pub async fn store_remote_original(&self, asset_id: &str, blob_id: Option<&str>) -> BlobRef {
        let blob = self.remote_original(asset_id, blob_id);
        self.blob_refs().add(&blob).await.unwrap();
        blob
    }

    pub async fn store_local_original(&self, asset_id: &str) -> BlobRef {
        let blob = BlobRef {
            sha256: Some(sha256_hex(asset_id)),
            ..BlobRef::new(
                format!("blob_{asset_id}"),
                Some(asset_id.to_string()),
                StorageBackend::Local,
                BlobKind::Original,
                format!("originals/{asset_id}"),
                1234,
            )
            .unwrap()
        };
        self.blob_refs().add(&blob).await.unwrap();
        blob
    }

    /// Delete one row in a captured session. `table` and `where_sql` are trusted.
    pub fn purge(&self, table: &str, where_sql: &str) {
        let deleted = self
            .db
            .transaction(|session| session.delete_where(table, where_sql, &[]))
            .unwrap();
        assert_eq!(deleted, 1, "{table} WHERE {where_sql}");
    }

    /// Raw SQL in autocommit mode (never captured).
    pub fn exec(&self, sql: &str) {
        self.db
            .with_conn(|conn| conn.execute_batch(sql).map_err(DbError::from))
            .unwrap();
    }

    pub fn count(&self, sql: &str) -> i64 {
        self.db
            .with_conn(|conn| conn.query_row(sql, [], |row| row.get(0)).map_err(DbError::from))
            .unwrap()
    }

    /// The first column of every row, as text (NULL -> None).
    pub fn strings(&self, sql: &str) -> Vec<Option<String>> {
        self.rows(sql)
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .next()
                    .and_then(|value| value.as_str().map(str::to_string))
            })
            .collect()
    }

    /// Every row as JSON values (datetimes are left as stored).
    pub fn rows(&self, sql: &str) -> Vec<Vec<Value>> {
        query_rows(&self.db, sql)
    }
}

/// How a device's engine is built. `Default` is (`SyncPolicy(post_interval_seconds=0)`,
/// the real `VaultCrypto`, the device's own SQLite outbox and fake transport, no notifier).
#[derive(Clone)]
pub struct EngineSetup {
    pub policy: SyncPolicy,
    /// Replaces the engine's `VaultCryptoPort`.
    pub crypto: Option<Arc<dyn VaultCryptoPort>>,
    /// Replaces the engine's outbox (wrappers that fail on purpose).
    pub outbox: Option<Arc<dyn SyncOutboxStorePort>>,
    /// Replaces the engine's transport.
    pub transport: Option<Arc<dyn VaultTransportPort>>,
    pub notifier: Option<Arc<dyn NotifierPort>>,
}

impl Default for EngineSetup {
    fn default() -> Self {
        Self {
            policy: test_policy(),
            crypto: None,
            outbox: None,
            transport: None,
            notifier: None,
        }
    }
}

/// The default test policy (`SyncPolicy(post_interval_seconds=0)`). The test clock runs before the first release with
/// shared spaces.
pub fn test_policy() -> SyncPolicy {
    SyncPolicy {
        post_interval_seconds: 0.0,
        secret_entities_since: DateTime::UNIX_EPOCH,
        ..SyncPolicy::default()
    }
}

pub fn make_cloud_device(root: &Path, cloud_dir: &Path, name: &str, clock: &Arc<SyncClock>) -> SyncDevice {
    make_cloud_device_with(root, cloud_dir, name, clock, EngineSetup::default())
}

fn build_engine(
    db: &Database,
    adapters: &SQLiteSyncAdapters,
    vault: &Arc<FakeVaultSession>,
    runtime: &TelegramRuntime,
    clock: &Arc<SyncClock>,
    setup: EngineSetup,
) -> Arc<SyncEngine> {
    Arc::new(SyncEngine::new(
        SyncEngineDeps {
            vault: vault.clone(),
            transport: setup.transport.unwrap_or_else(|| runtime.transport.clone()),
            crypto: setup.crypto.unwrap_or_else(crypto),
            outbox: setup.outbox.unwrap_or_else(|| adapters.outbox.clone()),
            state: adapters.state.clone(),
            applier: adapters.applier.clone(),
            snapshots: adapters.snapshots.clone(),
            hlc: adapters.hlc.clone(),
            holds: adapters.holds.clone(),
            publisher: adapters.publisher.clone(),
            devices: Arc::new(SQLiteDeviceRepository::new(db.clone())),
            clock: clock.clone(),
        },
        SyncEngineOptions {
            policy: setup.policy,
            notifier: setup.notifier,
            device_removal: Some(vault.clone()),
            ..SyncEngineOptions::default()
        },
    ))
}

pub fn make_cloud_device_with(
    root: &Path,
    cloud_dir: &Path,
    name: &str,
    clock: &Arc<SyncClock>,
    setup: EngineSetup,
) -> SyncDevice {
    let directory = root.join(name);
    std::fs::create_dir_all(&directory).unwrap();
    let db = Database::open(directory.join("bento.sqlite3")).unwrap();
    let now_ms = {
        let clock = clock.clone();
        Arc::new(move || clock.now_ms()) as Arc<dyn Fn() -> i64 + Send + Sync>
    };
    let now = {
        let clock = clock.clone();
        Arc::new(move || clock.now()) as Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>
    };
    // Captured clocks must follow the shared test clock.
    install_change_capture_with(&db, now_ms.clone(), now.clone());
    let adapters = SQLiteSyncAdapters::create(
        db.clone(),
        clock.clone(),
        SQLiteSyncAdaptersOptions {
            vector_dimensions: Some(8),
            now_ms,
            now,
            ..Default::default()
        },
    );
    let runtime = create_fake_telegram_runtime(
        cloud_dir,
        Arc::new(InMemoryKeyStore::default()),
        FakeTelegramRuntimeOptions {
            options: Some(FakeTelegramOptions {
                device_model: name.to_string(),
                poll_interval_seconds: 0.01,
                ..FakeTelegramOptions::default()
            }),
            ..Default::default()
        },
    );
    let identity = crypto().generate_device_identity();
    let vault = Arc::new(FakeVaultSession::new(runtime.clone(), identity));
    let engine = build_engine(&db, &adapters, &vault, &runtime, clock, setup);
    SyncDevice {
        name: name.to_string(),
        dir: directory,
        db,
        adapters,
        vault,
        runtime,
        engine,
        clock: clock.clone(),
    }
}

impl SyncDevice {
    /// A new engine over the same catalog, vault and transport. The
    /// engine's in-memory flush bookkeeping starts over.
    pub fn rebuild_engine(&mut self, setup: EngineSetup) {
        self.engine = build_engine(&self.db, &self.adapters, &self.vault, &self.runtime, &self.clock, setup);
    }
}

/// Phone login with code `12345` (Ana's number).
pub async fn sign_in(device: &SyncDevice) {
    device
        .runtime
        .account
        .start_phone_login("+57 300 000 0001")
        .await
        .unwrap();
    let status = device.runtime.account.submit_code(FAKE_LOGIN_CODE).await.unwrap();
    assert!(status.authorized());
}

pub async fn create_vault(device: &SyncDevice) -> VaultKeyring {
    sign_in(device).await;
    let layout = device.runtime.transport.create_vault(VAULT_ID, None).await.unwrap();
    let crypto = crypto();
    let keyring = crypto.generate_keyring(VAULT_ID).unwrap();
    let recovery = crypto
        .wrap_for_recovery(&keyring, &crypto.generate_recovery_code())
        .unwrap();
    let header = VaultHeader {
        vault_id: VAULT_ID.into(),
        created_at: device.clock.now(),
        layout: layout.clone(),
        current_epoch: keyring.current_epoch,
        recovery,
        snapshot: None,
        mac: None,
    };
    let signed = sign_header(header, &keyring);
    device
        .runtime
        .transport
        .publish_header_text(&layout, &signed.to_json())
        .await
        .unwrap();
    device.vault.install(&layout, &keyring).await.unwrap();
    keyring
}

/// What a pairing grant does: same layout and keyring on another signed-in device.
pub async fn join_vault(device: &SyncDevice, host: &SyncDevice) {
    sign_in(device).await;
    let layout = host.vault.layout().unwrap();
    let keyring = host.vault.keyring().unwrap();
    device.vault.install(&layout, &keyring).await.unwrap();
}

/// Two devices: `laptop` creates the vault, `desktop` joins; each syncs once.
pub async fn make_pair(root: &Path, clock: &Arc<SyncClock>) -> (SyncDevice, SyncDevice) {
    let cloud = root.join("cloud");
    let first = make_cloud_device(root, &cloud, "laptop", clock);
    let second = make_cloud_device(root, &cloud, "desktop", clock);
    create_vault(&first).await;
    join_vault(&second, &first).await;
    first.sync().await;
    second.sync().await;
    (first, second)
}

/// Laptop (vault creator), desktop, and phone, all registered and synced twice.
pub async fn make_trio(root: &Path, clock: &Arc<SyncClock>) -> (SyncDevice, SyncDevice, SyncDevice) {
    make_trio_with(root, clock, test_policy()).await
}

pub async fn make_trio_with(
    root: &Path,
    clock: &Arc<SyncClock>,
    policy: SyncPolicy,
) -> (SyncDevice, SyncDevice, SyncDevice) {
    let cloud = root.join("cloud");
    let setup = |policy: &SyncPolicy| EngineSetup {
        policy: policy.clone(),
        ..EngineSetup::default()
    };
    let laptop = make_cloud_device_with(root, &cloud, "laptop", clock, setup(&policy));
    let desktop = make_cloud_device_with(root, &cloud, "desktop", clock, setup(&policy));
    let phone = make_cloud_device_with(root, &cloud, "phone", clock, setup(&policy));
    create_vault(&laptop).await;
    laptop.register().await;
    for device in [&desktop, &phone] {
        join_vault(device, &laptop).await;
        device.register().await;
    }
    for _ in 0..2 {
        for device in [&laptop, &desktop, &phone] {
            device.sync().await;
        }
    }
    (laptop, desktop, phone)
}

/// Push everything pending on every device, then pull on every device.
pub async fn exchange(devices: &[&SyncDevice]) {
    for device in devices {
        device.push().await;
    }
    for device in devices {
        device.pull().await;
    }
}

// Raw ops and batches ------------------------------------------------------------------------------------------

pub fn raw_op(entity: SyncEntity, entity_id: &str, hlc: &str, fields: Value, device: &str) -> SyncOperation {
    SyncOperation {
        op_id: uuid::Uuid::new_v4().to_string(),
        hlc: hlc.to_string(),
        device_id: device.to_string(),
        entity,
        entity_id: entity_id.to_string(),
        kind: SyncOpKind::Upsert,
        fields: fields.as_object().cloned().unwrap_or_default(),
    }
}

pub fn sealed_batch(device_id: &str, keyring: &VaultKeyring, operations: Vec<SyncOperation>) -> Vec<u8> {
    let batch = SyncBatch {
        batch_id: uuid::Uuid::new_v4().to_string(),
        device_id: device_id.to_string(),
        ops: operations,
    };
    crypto()
        .seal_json(
            keyring,
            SealPurpose::Sync,
            &Value::Object(batch.to_dict()),
            keyring.vault_id.as_bytes(),
        )
        .unwrap()
}

/// Seal and post a batch as `poster` would, bypassing its outbox.
pub async fn post_batch(poster: &SyncDevice, keyring: &VaultKeyring, operations: Vec<SyncOperation>) -> i64 {
    let layout = poster.vault.layout().expect("a vault layout");
    let envelope = sealed_batch(&poster.device_id(), keyring, operations);
    poster
        .runtime
        .transport
        .post_sync_document(&layout, SyncMessageKind::Batch, &envelope)
        .await
        .unwrap()
        .message_id
}

pub async fn state_value(device: &SyncDevice, key: &str) -> Option<String> {
    device.adapters.state.get_value(key).await.unwrap()
}

pub async fn state_json(device: &SyncDevice, key: &str) -> Value {
    match state_value(device, key).await {
        Some(raw) => serde_json::from_str(&raw).unwrap(),
        None => Value::Null,
    }
}

pub async fn state_int(device: &SyncDevice, key: &str) -> i64 {
    state_value(device, key)
        .await
        .filter(|value| !value.is_empty())
        .map(|value| value.parse().unwrap())
        .unwrap_or(0)
}

pub async fn list_sync(device: &SyncDevice) -> Vec<SyncMessageRef> {
    let layout = device.vault.layout().unwrap();
    device
        .runtime
        .transport
        .list_sync_messages(&layout, 0, 1000)
        .await
        .unwrap()
}

pub async fn sync_message_ids(device: &SyncDevice, kind: SyncMessageKind) -> Vec<i64> {
    list_sync(device)
        .await
        .into_iter()
        .filter(|message| message.kind == kind)
        .map(|message| message.message_id)
        .collect()
}

/// `VaultCrypto` that records every envelope it is asked to open; delegates everything else.
pub struct CountingCrypto {
    pub opened: Mutex<Vec<Vec<u8>>>,
}

impl CountingCrypto {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            opened: Mutex::new(Vec::new()),
        })
    }

    pub fn opened(&self) -> Vec<Vec<u8>> {
        self.opened.lock().clone()
    }
}

impl VaultCryptoPort for CountingCrypto {
    fn generate_keyring(&self, vault_id: &str) -> Result<VaultKeyring, DomainError> {
        crypto().generate_keyring(vault_id)
    }

    fn rotate_keyring(&self, keyring: &VaultKeyring) -> Result<VaultKeyring, DomainError> {
        crypto().rotate_keyring(keyring)
    }

    fn keyring_to_bytes(&self, keyring: &VaultKeyring) -> Result<Vec<u8>, DomainError> {
        crypto().keyring_to_bytes(keyring)
    }

    fn keyring_from_bytes(&self, payload: &[u8]) -> Result<VaultKeyring, DomainError> {
        crypto().keyring_from_bytes(payload)
    }

    fn seal(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        plaintext: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        crypto().seal(keyring, purpose, plaintext, aad)
    }

    fn open(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        envelope: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        crypto().open(keyring, purpose, envelope, aad)
    }

    fn seal_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        payload: &Value,
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        crypto().seal_json(keyring, purpose, payload, aad)
    }

    fn open_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        envelope: &[u8],
        aad: &[u8],
        max_json_bytes: Option<i64>,
    ) -> Result<Value, DomainError> {
        self.opened.lock().push(envelope.to_vec());
        crypto().open_json(keyring, purpose, envelope, aad, max_json_bytes)
    }

    fn header_mac(&self, keyring: &VaultKeyring, canonical_unsigned: &[u8]) -> Result<String, DomainError> {
        crypto().header_mac(keyring, canonical_unsigned)
    }

    fn verify_header_mac(&self, keyring: &VaultKeyring, canonical_unsigned: &[u8], mac: Option<&str>) -> bool {
        crypto().verify_header_mac(keyring, canonical_unsigned, mac)
    }

    fn generate_recovery_code(&self) -> String {
        crypto().generate_recovery_code()
    }

    fn normalize_recovery_code(&self, code: &str) -> Result<String, DomainError> {
        crypto().normalize_recovery_code(code)
    }

    fn wrap_for_recovery(
        &self,
        keyring: &VaultKeyring,
        recovery_code: &str,
    ) -> Result<bento_domain::security::RecoveryWrap, DomainError> {
        crypto().wrap_for_recovery(keyring, recovery_code)
    }

    fn unwrap_with_recovery(
        &self,
        wrap: &bento_domain::security::RecoveryWrap,
        recovery_code: &str,
        vault_id: &str,
    ) -> Result<VaultKeyring, DomainError> {
        crypto().unwrap_with_recovery(wrap, recovery_code, vault_id)
    }

    fn generate_device_identity(&self) -> DeviceIdentity {
        crypto().generate_device_identity()
    }

    fn device_identity_to_bytes(&self, identity: &DeviceIdentity) -> Result<Vec<u8>, DomainError> {
        crypto().device_identity_to_bytes(identity)
    }

    fn device_identity_from_bytes(&self, payload: &[u8]) -> Result<DeviceIdentity, DomainError> {
        crypto().device_identity_from_bytes(payload)
    }

    fn seal_for_device(
        &self,
        recipient_public_key: &[u8],
        plaintext: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        crypto().seal_for_device(recipient_public_key, plaintext, aad)
    }

    fn open_sealed(&self, identity: &DeviceIdentity, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, DomainError> {
        crypto().open_sealed(identity, sealed, aad)
    }

    fn grant_auth(
        &self,
        identity: &DeviceIdentity,
        recipient_public_key: &[u8],
        payload: &[u8],
    ) -> Result<String, DomainError> {
        crypto().grant_auth(identity, recipient_public_key, payload)
    }

    fn verify_grant_auth(
        &self,
        identity: &DeviceIdentity,
        sender_public_key: &[u8],
        payload: &[u8],
        tag: &str,
    ) -> bool {
        crypto().verify_grant_auth(identity, sender_public_key, payload, tag)
    }
}

// Convergence state --------------------------------------------------------------------------------------------

/// Synced columns of every tracked table (device-local columns excluded) for convergence checks. Each row is the
/// tuple of its column values as JSON, in column order; datetimes are ISO strings with an explicit UTC offset.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncedState {
    pub folders: BTreeMap<String, Vec<Value>>,
    pub assets: BTreeMap<String, Vec<Value>>,
    pub albums: BTreeMap<String, Vec<Value>>,
    pub album_items: Vec<(String, String)>,
    pub blobs: BTreeMap<String, Vec<Value>>,
    pub thumbnails: BTreeMap<String, Vec<Value>>,
    pub devices: BTreeMap<String, Vec<Value>>,
}

/// Asset tuple indexes.
pub mod asset_col {
    pub const KIND: usize = 0;
    pub const MODE: usize = 1;
    pub const FOLDER_ID: usize = 2;
    pub const FILENAME: usize = 3;
    pub const ORIGINAL_FILENAME: usize = 4;
    pub const MIME_TYPE: usize = 5;
    pub const SIZE_BYTES: usize = 6;
    pub const SHA256: usize = 7;
    pub const TAKEN_AT: usize = 8;
    pub const EXIF: usize = 9;
    pub const FAVORITE: usize = 10;
    pub const CREATED_AT: usize = 11;
    pub const DELETED_AT: usize = 12;
}

pub fn synced_state(db: &Database) -> SyncedState {
    let keyed = |sql: &str, datetimes: &[usize], bools: &[usize]| -> BTreeMap<String, Vec<Value>> {
        query_rows(db, sql)
            .into_iter()
            .map(|mut row| {
                let id = row.remove(0).as_str().unwrap().to_string();
                for index in datetimes {
                    row[*index] = iso_value(&row[*index]);
                }
                for index in bools {
                    row[*index] = match &row[*index] {
                        Value::Number(number) => Value::Bool(number.as_i64() != Some(0)),
                        other => other.clone(),
                    };
                }
                (id, row)
            })
            .collect()
    };
    let folders = keyed(
        "SELECT id, name, parent_id, created_at, deleted_at FROM folders",
        &[2, 3],
        &[],
    );
    let assets = keyed(
        "SELECT id, kind, mode, folder_id, filename, original_filename, mime_type, size_bytes, sha256, taken_at, \
         exif, favorite, created_at, deleted_at FROM assets",
        &[8, 11, 12],
        &[10],
    );
    let albums = keyed("SELECT id, title, created_at, deleted_at FROM albums", &[1, 2], &[]);
    let mut album_items: Vec<(String, String)> = query_rows(db, "SELECT album_id, asset_id FROM album_assets")
        .into_iter()
        .map(|row| {
            (
                row[0].as_str().unwrap().to_string(),
                row[1].as_str().unwrap().to_string(),
            )
        })
        .collect();
    album_items.sort();
    let mut blobs = keyed(
        "SELECT id, asset_id, kind, size_bytes, sha256, encryption_mode, key_epoch, format_version FROM blob_refs \
         WHERE backend = 'telegram'",
        &[],
        &[],
    );
    for (blob_id, row) in blobs.iter_mut() {
        let parts = query_rows(
            db,
            &format!(
                "SELECT part_index, channel_id, message_id, size_bytes FROM blob_parts WHERE blob_ref_id = '{}' \
                 ORDER BY part_index",
                blob_id.replace('\'', "''")
            ),
        );
        row.push(Value::Array(parts.into_iter().map(Value::Array).collect()));
    }
    let thumbnails = keyed(
        "SELECT id, asset_id, blob_ref_id, width, height FROM thumbnails",
        &[],
        &[],
    );
    let devices = keyed(
        "SELECT id, name, platform, public_key, telegram_auth_hash, added_at, removed_at FROM devices",
        &[4, 5],
        &[],
    );
    SyncedState {
        folders,
        assets,
        albums,
        album_items,
        blobs,
        thumbnails,
        devices,
    }
}

pub fn folder_names(device: &SyncDevice) -> BTreeMap<String, String> {
    synced_state(&device.db)
        .folders
        .into_iter()
        .map(|(id, row)| (id, row[0].as_str().unwrap().to_string()))
        .collect()
}

/// Every row of `sql` as JSON values: integers, reals, text (NULL -> null; blobs -> hex text).
pub fn query_rows(db: &Database, sql: &str) -> Vec<Vec<Value>> {
    db.with_conn(|conn| {
        let mut statement = conn.prepare(sql)?;
        let columns = statement.column_count();
        let rows = statement.query_map([], |row| {
            (0..columns)
                .map(|index| {
                    Ok(match row.get_ref(index)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(value) => json!(value),
                        ValueRef::Real(value) => json!(value),
                        ValueRef::Text(text) => Value::String(String::from_utf8_lossy(text).into_owned()),
                        ValueRef::Blob(bytes) => Value::String(hex::encode(bytes)),
                    })
                })
                .collect::<Result<Vec<_>, rusqlite::Error>>()
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
    })
    .unwrap()
}

/// A stored datetime as an ISO string with an explicit UTC offset.
pub fn iso_value(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(iso(text)),
        other => other.clone(),
    }
}

pub fn iso(text: &str) -> String {
    if let Ok(parsed) = DateTime::parse_from_rfc3339(text) {
        return parsed
            .with_timezone(&Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Micros, false);
    }
    for format in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f"] {
        if let Ok(parsed) = NaiveDateTime::parse_from_str(text, format) {
            return parsed.and_utc().to_rfc3339_opts(chrono::SecondsFormat::Micros, false);
        }
    }
    text.to_string()
}
