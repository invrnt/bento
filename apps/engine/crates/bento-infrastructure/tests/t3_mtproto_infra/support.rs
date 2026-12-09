//! Copy of `t3_telegram_vault_a/support.rs` (kept private to this binary): one fake Telegram account with a
//! signed-in device, its SQLite catalog, key store and real `VaultService`.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, TimeZone, Utc};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

use bento_adapters::db::engine::Database;
use bento_adapters::fake_telegram::cloud::FakeTelegramCloud;
use bento_adapters::fake_telegram::options::{FAKE_LOGIN_CODE, FakeTelegramOptions};
use bento_adapters::media::catalog::SQLiteBlobRefCatalog;
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_adapters::security::{InMemoryKeyStore, StreamingBlobCipher, VaultCrypto};
use bento_adapters::settings::sqlite_settings::SQLiteSettingsRepository;
use bento_adapters::storage::telegram_vault_blob_store::{
    PartStoreCapabilities, SQLiteUploadSessionStore, TelegramVaultBlobStore, TelegramVaultBlobStoreDeps,
};
use bento_adapters::sync::store::SQLiteSyncStateStore;
use bento_adapters::telegram_mtproto::vault_state::{SQLiteStorageBackendPreference, SQLiteVaultUsage};
use bento_application::spaces::SpaceSessions;
use bento_application::vault::{
    DeviceDescription, StorageBackendPreferencePort, SyncSignalResolver, TelegramPorts, TelegramResolver, VaultService,
    VaultServiceOptions, VaultStatePort, VaultUsagePort,
};
use bento_domain::assets::AssetMetadata;
use bento_domain::devices::DevicePlatform;
use bento_domain::errors::DomainError;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::vault::VaultUsage;
use bento_infrastructure::mtproto::wiring::WiredBlobRefLookup;
use bento_infrastructure::runtime::{
    FakeTelegramRuntimeOptions, TelegramRuntime, bento_device_model, create_fake_telegram_runtime,
};
use bento_ports::key_store::KeyStorePort;
use bento_ports::repositories::ClockPort;
use bento_ports::settings::SettingsRepositoryPort;
use bento_ports::spaces::SpaceSessionPort;
use bento_ports::telegram::RemotePartStorePort;

pub const PHONE: &str = "+57 300 000 0001";
pub const KIB: i64 = 1024;
pub const MIB: i64 = 1024 * 1024;

pub fn start() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 1, 9, 0, 0).unwrap()
}

pub struct TickingClock {
    current: Mutex<DateTime<Utc>>,
}

impl TickingClock {
    pub fn new() -> Self {
        Self {
            current: Mutex::new(start()),
        }
    }

    pub fn advance(&self, delta: Duration) {
        *self.current.lock() += delta;
    }
}

impl ClockPort for TickingClock {
    fn now(&self) -> DateTime<Utc> {
        *self.current.lock()
    }
}

pub struct StateStore(pub SQLiteSyncStateStore);

#[async_trait]
impl VaultStatePort for StateStore {
    async fn get_value(&self, key: &str) -> Result<Option<String>, DomainError> {
        self.0.get_value(key).await
    }

    async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError> {
        self.0.set_value(key, value).await
    }

    async fn delete_value(&self, key: &str) -> Result<(), DomainError> {
        self.0.delete_value(key).await
    }
}

pub struct Usage(pub SQLiteVaultUsage);

#[async_trait]
impl VaultUsagePort for Usage {
    async fn usage(&self) -> Result<VaultUsage, DomainError> {
        self.0.usage().await
    }
}

pub struct Preference(pub SQLiteStorageBackendPreference);

#[async_trait]
impl StorageBackendPreferencePort for Preference {
    async fn prefer_telegram(&self) -> Result<(), DomainError> {
        self.0.prefer_telegram().await
    }
}

pub struct VaultDevice {
    pub data_dir: PathBuf,
    pub cloud_dir: PathBuf,
    pub runtime: TelegramRuntime,
    pub db: Database,
    pub vault: Arc<VaultService>,
    pub devices: Arc<SQLiteDeviceRepository>,
    pub clock: Arc<TickingClock>,
    pub crypto: Arc<VaultCrypto>,
}

/// `make_vault_device` options (`FakeTelegramOptions` plus the vault's sync signal).
#[derive(Default)]
pub struct DeviceOptions {
    pub manual_login: bool,
    pub two_factor: bool,
    pub qr_ttl_seconds: Option<f64>,
    pub sync: Option<SyncSignalResolver>,
}

pub fn make_vault_device(root: &Path, cloud_dir: &Path, name: &str) -> VaultDevice {
    make_vault_device_with(root, cloud_dir, name, DeviceOptions::default())
}

pub fn make_vault_device_with(root: &Path, cloud_dir: &Path, name: &str, options: DeviceOptions) -> VaultDevice {
    let data_dir = root.join(name);
    std::fs::create_dir_all(data_dir.join("db")).unwrap();
    let db = Database::open(data_dir.join("db").join("bento.sqlite3")).unwrap();
    let key_store: Arc<dyn KeyStorePort> = Arc::new(InMemoryKeyStore::new(Vec::<(String, Vec<u8>)>::new()).unwrap());
    let mut fake = FakeTelegramOptions {
        platform: "linux".to_string(),
        app_name: "Bento test".to_string(),
        poll_interval_seconds: 0.05,
        manual_login: options.manual_login,
        two_factor: options.two_factor,
        ..FakeTelegramOptions::default()
    };
    if let Some(ttl) = options.qr_ttl_seconds {
        fake.qr_ttl_seconds = ttl;
    }
    let runtime = create_fake_telegram_runtime(
        cloud_dir,
        key_store.clone(),
        FakeTelegramRuntimeOptions {
            options: Some(fake),
            device_model: Some(bento_device_model(key_store.clone())),
            ..Default::default()
        },
    );
    let clock = Arc::new(TickingClock::new());
    let crypto = Arc::new(VaultCrypto::default());
    let now_clock = clock.clone();
    let state = SQLiteSyncStateStore::with_clock(db.clone(), PERSONAL_SPACE_ID, Arc::new(move || now_clock.now()));
    let devices = Arc::new(SQLiteDeviceRepository::new(db.clone()));
    let settings: Arc<dyn SettingsRepositoryPort> =
        Arc::new(SQLiteSettingsRepository::new(db.clone(), clock.clone(), None));
    let ports = TelegramPorts {
        account: runtime.account.clone(),
        transport: runtime.transport.clone(),
    };
    let telegram: TelegramResolver = Arc::new(move || Ok(Some(ports.clone())));
    let vault = Arc::new(VaultService::new(
        telegram,
        crypto.clone(),
        key_store,
        Arc::new(StateStore(state)),
        devices.clone(),
        Arc::new(Usage(SQLiteVaultUsage::new(db.clone()))),
        DeviceDescription {
            name: format!("{name} · Linux"),
            platform: DevicePlatform::Linux,
        },
        clock.clone(),
        VaultServiceOptions {
            backend_preference: Some(Arc::new(Preference(SQLiteStorageBackendPreference::new(settings)))),
            sync: options.sync,
            ..VaultServiceOptions::default()
        },
    ));
    VaultDevice {
        data_dir,
        cloud_dir: cloud_dir.to_path_buf(),
        runtime,
        db,
        vault,
        devices,
        clock,
        crypto,
    }
}

/// Collaborators a test may replace in `VaultDevice::blob_store`.
pub struct StoreOptions {
    pub parts: Option<Arc<dyn RemotePartStorePort>>,
    pub capabilities: PartStoreCapabilities,
    pub part_size_bytes: i64,
    pub spaces: Option<Arc<dyn SpaceSessionPort>>,
}

impl Default for StoreOptions {
    fn default() -> Self {
        Self {
            parts: None,
            capabilities: PartStoreCapabilities::default(),
            part_size_bytes: 64 * KIB,
            spaces: None,
        }
    }
}

impl VaultDevice {
    pub fn cloud(&self) -> FakeTelegramCloud {
        FakeTelegramCloud::new(&self.cloud_dir)
    }

    pub async fn sign_in(&self) {
        self.runtime.account.start_phone_login(PHONE).await.unwrap();
        let status = self.runtime.account.submit_code(FAKE_LOGIN_CODE).await.unwrap();
        assert!(status.authorized());
    }

    pub fn blob_store(&self) -> TelegramVaultBlobStore {
        self.blob_store_with(StoreOptions::default())
    }

    pub fn blob_store_sized(&self, part_size_bytes: i64) -> TelegramVaultBlobStore {
        self.blob_store_with(StoreOptions {
            part_size_bytes,
            ..StoreOptions::default()
        })
    }

    pub fn blob_store_with(&self, options: StoreOptions) -> TelegramVaultBlobStore {
        let clock: Arc<dyn ClockPort> = self.clock.clone();
        let deps = TelegramVaultBlobStoreDeps {
            spaces: options
                .spaces
                .unwrap_or_else(|| Arc::new(SpaceSessions::new(self.vault.clone()))),
            parts: options.parts.unwrap_or_else(|| self.runtime.parts.clone()),
            capabilities: options.capabilities,
            cipher: Arc::new(StreamingBlobCipher::default()),
            sessions: Arc::new(SQLiteUploadSessionStore::new(self.db.clone())),
            catalog: Arc::new(WiredBlobRefLookup(SQLiteBlobRefCatalog::new(
                self.db.clone(),
                clock.clone(),
            ))),
            clock,
            temp_dir: self.data_dir.join("cache").join("remote-blobs"),
        };
        TelegramVaultBlobStore::new(deps, Some(options.part_size_bytes), None).unwrap()
    }

    pub fn catalog(&self) -> SQLiteBlobRefCatalog {
        SQLiteBlobRefCatalog::new(self.db.clone(), self.clock.clone())
    }

    pub fn upload_sessions(&self) -> SQLiteUploadSessionStore {
        SQLiteUploadSessionStore::new(self.db.clone())
    }

    /// `upload_sessions.id` of every row.
    pub fn session_rows(&self) -> Vec<String> {
        self.db
            .with_conn(|conn| {
                let mut statement = conn.prepare("SELECT id FROM upload_sessions ORDER BY id")?;
                let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })
            .unwrap()
    }

    /// `blob_ref_id -> space_id` of every upload session.
    pub fn session_spaces(&self) -> std::collections::BTreeMap<String, String> {
        self.db
            .with_conn(|conn| {
                let mut statement = conn.prepare("SELECT blob_ref_id, space_id FROM upload_sessions")?;
                let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
                Ok(rows.collect::<Result<std::collections::BTreeMap<_, _>, _>>()?)
            })
            .unwrap()
    }

    /// Ids of the document messages in the vault Files channel.
    pub async fn file_documents(&self) -> Vec<i64> {
        let layout = self.vault.require().await.unwrap().layout;
        let (_, messages) = self.cloud().read_chat(layout.files_channel_id, None).unwrap();
        messages
            .into_iter()
            .filter(|message| message.media.is_some())
            .map(|message| message.id)
            .collect()
    }
}

pub async fn ready_device(root: &Path) -> VaultDevice {
    let device = make_vault_device(root, &root.join("cloud"), "desk");
    device.sign_in().await;
    device.vault.create().await.unwrap();
    device
}

pub fn random_bytes(size: usize) -> Vec<u8> {
    let mut data = Vec::with_capacity(size + 32);
    while data.len() < size {
        data.extend_from_slice(&rand::random::<[u8; 32]>());
    }
    data.truncate(size);
    data
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// A random source file and its metadata.
pub fn source(root: &Path, size: usize, name: &str, mime_type: &str) -> (PathBuf, AssetMetadata) {
    let path = root.join(name);
    let data = random_bytes(size);
    std::fs::write(&path, &data).unwrap();
    let metadata = AssetMetadata::new(name, mime_type, size as i64, sha256_hex(&data)).unwrap();
    (path, metadata)
}

pub fn path_str(path: &Path) -> &str {
    path.to_str().unwrap()
}
