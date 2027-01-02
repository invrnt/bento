//! Process-wide composition of the Telegram vault services (the bodies behind `infrastructure/services.rs`).
//!
//! Works for both Telegram backends: MTProto and the fake cloud come from `get_telegram_runtime`.
//!
//! `bento-adapters` does not depend on `bento-application`, so the application ports implemented by adapters
//! (`VaultStatePort`, `VaultUsagePort`, `StorageBackendPreferencePort`, `InboxItemStorePort`, `SyncSignalPort`,
//! `BlobRefLookupPort`) are bridged here by small `Wired*` newtypes.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use tracing::warn;

use bento_adapters::db::clock::SystemClock;
use bento_adapters::db::engine::Database;
use bento_adapters::jobs::SQLiteJobQueue;
use bento_adapters::media::catalog::SQLiteBlobRefCatalog;
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_adapters::security::{
    PairingCryptoFactory, StreamingBlobCipher, VaultCrypto, WrappedFileKeyStore, load_wrapping_key,
};
use bento_adapters::settings::sqlite_settings::SQLiteSettingsRepository;
use bento_adapters::storage::telegram_vault_blob_store::{
    BlobRefLookupPort, MIB, SQLiteUploadSessionStore, TelegramVaultBlobStore, TelegramVaultBlobStoreDeps,
};
use bento_adapters::sync::store::SQLiteSyncStateStore;
use bento_adapters::telegram_mtproto::vault_state::{
    SQLiteInboxItems, SQLiteStorageBackendPreference, SQLiteVaultUsage,
};
use bento_application::account::{AccountResolver, AccountService};
use bento_application::inbox::InboxItemStorePort;
use bento_application::spaces::SpaceSessions;
use bento_application::spaces::access::SpaceAccess;
use bento_application::vault::{
    DeviceDescription, LAYOUT_KEY, StorageBackendPreferencePort, SyncSignalPort, SyncSignalResolver, TelegramPorts,
    TelegramResolver, VaultService, VaultServiceOptions, VaultStatePort, VaultUsagePort,
};
use bento_domain::devices::{Device, DevicePlatform};
use bento_domain::errors::{DomainError, TELEGRAM_NOT_AVAILABLE};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::storage::BlobRef;
use bento_domain::sync::SyncStatus;
use bento_domain::vault::VaultUsage;
use bento_ports::inbox::{InboxRecord, InboxState};
use bento_ports::jobs::JobQueuePort;
use bento_ports::key_store::{KeyStorePort, TELEGRAM_SESSION, VAULT_KEYRING};
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::security::{BlobCipherPort, PairingCryptoFactoryPort, VaultCryptoPort};
use bento_ports::settings::SettingsRepositoryPort;
use bento_ports::sync::SyncStatusProviderPort;

use super::runtime::part_store_capabilities;
use crate::runtime::{TelegramRuntime, get_telegram_runtime};
use crate::settings::{Settings, settings_database_path};

pub(crate) type CacheKey = (String, String, String);

static KEY_STORES: Lazy<Mutex<HashMap<String, Arc<WrappedFileKeyStore>>>> = Lazy::new(|| Mutex::new(HashMap::new()));
static SESSION_FACTORIES: Lazy<Mutex<HashMap<String, Database>>> = Lazy::new(|| Mutex::new(HashMap::new()));
static VAULT_SESSIONS: Lazy<Mutex<HashMap<CacheKey, Arc<VaultService>>>> = Lazy::new(|| Mutex::new(HashMap::new()));
static SPACE_SESSIONS: Lazy<Mutex<HashMap<CacheKey, Arc<SpaceSessions>>>> = Lazy::new(|| Mutex::new(HashMap::new()));
static ACCOUNT_SERVICES: Lazy<Mutex<HashMap<CacheKey, Arc<AccountService>>>> = Lazy::new(|| Mutex::new(HashMap::new()));
static VAULT_CRYPTO: Lazy<Mutex<Option<Arc<VaultCrypto>>>> = Lazy::new(|| Mutex::new(None));
static BLOB_CIPHER: Lazy<Mutex<Option<Arc<StreamingBlobCipher>>>> = Lazy::new(|| Mutex::new(None));
static PAIRING_CRYPTO: Lazy<Mutex<Option<Arc<PairingCryptoFactory>>>> = Lazy::new(|| Mutex::new(None));

fn resolved(path: &Path) -> String {
    path.canonicalize()
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn wrapped_key_store(settings: &Settings) -> Result<Arc<WrappedFileKeyStore>, DomainError> {
    let data_dir = PathBuf::from(resolved(Path::new(&settings.data_dir)));
    let key = data_dir.to_string_lossy().into_owned();
    if let Some(store) = KEY_STORES.lock().get(&key) {
        return Ok(Arc::clone(store));
    }
    let environment: HashMap<String, String> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let wrapping = load_wrapping_key(&environment, &data_dir)?;
    let store = Arc::new(WrappedFileKeyStore::new(data_dir.join("secure"), &wrapping.key)?);
    Ok(Arc::clone(KEY_STORES.lock().entry(key).or_insert(store)))
}

/// `WrappedFileKeyStore` in `<data_dir>/secure`, wrapped by `BENTO_DEVICE_WRAPPING_KEY` or a key file.
pub fn key_store(settings: &Settings) -> Result<Arc<dyn KeyStorePort>, DomainError> {
    Ok(wrapped_key_store(settings)?)
}

fn singleton<T>(slot: &Mutex<Option<Arc<T>>>, create: impl FnOnce() -> T) -> Arc<T> {
    Arc::clone(slot.lock().get_or_insert_with(|| Arc::new(create())))
}

pub fn vault_crypto() -> Arc<dyn VaultCryptoPort> {
    let crypto: Arc<VaultCrypto> = singleton(&*VAULT_CRYPTO, VaultCrypto::default);
    crypto
}

pub fn blob_cipher() -> Arc<dyn BlobCipherPort> {
    let cipher: Arc<StreamingBlobCipher> = singleton(&*BLOB_CIPHER, StreamingBlobCipher::default);
    cipher
}

pub fn pairing_crypto() -> Arc<dyn PairingCryptoFactoryPort> {
    let factory: Arc<PairingCryptoFactory> = singleton(&*PAIRING_CRYPTO, PairingCryptoFactory::default);
    factory
}

/// The app database with sync change capture (`create_app_session_factory`), one per path and backend.
pub fn try_session_factory(settings: &Settings) -> Result<Database, DomainError> {
    let key = format!(
        "{}:{}",
        settings.storage_backend,
        resolved(&settings_database_path(settings))
    );
    if let Some(database) = SESSION_FACTORIES.lock().get(&key) {
        return Ok(database.clone());
    }
    let database = crate::db::engine::create_app_session_factory(settings)?;
    Ok(SESSION_FACTORIES.lock().entry(key).or_insert(database).clone())
}

/// [`try_session_factory`] for callers that cannot report a failure; an app database that cannot be opened or
/// migrated is fatal for the process.
pub fn session_factory(settings: &Settings) -> Database {
    match try_session_factory(settings) {
        Ok(database) => database,
        Err(error) => panic!("The app database could not be opened: {}", error.code),
    }
}

/// `None` for local storage; `telegram_not_available` without build credentials.
pub fn telegram_runtime(settings: &Settings) -> Result<Option<Arc<TelegramRuntime>>, DomainError> {
    Ok(get_telegram_runtime(settings, key_store(settings)?)?.map(Arc::new))
}

pub fn vault_session(settings: &Settings) -> Arc<VaultService> {
    let cache_key = cache_key(settings);
    if let Some(service) = VAULT_SESSIONS.lock().get(&cache_key) {
        return Arc::clone(service);
    }
    let database = Arc::new(LazyDatabase::new(settings.clone()));
    let telegram_settings = settings.clone();
    let telegram: TelegramResolver = Arc::new(move || {
        Ok(telegram_runtime(&telegram_settings)?.map(|runtime| TelegramPorts {
            account: runtime.account.clone(),
            transport: runtime.transport.clone(),
        }))
    });
    let sync_settings = settings.clone();
    let sync: SyncSignalResolver = Arc::new(move || {
        let provider = crate::services::get_sync_status_provider(&sync_settings)?;
        Ok(Some(Arc::new(WiredSyncSignal(provider)) as Arc<dyn SyncSignalPort>))
    });
    let service = Arc::new(VaultService::new(
        telegram,
        vault_crypto(),
        Arc::new(LazyKeyStore {
            settings: settings.clone(),
        }),
        Arc::new(WiredVaultState(Arc::clone(&database))),
        Arc::new(WiredDevices(Arc::clone(&database))),
        Arc::new(WiredVaultUsage(Arc::clone(&database))),
        device_description(Some(settings)),
        Arc::new(SystemClock),
        VaultServiceOptions {
            backend_preference: Some(Arc::new(WiredBackendPreference(database))),
            sync: Some(sync),
            ..VaultServiceOptions::default()
        },
    ));
    Arc::clone(VAULT_SESSIONS.lock().entry(cache_key).or_insert(service))
}

/// The mounted spaces over `vault_session`: the personal one, and with `spaces_enabled` the shared ones (then these
/// are the sessions of `spaces::get_shared_spaces`).
pub fn space_sessions(settings: &Settings) -> Arc<SpaceSessions> {
    match crate::spaces::get_shared_spaces(settings) {
        Ok(Some(runtime)) => return Arc::clone(&runtime.sessions),
        Ok(None) => {}
        Err(error) => warn!("Shared spaces are unavailable: {}", error.code),
    }
    let cache_key = cache_key(settings);
    if let Some(spaces) = SPACE_SESSIONS.lock().get(&cache_key) {
        return Arc::clone(spaces);
    }
    let spaces = Arc::new(SpaceSessions::new(vault_session(settings)));
    Arc::clone(SPACE_SESSIONS.lock().entry(cache_key).or_insert(spaces))
}

/// Which spaces requests and jobs may read and change. The sessions are resolved on use: building shared spaces
/// needs services that take this one.
pub fn space_access(settings: &Settings) -> SpaceAccess {
    let settings = settings.clone();
    SpaceAccess::lazy(move || space_sessions(&settings))
}

pub fn account_service(settings: &Settings) -> Arc<AccountService> {
    let cache_key = cache_key(settings);
    if let Some(service) = ACCOUNT_SERVICES.lock().get(&cache_key) {
        return Arc::clone(service);
    }
    let vault = vault_session(settings);
    let account_settings = settings.clone();
    // The resolver returns what building the runtime returns; the service surfaces it unchanged.
    let account: AccountResolver =
        Arc::new(move || Ok(telegram_runtime(&account_settings)?.map(|runtime| runtime.account.clone())));
    let changed: bento_application::account::ChangeListener = Arc::new(move || {
        let vault = Arc::clone(&vault);
        Box::pin(async move {
            vault.invalidate();
        })
    });
    let jobs: Option<Arc<dyn JobQueuePort>> = match try_session_factory(settings) {
        Ok(database) => Some(Arc::new(SQLiteJobQueue::new(database, Arc::new(SystemClock)))),
        Err(error) => {
            warn!("The job queue is unavailable: {}", error.code);
            None
        }
    };
    let service = Arc::new(AccountService::new(account, jobs, Some(changed)));
    Arc::clone(ACCOUNT_SERVICES.lock().entry(cache_key).or_insert(service))
}

/// The vault blob store, or `None` while this device has no unlocked vault (cheap local checks only).
pub fn remote_blob_store(settings: &Settings) -> Option<Arc<TelegramVaultBlobStore>> {
    if settings.storage_backend == "local" || !vault_installed(settings) {
        return None;
    }
    let runtime = match telegram_runtime(settings) {
        Ok(Some(runtime)) => runtime,
        Ok(None) => return None,
        Err(error) => {
            if error.code != TELEGRAM_NOT_AVAILABLE {
                warn!("The Telegram runtime is unavailable: {}", error.code);
            }
            return None;
        }
    };
    let database = try_session_factory(settings).ok()?;
    let clock = Arc::new(SystemClock);
    let deps = TelegramVaultBlobStoreDeps {
        spaces: space_sessions(settings),
        parts: runtime.parts.clone(),
        capabilities: part_store_capabilities(&runtime.parts),
        cipher: blob_cipher(),
        sessions: Arc::new(SQLiteUploadSessionStore::new(database.clone())),
        catalog: Arc::new(WiredBlobRefLookup(SQLiteBlobRefCatalog::new(database, clock.clone()))),
        clock,
        temp_dir: PathBuf::from(&settings.data_dir).join("cache").join("remote-blobs"),
    };
    match TelegramVaultBlobStore::new(deps, Some(settings.telegram_part_size_mb * MIB), None) {
        Ok(store) => Some(Arc::new(store)),
        Err(error) => {
            warn!("The vault blob store is unavailable: {}", error.code);
            None
        }
    }
}

/// A layout is stored and the key store holds a keyring and a Telegram session.
pub fn vault_installed(settings: &Settings) -> bool {
    let Ok(database) = try_session_factory(settings) else {
        return false;
    };
    let stored = database.with_conn(|conn| {
        let found: Option<i64> = rusqlite::OptionalExtension::optional(conn.query_row(
            "SELECT 1 FROM space_sync_state WHERE space_id = ?1 AND \"key\" = ?2",
            rusqlite::params![PERSONAL_SPACE_ID, LAYOUT_KEY],
            |row| row.get(0),
        ))?;
        Ok(found.is_some())
    });
    if !matches!(stored, Ok(true)) {
        return false;
    }
    let Ok(store) = wrapped_key_store(settings) else {
        return false;
    };
    [VAULT_KEYRING, TELEGRAM_SESSION]
        .iter()
        .all(|name| store.directory().join(format!("{name}.bin")).is_file())
}

/// Default device name `<hostname> · <OS>` (or the host-provided `device_name`, e.g. the phone model on Android,
/// where the hostname is `localhost`); people can rename it from Dispositivos.
pub fn device_description(settings: Option<&Settings>) -> DeviceDescription {
    let system = if settings.is_some_and(|settings| settings.platform == "android") {
        "Android"
    } else if settings.is_some_and(|settings| settings.platform == "ios") {
        "iOS"
    } else {
        platform_system_name()
    };
    let configured: String = settings
        .map(|settings| settings.device_name.trim().chars().take(64).collect())
        .unwrap_or_default();
    let host = sysinfo::System::host_name().unwrap_or_default();
    let host = host.split('.').next().unwrap_or("").trim();
    let host = if host.is_empty() { "Bento" } else { host };
    let label = match system {
        "Linux" => "Linux",
        "Darwin" => "macOS",
        "Windows" => "Windows",
        "Android" => "Android",
        "iOS" => "iOS",
        "" => "Desktop",
        other => other,
    };
    let platform = match system {
        "Linux" => DevicePlatform::Linux,
        "Darwin" => DevicePlatform::Macos,
        "Windows" => DevicePlatform::Windows,
        "Android" => DevicePlatform::Android,
        "iOS" => DevicePlatform::Ios,
        _ => DevicePlatform::Other,
    };
    let name = if configured.is_empty() {
        format!("{host} · {label}")
    } else {
        configured
    };
    DeviceDescription { name, platform }
}

/// OS name in `platform.system()` form, as earlier Bento versions reported it (`Linux` on Android too).
fn platform_system_name() -> &'static str {
    match std::env::consts::OS {
        "linux" | "android" => "Linux",
        "macos" => "Darwin",
        "windows" => "Windows",
        "freebsd" => "FreeBSD",
        _ => "",
    }
}

pub fn reset() {
    KEY_STORES.lock().clear();
    SESSION_FACTORIES.lock().clear();
    VAULT_SESSIONS.lock().clear();
    SPACE_SESSIONS.lock().clear();
    crate::spaces::reset();
    ACCOUNT_SERVICES.lock().clear();
    *VAULT_CRYPTO.lock() = None;
    *BLOB_CIPHER.lock() = None;
    *PAIRING_CRYPTO.lock() = None;
}

pub(crate) fn cache_key(settings: &Settings) -> CacheKey {
    (
        settings.storage_backend.clone(),
        resolved(Path::new(&settings.data_dir)),
        settings.fake_telegram_dir.clone(),
    )
}

/// Opens the key store (and creates a wrapping key file if needed) only when a secret is touched.
pub struct LazyKeyStore {
    settings: Settings,
}

#[async_trait]
impl KeyStorePort for LazyKeyStore {
    async fn get(&self, name: &str) -> Result<Option<Vec<u8>>, DomainError> {
        key_store(&self.settings)?.get(name).await
    }

    async fn put(&self, name: &str, value: &[u8]) -> Result<(), DomainError> {
        key_store(&self.settings)?.put(name, value).await
    }

    async fn delete(&self, name: &str) -> Result<(), DomainError> {
        key_store(&self.settings)?.delete(name).await
    }
}

/// The app database, opened on first use (the vault session is built before anything reads it).
pub struct LazyDatabase {
    settings: Settings,
}

impl LazyDatabase {
    pub fn new(settings: Settings) -> Self {
        Self { settings }
    }

    pub fn get(&self) -> Result<Database, DomainError> {
        try_session_factory(&self.settings)
    }
}

/// `VaultStatePort` over `SQLiteSyncStateStore` (personal space).
pub struct WiredVaultState(pub Arc<LazyDatabase>);

#[async_trait]
impl VaultStatePort for WiredVaultState {
    async fn get_value(&self, key: &str) -> Result<Option<String>, DomainError> {
        SQLiteSyncStateStore::new(self.0.get()?).get_value(key).await
    }

    async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError> {
        SQLiteSyncStateStore::new(self.0.get()?).set_value(key, value).await
    }

    async fn delete_value(&self, key: &str) -> Result<(), DomainError> {
        SQLiteSyncStateStore::new(self.0.get()?).delete_value(key).await
    }
}

pub struct WiredDevices(pub Arc<LazyDatabase>);

#[async_trait]
impl DeviceRepositoryPort for WiredDevices {
    async fn list(&self, include_removed: bool) -> Result<Vec<Device>, DomainError> {
        SQLiteDeviceRepository::new(self.0.get()?).list(include_removed).await
    }

    async fn get(&self, device_id: &str) -> Result<Option<Device>, DomainError> {
        SQLiteDeviceRepository::new(self.0.get()?).get(device_id).await
    }

    async fn save(&self, device: &Device) -> Result<(), DomainError> {
        SQLiteDeviceRepository::new(self.0.get()?).save(device).await
    }
}

pub struct WiredVaultUsage(pub Arc<LazyDatabase>);

#[async_trait]
impl VaultUsagePort for WiredVaultUsage {
    async fn usage(&self) -> Result<VaultUsage, DomainError> {
        SQLiteVaultUsage::new(self.0.get()?).usage().await
    }
}

pub struct WiredBackendPreference(pub Arc<LazyDatabase>);

#[async_trait]
impl StorageBackendPreferencePort for WiredBackendPreference {
    async fn prefer_telegram(&self) -> Result<(), DomainError> {
        let settings: Arc<dyn SettingsRepositoryPort> = Arc::new(SQLiteSettingsRepository::new(
            self.0.get()?,
            Arc::new(SystemClock),
            None,
        ));
        SQLiteStorageBackendPreference::new(settings).prefer_telegram().await
    }
}

/// `InboxItemStorePort` over `inbox_items` (for the Inbox service composition).
pub struct WiredInboxItems(pub SQLiteInboxItems);

#[async_trait]
impl InboxItemStorePort for WiredInboxItems {
    async fn get(&self, message_id: i64) -> Result<Option<InboxRecord>, DomainError> {
        self.0.get(message_id).await
    }

    async fn save(&self, record: &InboxRecord) -> Result<(), DomainError> {
        self.0.save(record).await
    }

    async fn in_state(
        &self,
        state: InboxState,
        updated_before: Option<DateTime<Utc>>,
        limit: i64,
    ) -> Result<Vec<InboxRecord>, DomainError> {
        self.0.in_state(state, updated_before, limit).await
    }
}

/// The sync status provider as the vault session's `SyncSignalPort`.
pub struct WiredSyncSignal(pub Arc<dyn SyncStatusProviderPort>);

#[async_trait]
impl SyncSignalPort for WiredSyncSignal {
    async fn status(&self) -> Result<SyncStatus, DomainError> {
        self.0.status().await
    }

    async fn request_sync(&self) -> Result<(), DomainError> {
        self.0.request_sync().await
    }
}

/// `BlobRefLookupPort` over the blob-ref catalog.
pub struct WiredBlobRefLookup(pub SQLiteBlobRefCatalog);

#[async_trait]
impl BlobRefLookupPort for WiredBlobRefLookup {
    async fn get(&self, blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
        self.0.get(blob_id).await
    }

    async fn pin_cipher_header(&self, blob_id: &str, cipher_header_sha256: &str) -> Result<bool, DomainError> {
        self.0.pin_cipher_header(blob_id, cipher_header_sha256).await
    }

    async fn files_channel_id(&self, space_id: &str) -> Result<Option<i64>, DomainError> {
        self.0.files_channel_id(space_id).await
    }

    async fn used_by_other_assets(&self, blob_ref: &BlobRef, message_ids: &[i64]) -> Result<HashSet<i64>, DomainError> {
        self.0.used_by_other_assets(blob_ref, message_ids).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_descriptions_prefer_the_configured_name() {
        let settings = Settings {
            device_name: "  Pixel 9  ".to_string(),
            platform: "android".to_string(),
            ..Settings::default()
        };
        let description = device_description(Some(&settings));
        assert_eq!(description.name, "Pixel 9");
        assert_eq!(description.platform, DevicePlatform::Android);

        let description = device_description(None);
        assert!(description.name.contains(" · "));
    }

    #[test]
    fn a_fresh_data_dir_has_no_vault_installed() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings {
            data_dir: dir.path().display().to_string(),
            storage_backend: "telegram".to_string(),
            ..Settings::default()
        };
        assert!(!vault_installed(&settings));
        assert!(remote_blob_store(&settings).is_none());
        reset();
    }
}
