//! Devices of one fake Telegram account, each with its own
//! SQLite catalog, in-memory key store, real `VaultCrypto` and a real `VaultService` over the fake cloud.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, TimeZone, Utc};
use futures::future::BoxFuture;
use parking_lot::Mutex;

use bento_adapters::db::Database;
use bento_adapters::fake_telegram::{FAKE_LOGIN_CODE, FakeTelegramCloud, FakeTelegramOptions};
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_adapters::security::{InMemoryKeyStore, VaultCrypto};
use bento_adapters::settings::sqlite_settings::SQLiteSettingsRepository;
use bento_adapters::sync::store::SQLiteSyncStateStore;
use bento_adapters::telegram_mtproto::vault_state::{SQLiteStorageBackendPreference, SQLiteVaultUsage};
use bento_application::inbox::IngestionPort;
use bento_application::ingestion::UploadedAssetFile;
use bento_application::ingestion::assets::AssetIngestionService;
use bento_application::upload::UploadAssetResult;
use bento_application::vault::{
    DeviceDescription, StorageBackendPreferencePort, SyncSignalPort, SyncSignalResolver, TelegramPorts,
    TelegramResolver, VaultService, VaultServiceOptions, VaultStatePort, VaultUsagePort,
};
use bento_domain::devices::DevicePlatform;
use bento_domain::errors::DomainError;
use bento_domain::sync::{SyncMessageKind, SyncMessageRef};
use bento_domain::telegram::InboxItem;
use bento_domain::vault::{VaultLayout, VaultUsage};
use bento_infrastructure::runtime::{
    FakeTelegramRuntimeOptions, TelegramRuntime, bento_device_model, create_fake_telegram_runtime,
};
use bento_infrastructure::settings::Settings;
use bento_infrastructure::storage_pipeline::{BuildStoragePipelineOptions, build_storage_pipeline};
use bento_ports::key_store::KeyStorePort;
use bento_ports::repositories::ClockPort;
use bento_ports::settings::SettingsRepositoryPort;
use bento_ports::telegram::{OnChannel, VaultTransportPort};

pub fn start() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 1, 9, 0, 0).unwrap()
}

pub fn last_group(code: &str) -> String {
    code.rsplit('-').next().unwrap().to_string()
}

pub fn is_recovery_code(code: &str) -> bool {
    let groups: Vec<&str> = code.split('-').collect();
    groups.len() == 9
        && groups
            .iter()
            .all(|group| group.len() == 4 && group.bytes().all(|b| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&b)))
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

    pub fn now(&self) -> DateTime<Utc> {
        *self.current.lock()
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

/// `VaultStatePort` over the personal space's sync state.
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

struct Usage(SQLiteVaultUsage);

#[async_trait]
impl VaultUsagePort for Usage {
    async fn usage(&self) -> Result<VaultUsage, DomainError> {
        self.0.usage().await
    }
}

struct BackendPreference(SQLiteStorageBackendPreference);

#[async_trait]
impl StorageBackendPreferencePort for BackendPreference {
    async fn prefer_telegram(&self) -> Result<(), DomainError> {
        self.0.prefer_telegram().await
    }
}

pub type CreateVaultHook = Arc<
    dyn Fn(
            Arc<dyn VaultTransportPort>,
            String,
            Option<OnChannel>,
        ) -> BoxFuture<'static, Result<VaultLayout, DomainError>>
        + Send
        + Sync,
>;

/// Overrides tests apply to the transport.
#[derive(Default)]
pub struct Hooks {
    /// `find_vaults` answers nothing (a device that did not see the account's other vault).
    pub hide_vaults: bool,
    pub fail_delete_sync: bool,
    pub header_offline: bool,
    /// Every other reaction is refused with `validation_failed`.
    pub allowed_reaction: Option<String>,
    pub create_vault: Option<CreateVaultHook>,
}

/// The fake cloud transport with test hooks.
pub struct HookedTransport {
    pub inner: Arc<dyn VaultTransportPort>,
    pub hooks: Mutex<Hooks>,
}

fn telegram_down() -> DomainError {
    DomainError::storage_unavailable("telegram")
}

#[async_trait]
impl VaultTransportPort for HookedTransport {
    async fn find_vaults(&self) -> Result<Vec<VaultLayout>, DomainError> {
        if self.hooks.lock().hide_vaults {
            return Ok(Vec::new());
        }
        self.inner.find_vaults().await
    }

    async fn create_vault(&self, vault_id: &str, on_channel: Option<OnChannel>) -> Result<VaultLayout, DomainError> {
        let hook = self.hooks.lock().create_vault.clone();
        match hook {
            Some(hook) => hook(self.inner.clone(), vault_id.to_string(), on_channel).await,
            None => self.inner.create_vault(vault_id, on_channel).await,
        }
    }

    async fn read_header_text(&self, layout: &VaultLayout) -> Result<Option<String>, DomainError> {
        if self.hooks.lock().header_offline {
            return Err(telegram_down());
        }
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
        self.inner.download_sync_document(layout, message_id, max_bytes).await
    }

    async fn delete_sync_messages(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
        if self.hooks.lock().fail_delete_sync {
            return Err(telegram_down());
        }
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
        let allowed = self.hooks.lock().allowed_reaction.clone();
        if let Some(allowed) = allowed
            && allowed != emoji
        {
            return Err(DomainError::validation_failed("reaction not allowed", None));
        }
        self.inner.react_inbox_item(layout, message_id, emoji).await
    }

    async fn delete_inbox_items(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
        self.inner.delete_inbox_items(layout, message_ids).await
    }
}

pub type SyncSlot = Arc<Mutex<Option<Arc<dyn SyncSignalPort>>>>;

pub struct VaultDevice {
    pub data_dir: PathBuf,
    pub cloud_dir: PathBuf,
    pub key_store: Arc<InMemoryKeyStore>,
    pub runtime: TelegramRuntime,
    pub transport: Arc<HookedTransport>,
    pub db: Database,
    pub vault: Arc<VaultService>,
    pub state: Arc<StateStore>,
    pub devices: Arc<SQLiteDeviceRepository>,
    pub clock: Arc<TickingClock>,
    pub crypto: Arc<VaultCrypto>,
    /// What the vault session's sync signal resolver answers (none by default).
    pub sync: SyncSlot,
}

impl VaultDevice {
    pub fn cloud(&self) -> FakeTelegramCloud {
        FakeTelegramCloud::new(&self.cloud_dir)
    }

    pub async fn sign_in(&self) {
        self.runtime
            .account
            .start_phone_login("+57 300 000 0001")
            .await
            .unwrap();
        let status = self.runtime.account.submit_code(FAKE_LOGIN_CODE).await.unwrap();
        assert!(status.authorized());
    }

    pub fn hooks(&self) -> parking_lot::MutexGuard<'_, Hooks> {
        self.transport.hooks.lock()
    }
}

pub fn make_vault_device(root: &Path, cloud_dir: &Path, name: &str) -> VaultDevice {
    make_vault_device_with(root, cloud_dir, name, true)
}

pub fn make_vault_device_with(root: &Path, cloud_dir: &Path, name: &str, telegram: bool) -> VaultDevice {
    let data_dir = root.join(name);
    std::fs::create_dir_all(data_dir.join("db")).unwrap();
    let db = Database::open(data_dir.join("db").join("bento.sqlite3")).unwrap();
    let key_store = Arc::new(InMemoryKeyStore::default());
    let key_store_port: Arc<dyn KeyStorePort> = key_store.clone();
    let options = FakeTelegramOptions {
        platform: "linux".to_string(),
        app_name: "Bento test".to_string(),
        poll_interval_seconds: 0.05,
        ..FakeTelegramOptions::default()
    };
    let runtime = create_fake_telegram_runtime(
        cloud_dir,
        key_store_port.clone(),
        FakeTelegramRuntimeOptions {
            options: Some(options),
            device_model: Some(bento_device_model(key_store_port.clone())),
            ..Default::default()
        },
    );
    let transport = Arc::new(HookedTransport {
        inner: runtime.transport.clone(),
        hooks: Mutex::new(Hooks::default()),
    });
    let clock = Arc::new(TickingClock::new());
    let crypto = Arc::new(VaultCrypto::default());
    let state = Arc::new(StateStore(SQLiteSyncStateStore::new(db.clone())));
    let devices = Arc::new(SQLiteDeviceRepository::new(db.clone()));
    let ports = TelegramPorts {
        account: runtime.account.clone(),
        transport: transport.clone(),
    };
    let resolver: TelegramResolver = if telegram {
        Arc::new(move || Ok(Some(ports.clone())))
    } else {
        Arc::new(|| Ok(None))
    };
    let sync: SyncSlot = Arc::new(Mutex::new(None));
    let sync_slot = sync.clone();
    let sync_resolver: SyncSignalResolver = Arc::new(move || Ok(sync_slot.lock().clone()));
    let settings: Arc<dyn SettingsRepositoryPort> =
        Arc::new(SQLiteSettingsRepository::new(db.clone(), clock.clone(), None));
    let vault = Arc::new(VaultService::new(
        resolver,
        crypto.clone(),
        key_store_port,
        state.clone(),
        devices.clone(),
        Arc::new(Usage(SQLiteVaultUsage::new(db.clone()))),
        DeviceDescription {
            name: format!("{name} · Linux"),
            platform: DevicePlatform::Linux,
        },
        clock.clone(),
        VaultServiceOptions {
            backend_preference: Some(Arc::new(BackendPreference(SQLiteStorageBackendPreference::new(
                settings,
            )))),
            sync: Some(sync_resolver),
            ..VaultServiceOptions::default()
        },
    ));
    VaultDevice {
        data_dir,
        cloud_dir: cloud_dir.to_path_buf(),
        key_store,
        runtime,
        transport,
        db,
        vault,
        state,
        devices,
        clock,
        crypto,
        sync,
    }
}

/// `AssetIngestionService` as the Inbox/import `IngestionPort`.
pub struct Ingestion(pub Arc<AssetIngestionService>);

#[async_trait]
impl IngestionPort for Ingestion {
    async fn upload_file(&self, file: UploadedAssetFile) -> Result<UploadAssetResult, DomainError> {
        self.0.upload_file(file).await
    }
}

/// The upload ingestion over this device's database and a local blob store (no remote uploads).
pub fn local_ingestion(device: &VaultDevice) -> Arc<Ingestion> {
    let settings = Settings {
        data_dir: device.data_dir.display().to_string(),
        storage_backend: "local".to_string(),
        ..Settings::default()
    };
    let components = build_storage_pipeline(
        &settings,
        BuildStoragePipelineOptions {
            remote: Some(Arc::new(|| None)),
            session_factory: Some(device.db.clone()),
            ..BuildStoragePipelineOptions::default()
        },
    )
    .unwrap();
    Arc::new(Ingestion(components.ingestion.clone()))
}
