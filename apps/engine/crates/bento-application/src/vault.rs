//! The encrypted vault of this device: creation, discovery, unlock, recovery kit, keyring and header.
//!
//! `VaultService` implements `VaultSessionPort`, the seam shared by sync, pairing, storage, and inbox. It keeps
//! no state that another process could make stale: every call reads the key store and `sync_state` again, so a
//! vault unlocked by the API is immediately visible to the worker. Only the (network-bound) discovery of vaults in
//! the account is cached briefly.
//!
//! Header trust (architecture § Header): a header counts as current only when it is MACed with this device's
//! current epoch. A removed device keeps older epochs, so an older-epoch header is only ever built upon by
//! `update_header` one epoch back and with a fresh recovery wrap (its recovery is never carried forward, and its
//! snapshot pointer only when this process verified that header while its epoch was current). An edited pinned
//! header reads as absent (the transport refuses it), and published headers never carry a snapshot pointer without
//! the document digest.
//!
//! Recovery codes and keys are never logged.

use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use bento_domain::account::{AccountStatus, TelegramAccount};
use bento_domain::devices::{Device, DevicePlatform};
use bento_domain::errors::{
    DomainError, INTEGRITY_FAILED, RECOVERY_CODE_INVALID, TELEGRAM_NOT_AUTHORIZED, TELEGRAM_NOT_AVAILABLE,
    VALIDATION_FAILED,
};
use bento_domain::security::{DeviceIdentity, RecoveryWrap, VaultKeyring};
use bento_domain::sync::{SyncMessageKind, SyncState, SyncStatus};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::sync_state::{DEVICE_REMOVED, REMOVED_DEVICES, VAULT_LAYOUT};
use bento_domain::vault::{
    DEVICE_REMOVED_REASON, JsonDumpOptions, SESSION_CLOSED_REASON, VaultChannelRole, VaultCreationProgress,
    VaultCreationState, VaultCreationStep, VaultHeader, VaultLayout, VaultState, VaultStatus, VaultUsage, isoformat,
    json_dumps, parse_aware_isoformat,
};
use bento_ports::key_store::{DEVICE_IDENTITY, KeyStorePort, VAULT_KEYRING};
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::repositories::ClockPort;
use bento_ports::security::VaultCryptoPort;
use bento_ports::spaces::SpaceContext;
use bento_ports::telegram::{OnChannel, TelegramAccountPort, VaultTransportPort};
use bento_ports::vault::{HeaderMutation, RecoveryKitRecorderPort, VaultContext, VaultSessionPort};

// `sync_state` keys owned by the vault session.
pub const LAYOUT_KEY: &str = VAULT_LAYOUT;
pub const CREATED_AT_KEY: &str = "vault.created_at";
pub const OTHER_VAULTS_KEY: &str = "vault.other_vaults";
pub const RECOVERY_KIT_SAVED_KEY: &str = "vault.recovery_kit_saved";
/// Left by versions that confirmed a kit with its last group (a check of that group, and the nonce of its wrap);
/// deleted whenever a kit is recorded.
const LEGACY_RECOVERY_KIT_KEYS: [&str; 2] = ["vault.recovery_kit_check", "vault.recovery_kit_wrap"];
/// Sync message id below which superseded headers of the vault were already deleted by this device.
pub const HEADER_CLEANUP_KEY_PREFIX: &str = "vault.header_cleanup_after.";
/// ISO time of an `install()` the sync engine has not pulled after yet (`"0"` once it has).
pub const BOOTSTRAP_PENDING_KEY: &str = "vault.bootstrap_pending";
/// When this device was first seen signed out of a vault it belongs to (cleared by the first pull afterwards).
pub const SESSION_LOST_KEY: &str = "vault.session_lost_at";
/// Changes with every keyring write, so other processes drop their cached context.
pub const KEYRING_REVISION_KEY: &str = "vault.keyring_revision";

pub const DISCOVERY_TTL_SECONDS: f64 = 30.0;
pub const ACCOUNT_RECHECK_SECONDS: f64 = 30.0;
pub const RECOVERY_KIT_RECHECK_SECONDS: f64 = 30.0;
pub const HEADER_SCAN_PAGE: i64 = 100;
/// A first cleanup on a long Sync channel is spread over several header updates (the cursor keeps progress).
pub const HEADER_SCAN_MAX_PAGES: usize = 50;
pub const DELETE_CHUNK: usize = 100;

pub const RECOVERY_CODE_MISMATCH: &str = "recovery_code_mismatch";

/// Device-local string values in `sync_state`.
#[async_trait]
pub trait VaultStatePort: Send + Sync {
    async fn get_value(&self, key: &str) -> Result<Option<String>, DomainError>;

    async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError>;

    async fn delete_value(&self, key: &str) -> Result<(), DomainError>;
}

#[async_trait]
pub trait StorageBackendPreferencePort: Send + Sync {
    /// Persist `storage_backend=telegram` when the saved choice is still `local` (a vault now exists).
    async fn prefer_telegram(&self) -> Result<(), DomainError>;
}

/// The code typed is well formed but does not open the newest recovery kit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("The code does not match the newest recovery kit")]
pub struct RecoveryCodeMismatchError;

impl From<RecoveryCodeMismatchError> for DomainError {
    fn from(error: RecoveryCodeMismatchError) -> Self {
        DomainError::simple(RECOVERY_CODE_MISMATCH, error.to_string())
    }
}

#[async_trait]
pub trait VaultUsagePort: Send + Sync {
    /// Files and bytes in the library (from the catalog).
    async fn usage(&self) -> Result<VaultUsage, DomainError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceDescription {
    pub name: String,
    pub platform: DevicePlatform,
}

#[derive(Clone)]
pub struct TelegramPorts {
    pub account: Arc<dyn TelegramAccountPort>,
    pub transport: Arc<dyn VaultTransportPort>,
}

/// The parts of `SyncStatusProviderPort` the vault session uses.
#[async_trait]
pub trait SyncSignalPort: Send + Sync {
    async fn status(&self) -> Result<SyncStatus, DomainError>;

    async fn request_sync(&self) -> Result<(), DomainError>;
}

/// `Ok(None)` in local storage mode; `Err(telegram_not_available)` when the build has no credentials.
pub type TelegramResolver = Arc<dyn Fn() -> Result<Option<TelegramPorts>, DomainError> + Send + Sync>;

pub type ChangeListener = Arc<dyn Fn() -> BoxFuture<'static, Result<(), DomainError>> + Send + Sync>;

/// Resolves the sync signal port, if any; an error means "no sync engine" (also when the engine is not
/// implemented on this host).
pub type SyncSignalResolver = Arc<dyn Fn() -> Result<Option<Arc<dyn SyncSignalPort>>, DomainError> + Send + Sync>;

/// Seconds of a monotonic clock.
pub type Monotonic = Arc<dyn Fn() -> f64 + Send + Sync>;

static PROCESS_START: Lazy<Instant> = Lazy::new(Instant::now);

pub fn default_monotonic() -> Monotonic {
    Arc::new(|| PROCESS_START.elapsed().as_secs_f64())
}

/// A new vault and the one-time recovery code shown to the person. `Debug` never prints the code.
#[derive(Clone, PartialEq)]
pub struct CreatedVault {
    pub status: VaultStatus,
    pub recovery_code: String,
}

impl fmt::Debug for CreatedVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreatedVault")
            .field("status", &self.status)
            .field("recovery_code", &"<redacted>")
            .finish()
    }
}

#[derive(Clone)]
struct CachedContext {
    token: (Option<String>, Option<String>),
    context: VaultContext,
    at: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct CachedKit {
    vault_id: String,
    saved: bool,
    at: f64,
    stale: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Discovery {
    layout: Option<VaultLayout>,
    header: Option<VaultHeader>,
    others: i64,
    at: f64,
    /// Every vault of the account with a parseable header, newest `created_at` first.
    candidates: Vec<(VaultLayout, VaultHeader)>,
}

#[derive(Default)]
struct Caches {
    discovery: Option<Discovery>,
    context: Option<CachedContext>,
    kit: Option<CachedKit>,
    /// Last header `read_header` verified at this device's current epoch, or that this process published.
    current_header: Option<VaultHeader>,
}

/// This device's X25519 identity, created on first use and kept in the key store.
#[derive(Clone)]
pub struct DeviceIdentityStore {
    key_store: Arc<dyn KeyStorePort>,
    crypto: Arc<dyn VaultCryptoPort>,
}

impl DeviceIdentityStore {
    pub fn new(key_store: Arc<dyn KeyStorePort>, crypto: Arc<dyn VaultCryptoPort>) -> Self {
        Self { key_store, crypto }
    }

    pub async fn get(&self) -> Result<DeviceIdentity, DomainError> {
        if let Some(raw) = self.key_store.get(DEVICE_IDENTITY).await? {
            return self.crypto.device_identity_from_bytes(&raw);
        }
        let identity = self.crypto.generate_device_identity();
        self.key_store
            .put(DEVICE_IDENTITY, &self.crypto.device_identity_to_bytes(&identity)?)
            .await?;
        // Another process may have won the race; everyone keeps the stored identity.
        match self.key_store.get(DEVICE_IDENTITY).await? {
            Some(stored) => self.crypto.device_identity_from_bytes(&stored),
            None => Ok(identity),
        }
    }

    /// Replace `previous` with a fresh identity (a removed device joins again under a new id).
    pub async fn renew(&self, previous: &DeviceIdentity) -> Result<DeviceIdentity, DomainError> {
        if let Some(raw) = self.key_store.get(DEVICE_IDENTITY).await? {
            let stored = self.crypto.device_identity_from_bytes(&raw)?;
            if stored.device_id != previous.device_id {
                return Ok(stored); // another process renewed it first
            }
        }
        let identity = self.crypto.generate_device_identity();
        self.key_store
            .put(DEVICE_IDENTITY, &self.crypto.device_identity_to_bytes(&identity)?)
            .await?;
        Ok(identity)
    }
}

/// Optional collaborators of `VaultService`.
#[derive(Clone, Default)]
pub struct VaultServiceOptions {
    pub identities: Option<DeviceIdentityStore>,
    pub on_change: Option<ChangeListener>,
    pub backend_preference: Option<Arc<dyn StorageBackendPreferencePort>>,
    pub sync: Option<SyncSignalResolver>,
    /// Default: `time.monotonic`.
    pub monotonic: Option<Monotonic>,
}

pub struct VaultService {
    telegram: TelegramResolver,
    crypto: Arc<dyn VaultCryptoPort>,
    key_store: Arc<dyn KeyStorePort>,
    state: Arc<dyn VaultStatePort>,
    devices: Arc<dyn DeviceRepositoryPort>,
    usage: Arc<dyn VaultUsagePort>,
    device: DeviceDescription,
    clock: Arc<dyn ClockPort>,
    identities: DeviceIdentityStore,
    on_change: Option<ChangeListener>,
    backend_preference: Option<Arc<dyn StorageBackendPreferencePort>>,
    sync: Option<SyncSignalResolver>,
    monotonic: Monotonic,
    caches: Mutex<Caches>,
    creation: Arc<Mutex<Option<VaultCreationProgress>>>,
    /// The background catch-up of superseded headers (`update_header`), if one was started.
    header_cleanup: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// One catch-up at a time, so two of them never race on the cleanup cursor.
    header_cleanup_lock: Arc<tokio::sync::Mutex<()>>,
}

impl VaultService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        telegram: TelegramResolver,
        crypto: Arc<dyn VaultCryptoPort>,
        key_store: Arc<dyn KeyStorePort>,
        state: Arc<dyn VaultStatePort>,
        devices: Arc<dyn DeviceRepositoryPort>,
        usage: Arc<dyn VaultUsagePort>,
        device: DeviceDescription,
        clock: Arc<dyn ClockPort>,
        options: VaultServiceOptions,
    ) -> Self {
        let identities = options
            .identities
            .unwrap_or_else(|| DeviceIdentityStore::new(key_store.clone(), crypto.clone()));
        Self {
            telegram,
            crypto,
            key_store,
            state,
            devices,
            usage,
            device,
            clock,
            identities,
            on_change: options.on_change,
            backend_preference: options.backend_preference,
            sync: options.sync,
            monotonic: options.monotonic.unwrap_or_else(default_monotonic),
            caches: Mutex::new(Caches::default()),
            creation: Arc::new(Mutex::new(None)),
            header_cleanup: Mutex::new(None),
            header_cleanup_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    fn now_monotonic(&self) -> f64 {
        (self.monotonic)()
    }

    // VaultSessionPort

    pub async fn status(&self) -> Result<VaultStatus, DomainError> {
        let creation = self.creation.lock().clone();
        if let Some(progress) = &creation {
            if progress.state == VaultCreationState::Running {
                // Answer from memory while `create` talks to Telegram: onboarding polls this for the steps.
                let mut status = VaultStatus::new(VaultState::NoVault);
                status.creation = Some(progress.clone());
                return Ok(status);
            }
        }
        let mut status = self.status_inner().await?;
        if creation.is_some() {
            status.creation = creation;
        }
        // A library with no cloud copy ("Probar sin cuenta", or signed out) still says how much it holds: the apps
        // tell the person how many files exist only on this device and offer the backup.
        if matches!(
            status.state,
            VaultState::LocalOnly | VaultState::NoVault | VaultState::SignedOut
        ) {
            status.usage = self.usage.usage().await?;
        }
        Ok(status)
    }

    async fn status_inner(&self) -> Result<VaultStatus, DomainError> {
        let ports = match (self.telegram)() {
            // Without build credentials nobody can sign in; the library keeps working locally.
            Err(error) if error.code == TELEGRAM_NOT_AVAILABLE => return Ok(VaultStatus::new(VaultState::SignedOut)),
            Err(error) => return Err(error),
            Ok(None) => return Ok(VaultStatus::new(VaultState::LocalOnly)),
            Ok(Some(ports)) => ports,
        };
        let account = ports.account.status().await?;
        let signed_in = match (&account.account, account.authorized()) {
            (Some(signed_in), true) => signed_in.clone(),
            _ => {
                // A device that was attached to a vault and lost its Telegram session (logged out, or closed from
                // another device) is not a new user: the app offers to reconnect instead of the first-run welcome.
                if self.state.get_value(LAYOUT_KEY).await?.is_some() {
                    let removed = self.removal_flag().await?.is_some()
                        || self.identity_removed(&self.identities.get().await?).await?;
                    if !removed
                        && self.sync_signal().is_some()
                        && self.state.get_value(SESSION_LOST_KEY).await?.is_none()
                    {
                        // After the next sign-in, hold `bootstrapping` until a pull has run: a removal keys message
                        // posted while this session was closed is found before the vault is ever reported ready.
                        self.state
                            .set_value(SESSION_LOST_KEY, &isoformat(&self.clock.now()))
                            .await?;
                    }
                    let mut status = VaultStatus::new(VaultState::SignedOut);
                    status.reason = Some(
                        if removed {
                            DEVICE_REMOVED_REASON
                        } else {
                            SESSION_CLOSED_REASON
                        }
                        .to_string(),
                    );
                    return Ok(status);
                }
                return Ok(VaultStatus::new(VaultState::SignedOut));
            }
        };
        if let Some((layout, keyring)) = self.local(&signed_in).await? {
            let created_at = self.state.get_value(CREATED_AT_KEY).await?;
            let kit = self.recovery_kit_state(&ports, &layout, &keyring).await?;
            let catching_up = self.bootstrapping().await? || self.catching_up_after_session_loss().await?;
            let mut status = VaultStatus::new(if catching_up {
                VaultState::Bootstrapping
            } else {
                VaultState::Ready
            });
            status.vault_id = Some(layout.vault_id.clone());
            status.created_at = created_at
                .as_deref()
                .filter(|value| !value.is_empty())
                .and_then(parse_aware_isoformat);
            status.recovery_kit_saved = kit.saved;
            status.recovery_kit_stale = kit.stale;
            status.devices_count = self.devices.list(false).await?.len() as i64;
            status.usage = self.usage.usage().await?;
            status.other_vaults = parse_count(self.state.get_value(OTHER_VAULTS_KEY).await?);
            return Ok(status);
        }
        if self.removal_flag().await?.is_some() {
            let raw = self.state.get_value(LAYOUT_KEY).await?;
            let created_at = self.state.get_value(CREATED_AT_KEY).await?;
            let mut status = VaultStatus::new(VaultState::Locked);
            status.vault_id = match raw {
                Some(raw) => Some(layout_from_json(&raw)?.0.vault_id),
                None => None,
            };
            status.created_at = created_at
                .as_deref()
                .filter(|value| !value.is_empty())
                .and_then(parse_aware_isoformat);
            status.reason = Some(DEVICE_REMOVED_REASON.to_string());
            return Ok(status);
        }
        let discovery = self.discover(&ports, false).await?;
        let (Some(layout), Some(header)) = (&discovery.layout, &discovery.header) else {
            return Ok(VaultStatus::new(VaultState::NoVault));
        };
        let mut status = VaultStatus::new(VaultState::Locked);
        status.vault_id = Some(layout.vault_id.clone());
        status.created_at = Some(header.created_at);
        status.other_vaults = discovery.others;
        Ok(status)
    }

    /// Cached in-process; re-read when the stored layout or keyring revision changes (and every 30 s).
    pub async fn current(&self) -> Result<Option<VaultContext>, DomainError> {
        let token = (
            self.state.get_value(LAYOUT_KEY).await?,
            self.state.get_value(KEYRING_REVISION_KEY).await?,
        );
        {
            let mut caches = self.caches.lock();
            if let Some(cached) = &caches.context {
                if cached.token == token && self.now_monotonic() - cached.at < ACCOUNT_RECHECK_SECONDS {
                    return Ok(Some(cached.context.clone()));
                }
            }
            caches.context = None;
        }
        let Some(ports) = self.optional_ports()? else {
            return Ok(None);
        };
        let account = ports.account.status().await?;
        let Some(signed_in) = authorized_account(&account) else {
            return Ok(None);
        };
        let Some((layout, keyring)) = self.local(&signed_in).await? else {
            return Ok(None);
        };
        let context = SpaceContext::personal(layout, keyring, self.identities.get().await?, signed_in);
        self.caches.lock().context = Some(CachedContext {
            token,
            context: context.clone(),
            at: self.now_monotonic(),
        });
        Ok(Some(context))
    }

    pub async fn require(&self) -> Result<VaultContext, DomainError> {
        if let Some(context) = self.current().await? {
            return Ok(context);
        }
        let Some(ports) = (self.telegram)()? else {
            return Err(DomainError::vault_not_found());
        };
        let account = authorized(&ports.account.status().await?)?;
        if let Some((layout, keyring)) = self.local(&account).await? {
            return Ok(SpaceContext::personal(
                layout,
                keyring,
                self.identities.get().await?,
                account,
            ));
        }
        if self.removal_flag().await?.is_some() {
            return Err(DomainError::vault_locked());
        }
        let discovery = self.discover(&ports, false).await?;
        if discovery.layout.is_none() || discovery.header.is_none() {
            return Err(DomainError::vault_not_found());
        }
        Err(DomainError::vault_locked())
    }

    /// This device's identity. A removed device without usable vault keys gets a fresh one, so it joins
    /// again (pairing, recovery code) under a new id that peers have never seen removed.
    pub async fn device_identity(&self) -> Result<DeviceIdentity, DomainError> {
        let mut identity = self.identities.get().await?;
        let locked_out = self.key_store.get(VAULT_KEYRING).await?.is_none() || self.removal_flag().await?.is_some();
        if locked_out && self.identity_removed(&identity).await? {
            identity = self.renew_identity(&identity).await?;
        }
        Ok(identity)
    }

    pub async fn install(&self, layout: &VaultLayout, keyring: &VaultKeyring) -> Result<VaultStatus, DomainError> {
        let ports = self.require_ports()?;
        let account = authorized(&ports.account.status().await?)?;
        if keyring.vault_id != layout.vault_id {
            return Err(DomainError::validation_failed(
                "The keyring belongs to another vault",
                None,
            ));
        }
        let identity = self.identities.get().await?;
        let rejoining = self.removal_flag().await?.is_some();
        if self.identity_removed(&identity).await? {
            self.renew_identity(&identity).await?;
        }
        let installed = self.local(&account).await?;
        let mut keyring = keyring.clone();
        if let Some(existing) = self.stored_keyring().await? {
            if existing.vault_id == keyring.vault_id {
                keyring = merge_keyrings(&existing, &keyring)?;
            }
        }
        self.write_keyring(&keyring).await?;
        if installed
            .as_ref()
            .map(|(installed_layout, _)| installed_layout != layout)
            .unwrap_or(true)
        {
            self.state
                .set_value(BOOTSTRAP_PENDING_KEY, &isoformat(&self.clock.now()))
                .await?;
        }
        self.save_layout(layout, &account).await?;
        if rejoining {
            // Sync stopped right before the keys message that removed this device; it is read again now.
            self.state.delete_value(DEVICE_REMOVED).await?;
        }
        if let Some(header) = self.verified_header(&ports, layout, &keyring).await? {
            self.state
                .set_value(CREATED_AT_KEY, &isoformat(&header.created_at))
                .await?;
        }
        self.register_device().await?;
        self.changed().await?;
        self.status().await
    }

    pub async fn update_keyring(&self, keyring: &VaultKeyring) -> Result<(), DomainError> {
        let context = self.require().await?;
        let current = &context.keyring;
        if keyring.vault_id != current.vault_id {
            return Err(DomainError::validation_failed(
                "The keyring belongs to another vault",
                None,
            ));
        }
        if !current.keys.keys().all(|epoch| keyring.keys.contains_key(epoch)) {
            return Err(DomainError::validation_failed(
                "A rotated keyring must keep every older epoch",
                None,
            ));
        }
        if current
            .keys
            .iter()
            .any(|(epoch, key)| keyring.keys.get(epoch) != Some(key))
        {
            return Err(DomainError::integrity("vault_keyring"));
        }
        if keyring.current_epoch < current.current_epoch {
            return Err(DomainError::validation_failed("The keyring epoch cannot go back", None));
        }
        self.write_keyring(keyring).await
    }

    /// The pinned header, only when MACed with this device's current epoch (`None` otherwise).
    pub async fn read_header(&self) -> Result<Option<VaultHeader>, DomainError> {
        let Some(ports) = self.optional_ports()? else {
            return Ok(None);
        };
        let account = ports.account.status().await?;
        let Some(signed_in) = authorized_account(&account) else {
            return Ok(None);
        };
        if let Some((layout, keyring)) = self.local(&signed_in).await? {
            let header = self.verified_header(&ports, &layout, &keyring).await?;
            // Remembered for a rotation that follows (`update_header` may keep this header's snapshot pointer).
            self.caches.lock().current_header = header.clone();
            return Ok(header);
        }
        Ok(self.discover(&ports, false).await?.header)
    }

    /// Publish the mutated header (nothing is posted when it does not change), then delete superseded headers.
    ///
    /// The base is the pinned header at this device's current epoch, or one epoch back when the mutation brings a
    /// fresh recovery wrap (the device that rotated, or anyone generating a new kit after an unfinished rotation).
    pub async fn update_header(&self, mutate: HeaderMutation<'_>) -> Result<VaultHeader, DomainError> {
        let context = self.require().await?;
        let ports = self.require_ports()?;
        let keyring = &context.keyring;
        let header = match self.pinned_header(&ports, &context.layout, keyring).await? {
            Some(header) if header.current_epoch >= keyring.current_epoch - 1 => header,
            _ => return Err(DomainError::integrity("vault_header")),
        };
        let mut updated = mutate(header.clone());
        if updated.vault_id != header.vault_id || updated.layout != header.layout {
            return Err(DomainError::validation_failed(
                "The vault id and layout of a header cannot change",
                None,
            ));
        }
        if header.current_epoch < keyring.current_epoch {
            if updated.recovery == header.recovery {
                // Its wrap holds an older keyring: carrying it forward would leave a kit that cannot open the vault.
                tracing::warn!("The vault header is one key epoch behind; a new recovery kit is needed");
                self.caches.lock().kit = None;
                return Err(DomainError::integrity("vault_header_stale"));
            }
            let verified_here = self.caches.lock().current_header.as_ref() == Some(&header);
            if updated.snapshot.is_some() && updated.snapshot == header.snapshot && !verified_here {
                tracing::warn!("Dropped the snapshot pointer of an older-epoch header that this device did not verify");
                updated.snapshot = None;
            }
        }
        if updated
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.sha256.is_none())
            .unwrap_or(false)
        {
            // Written before pointers carried the document digest: never trusted at bootstrap, never published again.
            tracing::info!("Dropped a snapshot pointer without a digest from the vault header");
            updated.snapshot = None;
        }
        updated.current_epoch = keyring.current_epoch;
        updated.mac = None;
        let signed = self.sign(updated, keyring)?;
        if signed == header {
            return Ok(header);
        }
        // The header this one replaces (the pinned message `pinned_header` just verified), when the transport can
        // tell its id cheaply.
        let previous = match ports.transport.pinned_message_id(&context.layout).await {
            Ok(previous) => previous,
            Err(error) => {
                tracing::info!("Could not read the pinned vault header id: {}", error.code);
                None
            }
        };
        let message_id = ports
            .transport
            .publish_header_text(&context.layout, &signed.to_json())
            .await?;
        self.caches.lock().current_header = Some(signed.clone());
        self.mirror_kit(&signed).await?;
        match previous.filter(|previous| *previous < message_id) {
            Some(previous) => {
                // Fast path: the header just replaced goes now (one request); older leftovers from failed cleanups
                // are caught up in the background, since a first scan can walk the whole Sync channel.
                if let Err(error) = ports.transport.delete_sync_messages(&context.layout, &[previous]).await {
                    tracing::warn!("Could not delete the superseded vault header: {}", error.code);
                }
                self.spawn_header_cleanup(&ports, &context.layout, message_id);
            }
            None => delete_superseded_headers(&self.state, &ports.transport, &context.layout, message_id).await?,
        }
        Ok(signed)
    }

    /// Waits for the background header catch-up started by the last `update_header`, if any (tests, shutdown).
    pub async fn settle_header_cleanup(&self) {
        let handle = self.header_cleanup.lock().take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }
    }

    fn spawn_header_cleanup(&self, ports: &TelegramPorts, layout: &VaultLayout, current_message_id: i64) {
        let state = self.state.clone();
        let transport = ports.transport.clone();
        let layout = layout.clone();
        let lock = self.header_cleanup_lock.clone();
        let handle = tokio::spawn(async move {
            let _guard = lock.lock().await;
            if let Err(error) = delete_superseded_headers(&state, &transport, &layout, current_message_id).await {
                tracing::warn!("Could not record the vault header cleanup: {}", error.code);
            }
        });
        // A newer catch-up supersedes the previous handle; the lock keeps them in order.
        *self.header_cleanup.lock() = Some(handle);
    }

    /// Record a recovery kit this process generated elsewhere (key rotation): it starts out as not saved.
    pub async fn remember_recovery_kit(&self, wrap: &RecoveryWrap) -> Result<(), DomainError> {
        self.require().await?;
        self.remember_kit(wrap).await?;
        self.caches.lock().kit = None;
        Ok(())
    }

    /// This device was removed (sync saw a rotation without it): drop the vault keys, keep the local library.
    pub async fn forget_keys_after_removal(&self) -> Result<(), DomainError> {
        self.key_store.delete(VAULT_KEYRING).await?;
        self.state.set_value(KEYRING_REVISION_KEY, &token_hex8()).await?;
        self.invalidate();
        Ok(())
    }

    // Vault use cases

    /// First device: channels, folder, keys, header with the recovery wrap, device registration.
    ///
    /// Safe to retry after a crash: keys are stored before anything is published and the layout only after the
    /// header, so a half-created vault of this device is resumed (with a fresh recovery code) instead of duplicated.
    /// `status()` reports each step (`VaultStatus.creation`) while this runs.
    pub async fn create(&self) -> Result<CreatedVault, DomainError> {
        {
            let mut creation = self.creation.lock();
            if creation
                .as_ref()
                .map(|progress| progress.state == VaultCreationState::Running)
                .unwrap_or(false)
            {
                return Err(DomainError::vault_creation_in_progress());
            }
            *creation = Some(VaultCreationProgress::started());
        }
        match self.create_inner().await {
            Err(error) => {
                let mut creation = self.creation.lock();
                if let Some(progress) = creation.as_ref() {
                    *creation = Some(progress.failed(error.code.clone()));
                }
                Err(error)
            }
            Ok(mut created) => {
                let finished = {
                    let mut creation = self.creation.lock();
                    let finished = creation.as_ref().map(VaultCreationProgress::finished);
                    *creation = finished.clone();
                    finished
                };
                created.status.creation = finished;
                Ok(created)
            }
        }
    }

    fn creation_step(&self, step: VaultCreationStep, state: VaultCreationState) {
        mark_creation_step(&self.creation, step, state);
    }

    async fn create_inner(&self) -> Result<CreatedVault, DomainError> {
        let ports = self.require_ports()?;
        let account = authorized(&ports.account.status().await?)?;
        if self.local(&account).await?.is_some() {
            return Err(DomainError::vault_already_exists(
                self.local_layout_id().await?.unwrap_or_default(),
            ));
        }
        let discovery = self.discover(&ports, true).await?;
        let stored = self.stored_keyring().await?;
        let mut created_at = self.clock.now();
        let keyring = if let (Some(layout), Some(header)) = (&discovery.layout, &discovery.header) {
            match stored {
                Some(stored) if stored.vault_id == layout.vault_id && self.verify(&stored, header) => {
                    created_at = header.created_at;
                    stored
                }
                _ => return Err(DomainError::vault_already_exists(layout.vault_id.clone())),
            }
        } else {
            let resumable = match &stored {
                Some(stored) => self.find_layout(&ports, &stored.vault_id).await?.is_some(),
                None => false,
            };
            match stored {
                Some(stored) if resumable => stored,
                _ => {
                    let keyring = self.crypto.generate_keyring(&format!("vlt_{}", token_hex8()))?;
                    self.write_keyring(&keyring).await?;
                    keyring
                }
            }
        };
        self.creation_step(VaultCreationStep::Files, VaultCreationState::Running);
        let progress = self.creation.clone();
        let on_channel: OnChannel = Arc::new(move |role: VaultChannelRole| channel_ready(&progress, role));
        let layout = ports
            .transport
            .create_vault(&keyring.vault_id, Some(on_channel))
            .await?;
        self.creation_step(VaultCreationStep::Header, VaultCreationState::Running);
        let recovery_code = self.crypto.generate_recovery_code();
        let header = self.sign(
            VaultHeader {
                vault_id: keyring.vault_id.clone(),
                created_at,
                layout: layout.clone(),
                current_epoch: keyring.current_epoch,
                recovery: self.crypto.wrap_for_recovery(&keyring, &recovery_code)?,
                snapshot: None,
                mac: None,
            },
            &keyring,
        )?;
        ports.transport.publish_header_text(&layout, &header.to_json()).await?;
        self.state
            .set_value(CREATED_AT_KEY, &isoformat(&header.created_at))
            .await?;
        let others = if discovery.header.is_some() {
            discovery.others
        } else {
            0
        };
        self.state.set_value(OTHER_VAULTS_KEY, &others.to_string()).await?;
        self.state.set_value(BOOTSTRAP_PENDING_KEY, "0").await?;
        self.remember_kit(&header.recovery).await?;
        self.save_layout(&layout, &account).await?;
        self.creation_step(VaultCreationStep::Header, VaultCreationState::Done);
        self.creation_step(VaultCreationStep::Device, VaultCreationState::Running);
        self.register_device().await?;
        self.changed().await?;
        Ok(CreatedVault {
            status: self.status_inner().await?,
            recovery_code,
        })
    }

    /// Open the account's vault on this device with the recovery kit.
    pub async fn unlock(&self, recovery_code: &str) -> Result<VaultStatus, DomainError> {
        let ports = self.require_ports()?;
        authorized(&ports.account.status().await?)?;
        let code = self.crypto.normalize_recovery_code(recovery_code)?;
        let discovery = self.discover(&ports, true).await?;
        if discovery.layout.is_none() || discovery.header.is_none() {
            return Err(DomainError::vault_not_found());
        }
        let (layout, header, keyring) = self.unwrap_any(&discovery, &code)?;
        self.state
            .set_value(OTHER_VAULTS_KEY, &discovery.others.to_string())
            .await?;
        self.install(&layout, &keyring).await?;
        self.remember_kit(&header.recovery).await?;
        if header.recovery.confirmed_at.is_none() {
            // Opening the vault with the code proves it was saved; tell every device. Unlock succeeded anyway.
            let confirming = self.confirming(Some(header.recovery.nonce.clone()));
            if let Err(error) = self.update_header(&confirming).await {
                tracing::warn!(
                    "Could not mark the recovery kit as saved after unlocking: {}",
                    error.code
                );
            }
        }
        self.status().await
    }

    /// A new recovery code wrapped into a new header; the previous code no longer opens the vault.
    ///
    /// Also the way out of a stale kit: it may build on a header one epoch back (see `update_header`).
    pub async fn rotate_recovery_code(&self) -> Result<String, DomainError> {
        let context = self.require().await?;
        let code = self.crypto.generate_recovery_code();
        let wrap = self.crypto.wrap_for_recovery(&context.keyring, &code)?;
        let replacement = wrap.clone();
        self.update_header(&move |mut header: VaultHeader| {
            header.recovery = replacement.clone();
            header
        })
        .await?;
        self.remember_kit(&wrap).await?;
        self.caches.lock().kit = None;
        Ok(code)
    }

    /// Mark the kit as saved, for every device, when the person types the whole newest code back.
    ///
    /// The code must open the recovery wrap of the current header, so a kit copied down with a mistake in any group
    /// fails here instead of on the day it is needed. Nothing about the code is kept on the device for this check.
    /// The mark lives in the MAC-covered header (`recovery.confirmed_at`) and is only set while the header still
    /// carries the wrap the code opened: a code rotated elsewhere in the meantime stays unconfirmed.
    pub async fn confirm_recovery_kit(&self, recovery_code: &str) -> Result<VaultStatus, DomainError> {
        let context = self.require().await?;
        // A typo the checksum catches is `recovery_code_invalid`, as when unlocking.
        let code = self.crypto.normalize_recovery_code(recovery_code)?;
        let ports = self.require_ports()?;
        let Some(header) = self.verified_header(&ports, &context.layout, &context.keyring).await? else {
            // No current-epoch header: the kit is stale and only a new one can be confirmed.
            self.caches.lock().kit = None;
            return Err(DomainError::integrity("vault_header_stale"));
        };
        match self
            .crypto
            .unwrap_with_recovery(&header.recovery, &code, &header.vault_id)
        {
            Ok(_) => {}
            Err(error) if is_unwrap_failure(&error) => return Err(RecoveryCodeMismatchError.into()),
            Err(error) => return Err(error),
        }
        let confirming = self.confirming(Some(header.recovery.nonce.clone()));
        self.update_header(&confirming).await?;
        self.status().await
    }

    /// Whether the code opens the current kit; a stale kit (older-epoch header) opens nothing current.
    pub async fn verify_recovery_code(&self, recovery_code: &str) -> Result<bool, DomainError> {
        let (found, header) = self.recovery_header().await?;
        if !found {
            return Err(DomainError::vault_not_found());
        }
        let Some(header) = header else {
            return Ok(false);
        };
        match self
            .crypto
            .unwrap_with_recovery(&header.recovery, recovery_code, &header.vault_id)
        {
            Ok(_) => Ok(true),
            Err(error) if is_unwrap_failure(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Forget cached discovery, context, and recovery kit state (account changes, tests).
    pub fn invalidate(&self) {
        *self.caches.lock() = Caches::default();
    }

    // Internals

    fn optional_ports(&self) -> Result<Option<TelegramPorts>, DomainError> {
        match (self.telegram)() {
            Err(error) if error.code == TELEGRAM_NOT_AVAILABLE => Ok(None),
            other => other,
        }
    }

    fn require_ports(&self) -> Result<TelegramPorts, DomainError> {
        (self.telegram)()?.ok_or_else(DomainError::vault_not_found)
    }

    async fn write_keyring(&self, keyring: &VaultKeyring) -> Result<(), DomainError> {
        self.key_store
            .put(VAULT_KEYRING, &self.crypto.keyring_to_bytes(keyring)?)
            .await?;
        self.state.set_value(KEYRING_REVISION_KEY, &token_hex8()).await?;
        self.caches.lock().context = None;
        Ok(())
    }

    /// The sync engine reports a bootstrap, or it has not pulled since this device installed the vault.
    async fn bootstrapping(&self) -> Result<bool, DomainError> {
        let status = match self.sync_signal() {
            Some(sync) => sync.status().await.ok(),
            None => None,
        };
        if status
            .as_ref()
            .map(|status| status.state == SyncState::Bootstrapping)
            .unwrap_or(false)
        {
            return Ok(true);
        }
        let pending = self.state.get_value(BOOTSTRAP_PENDING_KEY).await?;
        let Some(pending) = pending.filter(|value| value != "0") else {
            return Ok(false);
        };
        let Some(status) = status else {
            return Ok(true);
        };
        let installed_at = parse_aware_isoformat(&pending);
        if let (Some(installed_at), Some(last_pull_at)) = (installed_at, status.last_pull_at) {
            if last_pull_at >= installed_at {
                self.state.set_value(BOOTSTRAP_PENDING_KEY, "0").await?;
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Signed in again after the session was lost: wait for one pull newer than the loss (only with a sync
    /// engine to ask). The pull stops at a keys message that removed this device, which then reads as removed.
    async fn catching_up_after_session_loss(&self) -> Result<bool, DomainError> {
        let Some(lost) = self.state.get_value(SESSION_LOST_KEY).await? else {
            return Ok(false);
        };
        let Some(sync) = self.sync_signal() else {
            self.state.delete_value(SESSION_LOST_KEY).await?;
            return Ok(false);
        };
        let Ok(status) = sync.status().await else {
            return Ok(true);
        };
        let lost_at = parse_aware_isoformat(&lost);
        let pulled_after = match (lost_at, status.last_pull_at) {
            (None, _) => true,
            (Some(lost_at), Some(last_pull_at)) => last_pull_at >= lost_at,
            (Some(_), None) => false,
        };
        if pulled_after {
            self.state.delete_value(SESSION_LOST_KEY).await?;
            return Ok(false);
        }
        let _ = sync.request_sync().await;
        Ok(true)
    }

    fn sync_signal(&self) -> Option<Arc<dyn SyncSignalPort>> {
        let resolver = self.sync.as_ref()?;
        resolver().ok().flatten()
    }

    async fn stored_keyring(&self) -> Result<Option<VaultKeyring>, DomainError> {
        match self.key_store.get(VAULT_KEYRING).await? {
            Some(raw) => Ok(Some(self.crypto.keyring_from_bytes(&raw)?)),
            None => Ok(None),
        }
    }

    async fn local(&self, account: &TelegramAccount) -> Result<Option<(VaultLayout, VaultKeyring)>, DomainError> {
        let Some(raw) = self.state.get_value(LAYOUT_KEY).await? else {
            return Ok(None);
        };
        let (layout, user_id) = layout_from_json(&raw)?;
        if user_id != Some(account.user_id) {
            return Ok(None);
        }
        let Some(keyring) = self.stored_keyring().await? else {
            return Ok(None);
        };
        if keyring.vault_id != layout.vault_id {
            return Ok(None);
        }
        if self.removal_flag().await?.is_some() {
            return Ok(None);
        }
        Ok(Some((layout, keyring)))
    }

    async fn local_layout_id(&self) -> Result<Option<String>, DomainError> {
        match self.state.get_value(LAYOUT_KEY).await? {
            Some(raw) => Ok(Some(layout_from_json(&raw)?.0.vault_id)),
            None => Ok(None),
        }
    }

    async fn save_layout(&self, layout: &VaultLayout, account: &TelegramAccount) -> Result<(), DomainError> {
        self.state
            .set_value(LAYOUT_KEY, &layout_to_json(layout, account.user_id))
            .await?;
        let mut caches = self.caches.lock();
        caches.discovery = None;
        caches.context = None;
        Ok(())
    }

    async fn discover(&self, ports: &TelegramPorts, fresh: bool) -> Result<Discovery, DomainError> {
        if !fresh {
            if let Some(cached) = &self.caches.lock().discovery {
                if self.now_monotonic() - cached.at < DISCOVERY_TTL_SECONDS {
                    return Ok(cached.clone());
                }
            }
        }
        let mut candidates: Vec<(VaultLayout, VaultHeader)> = Vec::new();
        for layout in ports.transport.find_vaults().await? {
            let header = parse_header(ports.transport.read_header_text(&layout).await?.as_deref());
            // `created_at` is unauthenticated here; the parser already refused naive timestamps.
            if let Some(header) = header {
                if header.vault_id == layout.vault_id && header.layout == layout {
                    candidates.push((layout, header));
                }
            }
        }
        // Newest first; the sort is stable.
        candidates.sort_by(|a, b| b.1.created_at.cmp(&a.1.created_at));
        let stored = self.stored_keyring().await?;
        // A device that holds keys picks the vault whose header its keyring authenticates.
        let verified = candidates.iter().find(|(_, header)| {
            stored
                .as_ref()
                .map(|keyring| self.verify(keyring, header))
                .unwrap_or(false)
        });
        let chosen = verified.or_else(|| candidates.first()).cloned();
        let discovery = Discovery {
            layout: chosen.as_ref().map(|(layout, _)| layout.clone()),
            header: chosen.map(|(_, header)| header),
            others: (candidates.len() as i64 - 1).max(0),
            at: self.now_monotonic(),
            candidates,
        };
        self.caches.lock().discovery = Some(discovery.clone());
        Ok(discovery)
    }

    async fn find_layout(&self, ports: &TelegramPorts, vault_id: &str) -> Result<Option<VaultLayout>, DomainError> {
        Ok(ports
            .transport
            .find_vaults()
            .await?
            .into_iter()
            .find(|layout| layout.vault_id == vault_id))
    }

    /// The pinned header when MACed with this device's current epoch: older epochs are held by removed devices.
    async fn verified_header(
        &self,
        ports: &TelegramPorts,
        layout: &VaultLayout,
        keyring: &VaultKeyring,
    ) -> Result<Option<VaultHeader>, DomainError> {
        Ok(self
            .pinned_header(ports, layout, keyring)
            .await?
            .filter(|header| header.current_epoch == keyring.current_epoch))
    }

    /// The pinned header MACed with any epoch this device holds (callers decide which epochs they accept).
    async fn pinned_header(
        &self,
        ports: &TelegramPorts,
        layout: &VaultLayout,
        keyring: &VaultKeyring,
    ) -> Result<Option<VaultHeader>, DomainError> {
        let header = parse_header(ports.transport.read_header_text(layout).await?.as_deref());
        Ok(header.filter(|header| {
            header.vault_id == layout.vault_id && header.layout == *layout && self.verify(keyring, header)
        }))
    }

    /// `(vault found, header whose wrap a code must open)`: the current-epoch header when unlocked here.
    async fn recovery_header(&self) -> Result<(bool, Option<VaultHeader>), DomainError> {
        let Some(ports) = self.optional_ports()? else {
            return Ok((false, None));
        };
        let account = ports.account.status().await?;
        let Some(signed_in) = authorized_account(&account) else {
            return Ok((false, None));
        };
        if let Some((layout, keyring)) = self.local(&signed_in).await? {
            return Ok((true, self.verified_header(&ports, &layout, &keyring).await?));
        }
        let header = self.discover(&ports, false).await?.header;
        Ok((header.is_some(), header))
    }

    /// The candidate whose recovery wrap this code opens and whose MAC the unwrapped keyring verifies at its own
    /// current epoch; that, not the unauthenticated `created_at`, is what identifies the vault.
    fn unwrap_any(
        &self,
        discovery: &Discovery,
        code: &str,
    ) -> Result<(VaultLayout, VaultHeader, VaultKeyring), DomainError> {
        let mut failure = DomainError::recovery_code_invalid();
        let fallback: Vec<(VaultLayout, VaultHeader)> = match (&discovery.layout, &discovery.header) {
            (Some(layout), Some(header)) => vec![(layout.clone(), header.clone())],
            _ => Vec::new(),
        };
        let candidates = if discovery.candidates.is_empty() {
            &fallback
        } else {
            &discovery.candidates
        };
        for (layout, header) in candidates {
            let keyring = match self
                .crypto
                .unwrap_with_recovery(&header.recovery, code, &header.vault_id)
            {
                Ok(keyring) => keyring,
                Err(error) if is_unwrap_failure(&error) => {
                    failure = error;
                    continue;
                }
                Err(error) => return Err(error),
            };
            if header.current_epoch != keyring.current_epoch || !self.verify(&keyring, header) {
                failure = DomainError::integrity("vault_header");
                continue;
            }
            return Ok((layout.clone(), header.clone(), keyring));
        }
        Err(failure)
    }

    /// The `sync_state` mark the sync engine leaves when this device was removed; cleared by `install`.
    async fn removal_flag(&self) -> Result<Option<Map<String, Value>>, DomainError> {
        let Some(raw) = self.state.get_value(DEVICE_REMOVED).await? else {
            return Ok(None);
        };
        Ok(Some(match serde_json::from_str::<Value>(&raw) {
            Ok(Value::Object(flag)) => flag,
            _ => Map::new(),
        }))
    }

    async fn identity_removed(&self, identity: &DeviceIdentity) -> Result<bool, DomainError> {
        if let Some(flag) = self.removal_flag().await? {
            if flag.get("device_id").and_then(Value::as_str) == Some(identity.device_id.as_str()) {
                return Ok(true);
            }
        }
        if let Some(row) = self.devices.get(&identity.device_id).await? {
            if row.removed_at.is_some() {
                return Ok(true);
            }
        }
        let raw = self.state.get_value(REMOVED_DEVICES).await?;
        let removed = raw.and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
        Ok(match removed {
            Some(Value::Array(ids)) => ids.iter().any(|id| id.as_str() == Some(identity.device_id.as_str())),
            _ => false,
        })
    }

    async fn renew_identity(&self, previous: &DeviceIdentity) -> Result<DeviceIdentity, DomainError> {
        let identity = self.identities.renew(previous).await?;
        tracing::info!("This device was removed from the vault; it joins again with a new device identity");
        self.caches.lock().context = None;
        Ok(identity)
    }

    fn verify(&self, keyring: &VaultKeyring, header: &VaultHeader) -> bool {
        if !keyring.keys.contains_key(&header.current_epoch) {
            return false;
        }
        let scoped = VaultKeyring {
            vault_id: keyring.vault_id.clone(),
            current_epoch: header.current_epoch,
            keys: keyring.keys.clone(),
        };
        self.crypto
            .verify_header_mac(&scoped, &header.canonical_unsigned_bytes(), header.mac.as_deref())
    }

    fn sign(&self, header: VaultHeader, keyring: &VaultKeyring) -> Result<VaultHeader, DomainError> {
        let mut unsigned = header;
        unsigned.current_epoch = keyring.current_epoch;
        unsigned.mac = None;
        let mac = self.crypto.header_mac(keyring, &unsigned.canonical_unsigned_bytes())?;
        unsigned.mac = Some(mac);
        Ok(unsigned)
    }

    async fn remember_kit(&self, wrap: &RecoveryWrap) -> Result<(), DomainError> {
        for key in LEGACY_RECOVERY_KIT_KEYS {
            self.state.delete_value(key).await?;
        }
        self.state
            .set_value(
                RECOVERY_KIT_SAVED_KEY,
                if wrap.confirmed_at.is_some() { "1" } else { "0" },
            )
            .await
    }

    fn confirming(&self, wrap_nonce: Option<String>) -> impl Fn(VaultHeader) -> VaultHeader + Send + Sync {
        let confirmed_at: DateTime<Utc> = self.clock.now();
        move |mut header: VaultHeader| {
            let recovery = &header.recovery;
            if recovery.confirmed_at.is_some()
                || wrap_nonce
                    .as_ref()
                    .map(|nonce| *nonce != recovery.nonce)
                    .unwrap_or(false)
            {
                return header;
            }
            header.recovery.confirmed_at = Some(confirmed_at);
            header
        }
    }

    /// Vault-wide: the current header's wrap is confirmed. The local mirror answers when Telegram cannot.
    ///
    /// A pinned header of an older epoch (a rotation whose header never got published) wraps a keyring without the
    /// current key: its kit is stale and reported as not saved until a new kit is generated.
    async fn recovery_kit_state(
        &self,
        ports: &TelegramPorts,
        layout: &VaultLayout,
        keyring: &VaultKeyring,
    ) -> Result<CachedKit, DomainError> {
        if let Some(cached) = &self.caches.lock().kit {
            if cached.vault_id == layout.vault_id && self.now_monotonic() - cached.at < RECOVERY_KIT_RECHECK_SECONDS {
                return Ok(cached.clone());
            }
        }
        let header = match self.pinned_header(ports, layout, keyring).await {
            Ok(header) => header,
            Err(error) => {
                tracing::debug!("Vault header unavailable for the recovery kit state: {}", error.code);
                None
            }
        };
        if let Some(header) = &header {
            if header.current_epoch < keyring.current_epoch {
                let kit = CachedKit {
                    vault_id: layout.vault_id.clone(),
                    saved: false,
                    at: self.now_monotonic(),
                    stale: true,
                };
                self.caches.lock().kit = Some(kit.clone());
                return Ok(kit);
            }
        }
        match header {
            Some(header) if header.current_epoch == keyring.current_epoch => {
                let saved = self.mirror_kit(&header).await?;
                Ok(CachedKit {
                    vault_id: header.vault_id.clone(),
                    saved,
                    at: self.now_monotonic(),
                    stale: false,
                })
            }
            _ => {
                // Cached as well, so an unreachable or rate-limited Telegram is not asked again on every status call.
                let saved = self.state.get_value(RECOVERY_KIT_SAVED_KEY).await?.as_deref() == Some("1");
                let kit = CachedKit {
                    vault_id: layout.vault_id.clone(),
                    saved,
                    at: self.now_monotonic(),
                    stale: false,
                };
                self.caches.lock().kit = Some(kit.clone());
                Ok(kit)
            }
        }
    }

    /// Cache the header's recovery kit state and keep the local fallback flag in step with it.
    async fn mirror_kit(&self, header: &VaultHeader) -> Result<bool, DomainError> {
        let saved = header.recovery.confirmed_at.is_some();
        self.caches.lock().kit = Some(CachedKit {
            vault_id: header.vault_id.clone(),
            saved,
            at: self.now_monotonic(),
            stale: false,
        });
        let flag = if saved { "1" } else { "0" };
        if self.state.get_value(RECOVERY_KIT_SAVED_KEY).await?.as_deref() != Some(flag) {
            self.state.set_value(RECOVERY_KIT_SAVED_KEY, flag).await?;
        }
        Ok(saved)
    }

    async fn register_device(&self) -> Result<(), DomainError> {
        let identity = self.device_identity().await?;
        let existing = self.devices.get(&identity.device_id).await?;
        let now = self.clock.now();
        let mut device = Device::new(
            identity.device_id.clone(),
            existing
                .as_ref()
                .map(|row| row.name.clone())
                .unwrap_or_else(|| self.device.name.clone()),
            existing
                .as_ref()
                .map(|row| row.platform)
                .unwrap_or(self.device.platform),
            b64url_encode(&identity.public_key),
            existing.as_ref().map(|row| row.added_at).unwrap_or(now),
        );
        device.telegram_auth_hash = existing.as_ref().and_then(|row| row.telegram_auth_hash);
        device.last_seen_at = Some(now);
        device.removed_at = None;
        device.current = true;
        self.devices.save(&device).await
    }

    async fn changed(&self) -> Result<(), DomainError> {
        {
            let mut caches = self.caches.lock();
            caches.discovery = None;
            caches.context = None;
        }
        if let Some(preference) = &self.backend_preference {
            preference.prefer_telegram().await?;
        }
        if let Some(sync) = self.sync_signal() {
            let _ = sync.request_sync().await;
        }
        if let Some(listener) = &self.on_change {
            listener().await?;
        }
        Ok(())
    }
}

#[async_trait]
impl VaultSessionPort for VaultService {
    async fn status(&self) -> Result<VaultStatus, DomainError> {
        VaultService::status(self).await
    }

    async fn current(&self) -> Result<Option<VaultContext>, DomainError> {
        VaultService::current(self).await
    }

    async fn require(&self) -> Result<VaultContext, DomainError> {
        VaultService::require(self).await
    }

    async fn device_identity(&self) -> Result<DeviceIdentity, DomainError> {
        VaultService::device_identity(self).await
    }

    async fn install(&self, layout: &VaultLayout, keyring: &VaultKeyring) -> Result<VaultStatus, DomainError> {
        VaultService::install(self, layout, keyring).await
    }

    async fn update_keyring(&self, keyring: &VaultKeyring) -> Result<(), DomainError> {
        VaultService::update_keyring(self, keyring).await
    }

    async fn read_header(&self) -> Result<Option<VaultHeader>, DomainError> {
        VaultService::read_header(self).await
    }

    async fn update_header(&self, mutate: HeaderMutation<'_>) -> Result<VaultHeader, DomainError> {
        VaultService::update_header(self, mutate).await
    }

    fn as_recovery_kit_recorder(&self) -> Option<&dyn RecoveryKitRecorderPort> {
        Some(self)
    }
}

#[async_trait]
impl RecoveryKitRecorderPort for VaultService {
    async fn remember_recovery_kit(&self, wrap: &RecoveryWrap) -> Result<(), DomainError> {
        VaultService::remember_recovery_kit(self, wrap).await
    }
}

/// Best effort: older headers carry the keyring wrapped by older recovery codes, so they must not linger.
///
/// Scans the Sync channel from where this device's last cleanup stopped and deletes every header posted before
/// `current_message_id`; the current header and anything newer (another device's) are never touched.
async fn delete_superseded_headers(
    state: &Arc<dyn VaultStatePort>,
    transport: &Arc<dyn VaultTransportPort>,
    layout: &VaultLayout,
    current_message_id: i64,
) -> Result<(), DomainError> {
    let cursor_key = format!("{HEADER_CLEANUP_KEY_PREFIX}{}", layout.vault_id);
    let mut cursor = parse_count(state.get_value(&cursor_key).await?);
    let mut scanned_through = current_message_id - 1;
    let mut stale: Vec<i64> = Vec::new();
    let outcome: Result<(), DomainError> = async {
        let mut finished = false;
        for _ in 0..HEADER_SCAN_MAX_PAGES {
            let refs = transport.list_sync_messages(layout, cursor, HEADER_SCAN_PAGE).await?;
            stale.extend(
                refs.iter()
                    .filter(|item| item.kind == SyncMessageKind::Header && item.message_id < current_message_id)
                    .map(|item| item.message_id),
            );
            let last = refs.last().map(|item| item.message_id);
            if (refs.len() as i64) < HEADER_SCAN_PAGE || last.map(|id| id >= current_message_id).unwrap_or(true) {
                finished = true;
                break;
            }
            cursor = last.unwrap_or(cursor);
        }
        if !finished {
            scanned_through = cursor;
        }
        for chunk in stale.chunks(DELETE_CHUNK) {
            transport.delete_sync_messages(layout, chunk).await?;
        }
        Ok(())
    }
    .await;
    if let Err(error) = outcome {
        // The new header is already published; cleanup retries next time.
        tracing::warn!(
            "Could not delete {} superseded vault header(s): {}",
            stale.len(),
            error.code
        );
        return Ok(());
    }
    if !stale.is_empty() {
        tracing::info!("Deleted {} superseded vault header(s)", stale.len());
    }
    // The current header stays above the cursor, so the next update finds and deletes it.
    state.set_value(&cursor_key, &scanned_through.to_string()).await
}

fn mark_creation_step(
    creation: &Mutex<Option<VaultCreationProgress>>,
    step: VaultCreationStep,
    state: VaultCreationState,
) {
    let mut guard = creation.lock();
    if let Some(progress) = guard.as_ref() {
        *guard = Some(progress.mark(step, state));
    }
}

/// `on_channel` of `create_vault`: that channel is done, the next step starts.
fn channel_ready(creation: &Mutex<Option<VaultCreationProgress>>, role: VaultChannelRole) {
    let step = match role {
        VaultChannelRole::Files => VaultCreationStep::Files,
        VaultChannelRole::Sync => VaultCreationStep::Sync,
        VaultChannelRole::Inbox => VaultCreationStep::Inbox,
    };
    mark_creation_step(creation, step, VaultCreationState::Done);
    let order = VaultCreationStep::ALL;
    if let Some(index) = order.iter().position(|candidate| *candidate == step) {
        if let Some(following) = order.get(index + 1) {
            mark_creation_step(creation, *following, VaultCreationState::Running);
        }
    }
}

fn authorized_account(status: &AccountStatus) -> Option<TelegramAccount> {
    if status.authorized() {
        status.account.clone()
    } else {
        None
    }
}

fn authorized(status: &AccountStatus) -> Result<TelegramAccount, DomainError> {
    authorized_account(status).ok_or_else(|| {
        DomainError::telegram_account(
            TELEGRAM_NOT_AUTHORIZED,
            "This device is not signed in to Telegram",
            None,
        )
    })
}

fn is_unwrap_failure(error: &DomainError) -> bool {
    matches!(
        error.code.as_str(),
        RECOVERY_CODE_INVALID | INTEGRITY_FAILED | VALIDATION_FAILED
    )
}

pub fn merge_keyrings(first: &VaultKeyring, second: &VaultKeyring) -> Result<VaultKeyring, DomainError> {
    for (epoch, key) in &first.keys {
        if let Some(other) = second.keys.get(epoch) {
            if other != key {
                return Err(DomainError::integrity("vault_keyring"));
            }
        }
    }
    let mut keys = first.keys.clone();
    keys.extend(second.keys.iter().map(|(epoch, key)| (*epoch, key.clone())));
    Ok(VaultKeyring {
        vault_id: first.vault_id.clone(),
        current_epoch: first.current_epoch.max(second.current_epoch),
        keys,
    })
}

fn parse_header(text: Option<&str>) -> Option<VaultHeader> {
    VaultHeader::from_json(text?).ok()
}

/// `int(value or 0)`; unreadable values count as 0.
fn parse_count(raw: Option<String>) -> i64 {
    raw.and_then(|value| value.trim().parse::<i64>().ok()).unwrap_or(0)
}

pub fn layout_to_json(layout: &VaultLayout, user_id: i64) -> String {
    let mut payload = Map::new();
    payload.insert("vault_id".to_string(), Value::from(layout.vault_id.clone()));
    payload.insert("files".to_string(), Value::from(layout.files_channel_id));
    payload.insert("sync".to_string(), Value::from(layout.sync_channel_id));
    payload.insert("inbox".to_string(), Value::from(layout.inbox_channel_id));
    payload.insert("account_user_id".to_string(), Value::from(user_id));
    // Compact JSON with sorted keys (`,`/`:` separators, ASCII escapes on).
    let options = JsonDumpOptions {
        ensure_ascii: true,
        ..JsonDumpOptions::CANONICAL
    };
    json_dumps(&Value::Object(payload), &options)
}

pub fn layout_from_json(raw: &str) -> Result<(VaultLayout, Option<i64>), DomainError> {
    let invalid = || DomainError::validation_failed("Stored vault layout is invalid", None);
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(raw) else {
        return Err(invalid());
    };
    let vault_id = match data.get("vault_id").ok_or_else(invalid)? {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let layout = VaultLayout {
        vault_id,
        files_channel_id: int_field(data.get("files")).ok_or_else(invalid)?,
        sync_channel_id: int_field(data.get("sync")).ok_or_else(invalid)?,
        inbox_channel_id: int_field(data.get("inbox")).ok_or_else(invalid)?,
    };
    let user_id = match data.get("account_user_id") {
        None | Some(Value::Null) => None,
        value => Some(int_field(value).ok_or_else(invalid)?),
    };
    Ok((layout, user_id))
}

/// Integer of the JSON values a layout may hold (floats truncate, booleans are 0/1, strings parse).
fn int_field(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        Value::Bool(flag) => Some(i64::from(*flag)),
        _ => None,
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter().zip(right).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// 16 hex characters from the OS CSPRNG (the random bytes of a v4 UUID).
fn token_hex8() -> String {
    let uuid = uuid::Uuid::new_v4();
    let bytes = uuid.as_bytes();
    // Bytes 6 and 8 carry the version and variant bits; skip them.
    let random: Vec<u8> = bytes[0..6].iter().chain(&bytes[9..11]).copied().collect();
    hex::encode(random)
}

#[cfg(test)]
pub(crate) mod tests_support {
    //! In-memory fakes shared by the tests of `vault`, `spaces`, `inbox`, `trash` and `telegram_import`.

    use std::collections::{BTreeMap, HashMap};
    use std::path::{Path, PathBuf};

    use chrono::{Duration, TimeZone};

    use super::*;
    use crate::inbox::{InboxItemStorePort, IngestionPort};
    use crate::ingestion::UploadedAssetFile;
    use crate::upload::UploadAssetResult;
    use bento_domain::account::{AcceptedLogin, LoginStep, TelegramAuthorization};
    use bento_domain::jobs::{Job, JobStatus, JobType};
    use bento_domain::security::SealPurpose;
    use bento_domain::sync::SyncMessageRef;
    use bento_domain::telegram::{InboxItem, TelegramChat, TelegramMediaItem, TelegramMediaKind};
    use bento_ports::inbox::{InboxRecord, InboxState};
    use bento_ports::jobs::{ClaimOptions, EnqueueOptions, JobQueuePort};
    use bento_ports::telegram::TelegramChatsPort;

    pub const USER_ID: i64 = 777_000_001;
    const CROCKFORD: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

    fn not_supported() -> DomainError {
        DomainError::simple("not_supported", "Not supported by the test fake")
    }

    fn random_bytes(len: usize) -> Vec<u8> {
        let mut out = Vec::new();
        while out.len() < len {
            out.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
        }
        out.truncate(len);
        out
    }

    pub fn start() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, 1, 9, 0, 0).unwrap()
    }

    pub struct TickingClock {
        current: Mutex<DateTime<Utc>>,
    }

    impl Default for TickingClock {
        fn default() -> Self {
            Self {
                current: Mutex::new(start()),
            }
        }
    }

    impl TickingClock {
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

    /// Deterministic stand-in for the real AEAD crypto: MAC = SHA-256(key || bytes), wraps carry a code check.
    #[derive(Default)]
    pub struct FakeCrypto;

    impl FakeCrypto {
        fn keyring_json(keyring: &VaultKeyring) -> Value {
            let keys: Map<String, Value> = keyring
                .keys
                .iter()
                .map(|(epoch, key)| (epoch.to_string(), Value::from(hex::encode(key))))
                .collect();
            serde_json::json!({"vault_id": keyring.vault_id, "current_epoch": keyring.current_epoch, "keys": keys})
        }

        fn keyring_from_json(value: &Value) -> Result<VaultKeyring, DomainError> {
            let invalid = || DomainError::validation_failed("Invalid keyring", None);
            let mut keys = BTreeMap::new();
            for (epoch, key) in value["keys"].as_object().ok_or_else(invalid)? {
                keys.insert(
                    epoch.parse::<i64>().map_err(|_| invalid())?,
                    hex::decode(key.as_str().ok_or_else(invalid)?).map_err(|_| invalid())?,
                );
            }
            Ok(VaultKeyring {
                vault_id: value["vault_id"].as_str().ok_or_else(invalid)?.to_string(),
                current_epoch: value["current_epoch"].as_i64().ok_or_else(invalid)?,
                keys,
            })
        }

        fn code_check(code: &str, nonce: &str) -> String {
            hex::encode(Sha256::digest(format!("{code}:{nonce}").as_bytes()))
        }
    }

    impl VaultCryptoPort for FakeCrypto {
        fn generate_keyring(&self, vault_id: &str) -> Result<VaultKeyring, DomainError> {
            Ok(VaultKeyring {
                vault_id: vault_id.to_string(),
                current_epoch: 1,
                keys: BTreeMap::from([(1, random_bytes(32))]),
            })
        }

        fn rotate_keyring(&self, keyring: &VaultKeyring) -> Result<VaultKeyring, DomainError> {
            let mut keys = keyring.keys.clone();
            let epoch = keyring.current_epoch + 1;
            keys.insert(epoch, random_bytes(32));
            Ok(VaultKeyring {
                vault_id: keyring.vault_id.clone(),
                current_epoch: epoch,
                keys,
            })
        }

        fn keyring_to_bytes(&self, keyring: &VaultKeyring) -> Result<Vec<u8>, DomainError> {
            Ok(Self::keyring_json(keyring).to_string().into_bytes())
        }

        fn keyring_from_bytes(&self, payload: &[u8]) -> Result<VaultKeyring, DomainError> {
            let value: Value =
                serde_json::from_slice(payload).map_err(|_| DomainError::validation_failed("Invalid keyring", None))?;
            Self::keyring_from_json(&value)
        }

        fn seal(&self, _: &VaultKeyring, _: SealPurpose, _: &[u8], _: &[u8]) -> Result<Vec<u8>, DomainError> {
            Err(not_supported())
        }

        fn open(&self, _: &VaultKeyring, _: SealPurpose, _: &[u8], _: &[u8]) -> Result<Vec<u8>, DomainError> {
            Err(not_supported())
        }

        fn seal_json(&self, _: &VaultKeyring, _: SealPurpose, _: &Value, _: &[u8]) -> Result<Vec<u8>, DomainError> {
            Err(not_supported())
        }

        fn open_json(
            &self,
            _: &VaultKeyring,
            _: SealPurpose,
            _: &[u8],
            _: &[u8],
            _: Option<i64>,
        ) -> Result<Value, DomainError> {
            Err(not_supported())
        }

        fn header_mac(&self, keyring: &VaultKeyring, canonical_unsigned: &[u8]) -> Result<String, DomainError> {
            let key = keyring.key(None)?;
            let mut hasher = Sha256::new();
            hasher.update(key);
            hasher.update(canonical_unsigned);
            Ok(hex::encode(hasher.finalize()))
        }

        fn verify_header_mac(&self, keyring: &VaultKeyring, canonical_unsigned: &[u8], mac: Option<&str>) -> bool {
            match (mac, self.header_mac(keyring, canonical_unsigned)) {
                (Some(mac), Ok(expected)) => constant_time_eq(mac.as_bytes(), expected.as_bytes()),
                _ => false,
            }
        }

        fn generate_recovery_code(&self) -> String {
            let chars: Vec<char> = random_bytes(36)
                .iter()
                .map(|byte| CROCKFORD[(*byte as usize) % 32] as char)
                .collect();
            chars
                .chunks(4)
                .map(|group| group.iter().collect::<String>())
                .collect::<Vec<_>>()
                .join("-")
        }

        fn normalize_recovery_code(&self, code: &str) -> Result<String, DomainError> {
            let compact: String = code
                .chars()
                .filter(|c| !c.is_whitespace() && *c != '-')
                .map(|c| match c.to_ascii_uppercase() {
                    'O' => '0',
                    'I' | 'L' => '1',
                    other => other,
                })
                .collect();
            if compact.len() != 36 || !compact.bytes().all(|b| CROCKFORD.contains(&b)) {
                return Err(DomainError::recovery_code_invalid());
            }
            let chars: Vec<char> = compact.chars().collect();
            Ok(chars
                .chunks(4)
                .map(|group| group.iter().collect::<String>())
                .collect::<Vec<_>>()
                .join("-"))
        }

        fn wrap_for_recovery(&self, keyring: &VaultKeyring, recovery_code: &str) -> Result<RecoveryWrap, DomainError> {
            let code = self.normalize_recovery_code(recovery_code)?;
            let nonce = hex::encode(random_bytes(12));
            let payload =
                serde_json::json!({"check": Self::code_check(&code, &nonce), "keyring": Self::keyring_json(keyring)});
            Ok(RecoveryWrap {
                alg: "fake-v1".to_string(),
                nonce,
                wrapped_keyring: hex::encode(payload.to_string()),
                confirmed_at: None,
            })
        }

        fn unwrap_with_recovery(
            &self,
            wrap: &RecoveryWrap,
            recovery_code: &str,
            vault_id: &str,
        ) -> Result<VaultKeyring, DomainError> {
            let code = self.normalize_recovery_code(recovery_code)?;
            let raw = hex::decode(&wrap.wrapped_keyring).map_err(|_| DomainError::integrity("recovery_wrap"))?;
            let payload: Value = serde_json::from_slice(&raw).map_err(|_| DomainError::integrity("recovery_wrap"))?;
            if payload["check"].as_str() != Some(Self::code_check(&code, &wrap.nonce).as_str()) {
                return Err(DomainError::recovery_code_invalid());
            }
            let keyring = Self::keyring_from_json(&payload["keyring"])?;
            if keyring.vault_id != vault_id {
                return Err(DomainError::integrity("recovery_wrap"));
            }
            Ok(keyring)
        }

        fn generate_device_identity(&self) -> DeviceIdentity {
            DeviceIdentity {
                device_id: format!("dev_{}", hex::encode(random_bytes(8))),
                private_key: random_bytes(32),
                public_key: random_bytes(32),
            }
        }

        fn device_identity_to_bytes(&self, identity: &DeviceIdentity) -> Result<Vec<u8>, DomainError> {
            Ok(serde_json::json!({
                "device_id": identity.device_id,
                "private_key": hex::encode(&identity.private_key),
                "public_key": hex::encode(&identity.public_key),
            })
            .to_string()
            .into_bytes())
        }

        fn device_identity_from_bytes(&self, payload: &[u8]) -> Result<DeviceIdentity, DomainError> {
            let invalid = || DomainError::validation_failed("Invalid device identity", None);
            let value: Value = serde_json::from_slice(payload).map_err(|_| invalid())?;
            Ok(DeviceIdentity {
                device_id: value["device_id"].as_str().ok_or_else(invalid)?.to_string(),
                private_key: hex::decode(value["private_key"].as_str().ok_or_else(invalid)?).map_err(|_| invalid())?,
                public_key: hex::decode(value["public_key"].as_str().ok_or_else(invalid)?).map_err(|_| invalid())?,
            })
        }

        fn seal_for_device(&self, _: &[u8], _: &[u8], _: &[u8]) -> Result<Vec<u8>, DomainError> {
            Err(not_supported())
        }

        fn open_sealed(&self, _: &DeviceIdentity, _: &[u8], _: &[u8]) -> Result<Vec<u8>, DomainError> {
            Err(not_supported())
        }

        fn grant_auth(&self, _: &DeviceIdentity, _: &[u8], _: &[u8]) -> Result<String, DomainError> {
            Err(not_supported())
        }

        fn verify_grant_auth(&self, _: &DeviceIdentity, _: &[u8], _: &[u8], _: &str) -> bool {
            false
        }
    }

    #[derive(Default)]
    pub struct MemoryKeyStore {
        values: Mutex<HashMap<String, Vec<u8>>>,
    }

    #[async_trait]
    impl KeyStorePort for MemoryKeyStore {
        async fn get(&self, name: &str) -> Result<Option<Vec<u8>>, DomainError> {
            Ok(self.values.lock().get(name).cloned())
        }

        async fn put(&self, name: &str, value: &[u8]) -> Result<(), DomainError> {
            self.values.lock().insert(name.to_string(), value.to_vec());
            Ok(())
        }

        async fn delete(&self, name: &str) -> Result<(), DomainError> {
            self.values.lock().remove(name);
            Ok(())
        }
    }

    #[derive(Default)]
    pub struct MemoryState {
        values: Mutex<HashMap<String, String>>,
    }

    #[async_trait]
    impl VaultStatePort for MemoryState {
        async fn get_value(&self, key: &str) -> Result<Option<String>, DomainError> {
            Ok(self.values.lock().get(key).cloned())
        }

        async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError> {
            self.values.lock().insert(key.to_string(), value.to_string());
            Ok(())
        }

        async fn delete_value(&self, key: &str) -> Result<(), DomainError> {
            self.values.lock().remove(key);
            Ok(())
        }
    }

    #[derive(Default)]
    pub struct MemoryDevices {
        rows: Mutex<BTreeMap<String, Device>>,
    }

    #[async_trait]
    impl DeviceRepositoryPort for MemoryDevices {
        async fn list(&self, include_removed: bool) -> Result<Vec<Device>, DomainError> {
            Ok(self
                .rows
                .lock()
                .values()
                .filter(|row| include_removed || row.removed_at.is_none())
                .cloned()
                .collect())
        }

        async fn get(&self, device_id: &str) -> Result<Option<Device>, DomainError> {
            Ok(self.rows.lock().get(device_id).cloned())
        }

        async fn save(&self, device: &Device) -> Result<(), DomainError> {
            self.rows.lock().insert(device.id.clone(), device.clone());
            Ok(())
        }
    }

    pub struct FixedUsage;

    #[async_trait]
    impl VaultUsagePort for FixedUsage {
        async fn usage(&self) -> Result<VaultUsage, DomainError> {
            Ok(VaultUsage { files: 3, bytes: 30 })
        }
    }

    #[derive(Clone)]
    struct Message {
        text: Option<String>,
        kind: Option<SyncMessageKind>,
        inbox: Option<InboxItem>,
        date: DateTime<Utc>,
    }

    #[derive(Default)]
    struct Channel {
        messages: BTreeMap<i64, Message>,
        pinned: Option<i64>,
    }

    #[derive(Default)]
    struct CloudState {
        channels: HashMap<i64, Channel>,
        vaults: Vec<VaultLayout>,
        next_channel: i64,
        next_message: i64,
    }

    /// One fake Telegram account shared by every test device.
    #[derive(Clone, Default)]
    pub struct Cloud {
        state: Arc<Mutex<CloudState>>,
    }

    impl Cloud {
        pub fn new() -> Self {
            let cloud = Self::default();
            cloud.state.lock().next_channel = 1_000;
            cloud
        }

        fn post(&self, channel_id: i64, message: Message) -> i64 {
            let mut state = self.state.lock();
            state.next_message += 1;
            let id = state.next_message;
            state
                .channels
                .entry(channel_id)
                .or_default()
                .messages
                .insert(id, message);
            id
        }

        pub fn post_inbox(
            &self,
            inbox_id: i64,
            filename: &str,
            mime_type: &str,
            date: DateTime<Utc>,
            reactions: &[&str],
        ) -> i64 {
            let id = self.state.lock().next_message + 1;
            self.post(
                inbox_id,
                Message {
                    text: None,
                    kind: None,
                    date,
                    inbox: Some(InboxItem {
                        message_id: id,
                        kind: TelegramMediaKind::Document,
                        filename: filename.to_string(),
                        mime_type: mime_type.to_string(),
                        size_bytes: Some(10),
                        date,
                        reactions: reactions.iter().map(|r| r.to_string()).collect(),
                    }),
                },
            )
        }

        pub fn reactions(&self, channel_id: i64, message_id: i64) -> Vec<String> {
            let state = self.state.lock();
            state.channels[&channel_id].messages[&message_id]
                .inbox
                .as_ref()
                .map(|item| item.reactions.clone())
                .unwrap_or_default()
        }

        pub fn has_inbox_message(&self, channel_id: i64, message_id: i64) -> bool {
            self.state
                .lock()
                .channels
                .get(&channel_id)
                .map(|c| c.messages.contains_key(&message_id))
                .unwrap_or(false)
        }

        pub fn pinned_text(&self, channel_id: i64) -> Option<String> {
            let state = self.state.lock();
            let channel = state.channels.get(&channel_id)?;
            channel.messages.get(&channel.pinned?)?.text.clone()
        }

        pub fn header_count(&self, channel_id: i64) -> usize {
            let state = self.state.lock();
            state
                .channels
                .get(&channel_id)
                .map(|c| {
                    c.messages
                        .values()
                        .filter(|m| m.kind == Some(SyncMessageKind::Header))
                        .count()
                })
                .unwrap_or(0)
        }
    }

    #[derive(Clone)]
    pub struct FakeTransport {
        cloud: Cloud,
        pub fail_publish: Arc<Mutex<bool>>,
    }

    #[async_trait]
    impl VaultTransportPort for FakeTransport {
        async fn find_vaults(&self) -> Result<Vec<VaultLayout>, DomainError> {
            Ok(self.cloud.state.lock().vaults.clone())
        }

        async fn create_vault(
            &self,
            vault_id: &str,
            on_channel: Option<OnChannel>,
        ) -> Result<VaultLayout, DomainError> {
            let layout = {
                let mut state = self.cloud.state.lock();
                if let Some(existing) = state.vaults.iter().find(|layout| layout.vault_id == vault_id) {
                    existing.clone()
                } else {
                    let base = state.next_channel;
                    state.next_channel += 3;
                    let layout = VaultLayout {
                        vault_id: vault_id.to_string(),
                        files_channel_id: base,
                        sync_channel_id: base + 1,
                        inbox_channel_id: base + 2,
                    };
                    for id in [base, base + 1, base + 2] {
                        state.channels.entry(id).or_default();
                    }
                    state.vaults.push(layout.clone());
                    layout
                }
            };
            if let Some(callback) = on_channel {
                for role in VaultChannelRole::ALL {
                    callback(*role);
                }
            }
            Ok(layout)
        }

        async fn read_header_text(&self, layout: &VaultLayout) -> Result<Option<String>, DomainError> {
            Ok(self.cloud.pinned_text(layout.sync_channel_id))
        }

        async fn publish_header_text(&self, layout: &VaultLayout, text: &str) -> Result<i64, DomainError> {
            if *self.fail_publish.lock() {
                return Err(DomainError::simple("power_cut", "power cut"));
            }
            let id = self.cloud.post(
                layout.sync_channel_id,
                Message {
                    text: Some(text.to_string()),
                    kind: Some(SyncMessageKind::Header),
                    inbox: None,
                    date: start(),
                },
            );
            self.cloud
                .state
                .lock()
                .channels
                .entry(layout.sync_channel_id)
                .or_default()
                .pinned = Some(id);
            Ok(id)
        }

        async fn post_sync_document(
            &self,
            _: &VaultLayout,
            _: SyncMessageKind,
            _: &[u8],
        ) -> Result<SyncMessageRef, DomainError> {
            Err(not_supported())
        }

        async fn post_sync_text(
            &self,
            _: &VaultLayout,
            _: SyncMessageKind,
            _: &str,
        ) -> Result<SyncMessageRef, DomainError> {
            Err(not_supported())
        }

        async fn list_sync_messages(
            &self,
            layout: &VaultLayout,
            after_message_id: i64,
            limit: i64,
        ) -> Result<Vec<SyncMessageRef>, DomainError> {
            let state = self.cloud.state.lock();
            let Some(channel) = state.channels.get(&layout.sync_channel_id) else {
                return Ok(Vec::new());
            };
            Ok(channel
                .messages
                .range(after_message_id + 1..)
                .filter_map(|(id, message)| {
                    Some(SyncMessageRef {
                        message_id: *id,
                        kind: message.kind?,
                        filename: String::new(),
                        size_bytes: 0,
                        created_at: message.date,
                        text: message.text.clone(),
                        edited: false,
                    })
                })
                .take(limit as usize)
                .collect())
        }

        async fn download_sync_document(
            &self,
            _: &VaultLayout,
            _: i64,
            _: Option<i64>,
        ) -> Result<Vec<u8>, DomainError> {
            Err(not_supported())
        }

        async fn delete_sync_messages(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
            let mut state = self.cloud.state.lock();
            if let Some(channel) = state.channels.get_mut(&layout.sync_channel_id) {
                for id in message_ids {
                    channel.messages.remove(id);
                }
            }
            Ok(())
        }

        async fn wait_for_activity(&self, _: &VaultLayout, _: f64) -> Result<bool, DomainError> {
            Ok(false)
        }

        async fn list_inbox(
            &self,
            layout: &VaultLayout,
            after_message_id: i64,
            limit: i64,
        ) -> Result<Vec<InboxItem>, DomainError> {
            let state = self.cloud.state.lock();
            let Some(channel) = state.channels.get(&layout.inbox_channel_id) else {
                return Ok(Vec::new());
            };
            Ok(channel
                .messages
                .range(after_message_id + 1..)
                .filter_map(|(_, message)| message.inbox.clone())
                .take(limit as usize)
                .collect())
        }

        async fn download_inbox_item(
            &self,
            _: &VaultLayout,
            _: i64,
            destination: &Path,
        ) -> Result<PathBuf, DomainError> {
            tokio::fs::write(destination, b"inbox bytes")
                .await
                .map_err(|_| DomainError::storage_unavailable("fs"))?;
            Ok(destination.to_path_buf())
        }

        async fn react_inbox_item(
            &self,
            layout: &VaultLayout,
            message_id: i64,
            emoji: &str,
        ) -> Result<(), DomainError> {
            let mut state = self.cloud.state.lock();
            let item = state
                .channels
                .get_mut(&layout.inbox_channel_id)
                .and_then(|c| c.messages.get_mut(&message_id))
                .and_then(|m| m.inbox.as_mut());
            if let Some(item) = item {
                item.reactions = vec![emoji.to_string()];
            }
            Ok(())
        }

        async fn delete_inbox_items(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
            let mut state = self.cloud.state.lock();
            if let Some(channel) = state.channels.get_mut(&layout.inbox_channel_id) {
                for id in message_ids {
                    channel.messages.remove(id);
                }
            }
            Ok(())
        }
    }

    #[derive(Default)]
    pub struct FakeAccount {
        signed_in: Mutex<bool>,
        user_id: Mutex<Option<i64>>,
        pub status_calls: Mutex<usize>,
    }

    impl FakeAccount {
        pub fn sign_in(&self) {
            *self.signed_in.lock() = true;
        }
    }

    #[async_trait]
    impl TelegramAccountPort for FakeAccount {
        async fn status(&self) -> Result<AccountStatus, DomainError> {
            *self.status_calls.lock() += 1;
            if !*self.signed_in.lock() {
                return Ok(AccountStatus::new(LoginStep::SignedOut));
            }
            let mut status = AccountStatus::new(LoginStep::Authorized);
            status.account = Some(TelegramAccount::new(self.user_id.lock().unwrap_or(USER_ID), "Ana"));
            Ok(status)
        }
        async fn start_qr_login(&self) -> Result<AccountStatus, DomainError> {
            Err(not_supported())
        }
        async fn poll_login(&self) -> Result<AccountStatus, DomainError> {
            self.status().await
        }
        async fn start_phone_login(&self, _: &str) -> Result<AccountStatus, DomainError> {
            Err(not_supported())
        }
        async fn submit_code(&self, _: &str) -> Result<AccountStatus, DomainError> {
            Err(not_supported())
        }
        async fn submit_password(&self, _: &str) -> Result<AccountStatus, DomainError> {
            Err(not_supported())
        }
        async fn accept_login_token(&self, _: &[u8]) -> Result<AcceptedLogin, DomainError> {
            Err(not_supported())
        }
        async fn list_authorizations(&self) -> Result<Vec<TelegramAuthorization>, DomainError> {
            Ok(Vec::new())
        }
        async fn terminate_authorization(&self, _: i64) -> Result<(), DomainError> {
            Ok(())
        }
        async fn log_out(&self) -> Result<(), DomainError> {
            *self.signed_in.lock() = false;
            Ok(())
        }
        async fn avatar_jpeg(&self) -> Result<Option<Vec<u8>>, DomainError> {
            Ok(None)
        }
    }

    pub struct TestDevice {
        pub vault: Arc<VaultService>,
        pub transport: Arc<FakeTransport>,
        pub account: Arc<FakeAccount>,
        pub state: Arc<MemoryState>,
        pub devices: Arc<MemoryDevices>,
        pub key_store: Arc<MemoryKeyStore>,
        pub clock: Arc<TickingClock>,
        pub crypto: Arc<FakeCrypto>,
    }

    pub fn make_device_with(cloud: &Cloud, name: &str, telegram: Option<TelegramResolver>) -> TestDevice {
        let transport = Arc::new(FakeTransport {
            cloud: cloud.clone(),
            fail_publish: Arc::new(Mutex::new(false)),
        });
        let account = Arc::new(FakeAccount::default());
        let state = Arc::new(MemoryState::default());
        let devices = Arc::new(MemoryDevices::default());
        let key_store = Arc::new(MemoryKeyStore::default());
        let clock = Arc::new(TickingClock::default());
        let crypto = Arc::new(FakeCrypto);
        let resolver: TelegramResolver = telegram.unwrap_or_else(|| {
            let ports = TelegramPorts {
                account: account.clone(),
                transport: transport.clone(),
            };
            Arc::new(move || Ok(Some(ports.clone())))
        });
        let vault = Arc::new(VaultService::new(
            resolver,
            crypto.clone(),
            key_store.clone(),
            state.clone(),
            devices.clone(),
            Arc::new(FixedUsage),
            DeviceDescription {
                name: format!("{name} · Linux"),
                platform: DevicePlatform::Linux,
            },
            clock.clone(),
            VaultServiceOptions::default(),
        ));
        TestDevice {
            vault,
            transport,
            account,
            state,
            devices,
            key_store,
            clock,
            crypto,
        }
    }

    pub fn make_device(cloud: &Cloud, name: &str) -> TestDevice {
        make_device_with(cloud, name, None)
    }

    pub async fn ready_device(cloud: &Cloud, name: &str) -> TestDevice {
        let device = make_device(cloud, name);
        device.account.sign_in();
        device.vault.create().await.unwrap();
        device
    }

    #[derive(Default)]
    pub struct MemoryJobs {
        jobs: Mutex<Vec<Job>>,
    }

    impl MemoryJobs {
        pub fn make_job(&self, job_type: JobType, payload: Map<String, Value>) -> Job {
            let id = format!("job_{}", self.jobs.lock().len() + 1);
            Job::new(id, job_type, JobStatus::Queued, 0, payload, 0, 3, start(), start()).unwrap()
        }

        pub fn jobs(&self) -> Vec<Job> {
            self.jobs.lock().clone()
        }

        pub fn enqueued(&self) -> Vec<(JobType, Map<String, Value>)> {
            self.jobs
                .lock()
                .iter()
                .map(|job| (job.type_, job.payload.clone()))
                .collect()
        }
    }

    #[async_trait]
    impl JobQueuePort for MemoryJobs {
        async fn enqueue(
            &self,
            r#type: JobType,
            priority: i64,
            payload: Map<String, Value>,
            options: EnqueueOptions,
        ) -> Result<Job, DomainError> {
            let mut job = self.make_job(r#type, payload);
            job.priority = priority;
            job.max_attempts = options.max_attempts;
            job.asset_id = options.asset_id;
            self.jobs.lock().push(job.clone());
            Ok(job)
        }
        async fn get(&self, job_id: &str) -> Result<Option<Job>, DomainError> {
            Ok(self.jobs.lock().iter().find(|job| job.id == job_id).cloned())
        }
        async fn save(&self, job: &Job) -> Result<(), DomainError> {
            let mut jobs = self.jobs.lock();
            if let Some(slot) = jobs.iter_mut().find(|existing| existing.id == job.id) {
                *slot = job.clone();
            }
            Ok(())
        }
        async fn list(&self, _: Option<&str>, limit: i64) -> Result<(Vec<Job>, Option<String>), DomainError> {
            Ok((self.jobs.lock().iter().take(limit as usize).cloned().collect(), None))
        }
        async fn claim_next(&self, _: &str, _: ClaimOptions) -> Result<Option<Job>, DomainError> {
            Ok(None)
        }
        async fn release_abandoned(&self, _: &str) -> Result<Vec<Job>, DomainError> {
            Ok(Vec::new())
        }
    }

    #[derive(Default)]
    pub struct MemoryInboxItems {
        records: Mutex<BTreeMap<i64, InboxRecord>>,
    }

    #[async_trait]
    impl InboxItemStorePort for MemoryInboxItems {
        async fn get(&self, message_id: i64) -> Result<Option<InboxRecord>, DomainError> {
            Ok(self.records.lock().get(&message_id).cloned())
        }
        async fn save(&self, record: &InboxRecord) -> Result<(), DomainError> {
            self.records.lock().insert(record.message_id, record.clone());
            Ok(())
        }
        async fn in_state(
            &self,
            state: InboxState,
            updated_before: Option<DateTime<Utc>>,
            limit: i64,
        ) -> Result<Vec<InboxRecord>, DomainError> {
            Ok(self
                .records
                .lock()
                .values()
                .filter(|r| r.state == state && updated_before.map(|before| r.updated_at < before).unwrap_or(true))
                .take(limit as usize)
                .cloned()
                .collect())
        }
    }

    /// Ingestion that refuses every file with one error code.
    pub struct FailingIngestion {
        code: String,
    }

    impl FailingIngestion {
        pub fn new(code: &str) -> Self {
            Self { code: code.to_string() }
        }
    }

    #[async_trait]
    impl IngestionPort for FailingIngestion {
        async fn upload_file(&self, _file: UploadedAssetFile) -> Result<UploadAssetResult, DomainError> {
            Err(DomainError::simple(self.code.clone(), "refused"))
        }
    }

    /// A chat whose media are message ids `1..=count`, listed newest first like Telegram.
    pub struct FakeChats {
        chat_id: i64,
        count: i64,
    }

    impl FakeChats {
        pub fn with_media(chat_id: i64, count: i64) -> Self {
            Self { chat_id, count }
        }
    }

    #[async_trait]
    impl TelegramChatsPort for FakeChats {
        async fn list_chats(&self, _: Option<&str>, _: i64) -> Result<Vec<TelegramChat>, DomainError> {
            Ok(Vec::new())
        }
        async fn send_file(
            &self,
            chat_id: i64,
            _: &Path,
            file: &bento_domain::telegram::OutgoingFile,
            _: Option<&str>,
            _: Option<bento_ports::telegram::SendProgress>,
        ) -> Result<bento_domain::telegram::TelegramFileCopy, DomainError> {
            Ok(bento_domain::telegram::TelegramFileCopy {
                chat_id,
                message_id: 1,
                filename: file.filename.clone(),
                size_bytes: 0,
            })
        }
        async fn resend_file(
            &self,
            _: i64,
            _: &bento_domain::telegram::TelegramFileCopy,
            _: Option<&str>,
        ) -> Result<Option<bento_domain::telegram::TelegramFileCopy>, DomainError> {
            Ok(None)
        }
        async fn list_media(
            &self,
            chat_id: i64,
            before_message_id: Option<i64>,
            limit: i64,
            _kind: &str,
        ) -> Result<Vec<TelegramMediaItem>, DomainError> {
            if chat_id != self.chat_id {
                return Ok(Vec::new());
            }
            let top = before_message_id
                .map(|before| before - 1)
                .unwrap_or(self.count)
                .min(self.count);
            Ok((1..=top)
                .rev()
                .take(limit as usize)
                .map(|message_id| TelegramMediaItem {
                    chat_id,
                    message_id,
                    kind: TelegramMediaKind::Photo,
                    filename: format!("photo-{message_id}.jpg"),
                    mime_type: "image/jpeg".to_string(),
                    size_bytes: Some(10),
                    date: start(),
                })
                .collect())
        }
        async fn download_media(&self, _: i64, _: i64, destination: &Path) -> Result<PathBuf, DomainError> {
            Ok(destination.to_path_buf())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::*;
    use super::*;

    fn is_recovery_code(code: &str) -> bool {
        let groups: Vec<&str> = code.split('-').collect();
        groups.len() == 9
            && groups.iter().all(|group| {
                group.len() == 4 && group.bytes().all(|b| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&b))
            })
    }

    async fn first_device(cloud: &Cloud) -> (TestDevice, String) {
        let device = make_device(cloud, "desk");
        device.account.sign_in();
        let created = device.vault.create().await.unwrap();
        (device, created.recovery_code)
    }

    fn last_group(code: &str) -> String {
        code.rsplit('-').next().unwrap().to_string()
    }

    #[tokio::test]
    async fn status_reflects_local_signed_out_and_no_vault() {
        let cloud = Cloud::new();
        let local = make_device_with(&cloud, "local", Some(Arc::new(|| Ok(None))));
        let status = local.vault.status().await.unwrap();
        assert_eq!(status.state, VaultState::LocalOnly);
        // The library on this device is counted with no cloud: the apps offer to back it up.
        assert_eq!((status.usage.files, status.usage.bytes), (3, 30));
        assert!(local.vault.current().await.unwrap().is_none());
        assert_eq!(local.vault.require().await.unwrap_err().code, "vault_not_found");

        let device = make_device(&cloud, "desk");
        let status = device.vault.status().await.unwrap();
        assert_eq!(status.state, VaultState::SignedOut);
        assert_eq!(status.usage.files, 3);
        assert_eq!(
            device.vault.require().await.unwrap_err().code,
            "telegram_not_authorized"
        );
        device.account.sign_in();
        let status = device.vault.status().await.unwrap();
        assert_eq!(status.state, VaultState::NoVault);
        assert_eq!(status.usage.files, 3);
        assert_eq!(device.vault.require().await.unwrap_err().code, "vault_not_found");
    }

    #[tokio::test]
    async fn missing_build_credentials_report_signed_out() {
        let cloud = Cloud::new();
        let device = make_device_with(
            &cloud,
            "desk",
            Some(Arc::new(|| Err(DomainError::telegram_not_available()))),
        );
        assert_eq!(device.vault.status().await.unwrap().state, VaultState::SignedOut);
        assert!(device.vault.current().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn create_builds_vault_header_device_and_one_time_recovery_code() {
        let cloud = Cloud::new();
        let (device, code) = first_device(&cloud).await;

        assert!(is_recovery_code(&code));
        let status = device.vault.status().await.unwrap();
        assert_eq!(status.state, VaultState::Ready);
        assert!(status.vault_id.as_deref().unwrap().starts_with("vlt_"));
        assert!(status.created_at.is_some());
        assert_eq!(status.devices_count, 1);
        assert!(!status.recovery_kit_saved);
        assert_eq!(status.other_vaults, 0);
        let creation = status.creation.clone().unwrap();
        assert_eq!(creation.state, VaultCreationState::Done);
        assert!(
            creation
                .steps
                .iter()
                .all(|(_, state)| *state == VaultCreationState::Done)
        );

        let context = device.vault.require().await.unwrap();
        let header = device.vault.read_header().await.unwrap().unwrap();
        assert_eq!(Some(header.vault_id.clone()), status.vault_id);
        assert_eq!(header.layout, context.layout);
        assert_eq!(header.current_epoch, 1);
        assert!(device.crypto.verify_header_mac(
            &context.keyring,
            &header.canonical_unsigned_bytes(),
            header.mac.as_deref()
        ));
        // The pinned header carries the recovery wrap, never the keyring or the code.
        let pinned = cloud.pinned_text(context.layout.sync_channel_id).unwrap();
        assert!(!pinned.contains(&code));

        let rows = device.devices.list(false).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].current);
        assert_eq!(rows[0].id, context.device.device_id);
        assert_eq!(rows[0].name, "desk · Linux");
        assert_eq!(rows[0].public_key.len(), 43);
        assert!(!rows[0].public_key.contains('='));
        assert_eq!(
            device.state.get_value(BOOTSTRAP_PENDING_KEY).await.unwrap().as_deref(),
            Some("0")
        );
        assert_eq!(device.vault.create().await.unwrap_err().code, "vault_already_exists");
        assert!(
            !format!(
                "{:?}",
                CreatedVault {
                    status: status.clone(),
                    recovery_code: code.clone()
                }
            )
            .contains(&code)
        );
    }

    #[tokio::test]
    async fn recovery_kit_confirmation_needs_the_whole_code() {
        let cloud = Cloud::new();
        let (device, code) = first_device(&cloud).await;

        // The last group alone, or a code with a mistake before it, no longer passes.
        assert_eq!(
            device
                .vault
                .confirm_recovery_kit(&last_group(&code))
                .await
                .unwrap_err()
                .code,
            "recovery_code_invalid"
        );
        let mut miscopied: Vec<char> = code.chars().collect();
        miscopied[0] = if miscopied[0] == 'A' { 'B' } else { 'A' };
        let miscopied: String = miscopied.into_iter().collect();
        assert_eq!(
            device.vault.confirm_recovery_kit(&miscopied).await.unwrap_err().code,
            RECOVERY_CODE_MISMATCH
        );
        assert!(!device.vault.status().await.unwrap().recovery_kit_saved);
        let status = device
            .vault
            .confirm_recovery_kit(&code.to_lowercase().replace('-', " "))
            .await
            .unwrap();
        assert!(status.recovery_kit_saved);
    }

    #[tokio::test]
    async fn second_device_unlocks_with_the_recovery_code() {
        let cloud = Cloud::new();
        let (first, code) = first_device(&cloud).await;
        let laptop = make_device(&cloud, "laptop");
        laptop.account.sign_in();

        let locked = laptop.vault.status().await.unwrap();
        assert_eq!(locked.state, VaultState::Locked);
        assert_eq!(locked.vault_id, first.vault.status().await.unwrap().vault_id);
        assert_eq!(laptop.vault.require().await.unwrap_err().code, "vault_locked");
        assert_eq!(
            laptop.vault.unlock("not a code").await.unwrap_err().code,
            "recovery_code_invalid"
        );
        let wrong = first.crypto.generate_recovery_code();
        assert_eq!(
            laptop.vault.unlock(&wrong).await.unwrap_err().code,
            "recovery_code_invalid"
        );
        assert!(!laptop.vault.verify_recovery_code(&wrong).await.unwrap());
        assert!(laptop.vault.verify_recovery_code(&code).await.unwrap());

        let unlocked = laptop
            .vault
            .unlock(&code.to_lowercase().replace('-', " "))
            .await
            .unwrap();

        assert_eq!(unlocked.state, VaultState::Bootstrapping);
        assert!(unlocked.recovery_kit_saved);
        let first_context = first.vault.require().await.unwrap();
        let laptop_context = laptop.vault.require().await.unwrap();
        assert_eq!(laptop_context.keyring.keys, first_context.keyring.keys);
        assert_eq!(laptop_context.layout, first_context.layout);
        assert_ne!(laptop_context.device.device_id, first_context.device.device_id);
        let rows = laptop.devices.list(false).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, laptop_context.device.device_id);
        // The sync engine clears the bootstrap flag once caught up.
        laptop.state.set_value(BOOTSTRAP_PENDING_KEY, "0").await.unwrap();
        assert_eq!(laptop.vault.status().await.unwrap().state, VaultState::Ready);
        // Unlocking again keeps the device ready.
        assert_eq!(laptop.vault.unlock(&code).await.unwrap().state, VaultState::Ready);
    }

    #[tokio::test]
    async fn tampered_header_is_rejected() {
        let cloud = Cloud::new();
        let (first, code) = first_device(&cloud).await;
        let layout = first.vault.require().await.unwrap().layout;
        let mut forged = first.vault.read_header().await.unwrap().unwrap();
        forged.created_at = forged.created_at - chrono::Duration::days(365 * 6);
        first
            .transport
            .publish_header_text(&layout, &forged.to_json())
            .await
            .unwrap();

        assert!(first.vault.read_header().await.unwrap().is_none());
        assert_eq!(
            first.vault.update_header(&|current| current).await.unwrap_err().code,
            "integrity_failed"
        );
        let fresh = make_device(&cloud, "fresh");
        fresh.account.sign_in();
        assert_eq!(fresh.vault.unlock(&code).await.unwrap_err().code, "integrity_failed");
        assert!(fresh.key_store.get(VAULT_KEYRING).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn rotating_the_recovery_code_invalidates_the_old_one() {
        let cloud = Cloud::new();
        let (first, old_code) = first_device(&cloud).await;
        first.vault.confirm_recovery_kit(&old_code).await.unwrap();

        let new_code = first.vault.rotate_recovery_code().await.unwrap();

        assert_ne!(new_code, old_code);
        assert!(is_recovery_code(&new_code));
        assert!(!first.vault.status().await.unwrap().recovery_kit_saved);
        assert_eq!(
            first.vault.confirm_recovery_kit(&old_code).await.unwrap_err().code,
            RECOVERY_CODE_MISMATCH
        );
        assert!(!first.vault.verify_recovery_code(&old_code).await.unwrap());
        assert!(first.vault.verify_recovery_code(&new_code).await.unwrap());
        // Superseded headers are deleted after the new one is pinned.
        let layout = first.vault.require().await.unwrap().layout;
        assert_eq!(cloud.header_count(layout.sync_channel_id), 1);
        let other = make_device(&cloud, "other");
        other.account.sign_in();
        assert_eq!(
            other.vault.unlock(&old_code).await.unwrap_err().code,
            "recovery_code_invalid"
        );
        assert_eq!(
            other.vault.unlock(&new_code).await.unwrap().state,
            VaultState::Bootstrapping
        );
    }

    #[tokio::test]
    async fn keyring_rotation_then_header_update_uses_the_new_epoch() {
        let cloud = Cloud::new();
        let (first, _) = first_device(&cloud).await;
        let context = first.vault.require().await.unwrap();
        let rotated = first.crypto.rotate_keyring(&context.keyring).unwrap();

        let mut partial = rotated.clone();
        partial.keys.retain(|epoch, _| *epoch == 2);
        assert_eq!(
            first.vault.update_keyring(&partial).await.unwrap_err().code,
            "validation_failed"
        );
        first.vault.update_keyring(&rotated).await.unwrap();
        // The pinned header is one epoch back now: not current (removed devices hold that epoch) until replaced.
        assert!(first.vault.read_header().await.unwrap().is_none());
        // Carrying the old wrap forward is refused.
        assert_eq!(
            first.vault.update_header(&|current| current).await.unwrap_err().code,
            "integrity_failed"
        );
        let code = first.crypto.generate_recovery_code();
        let wrap = first.crypto.wrap_for_recovery(&rotated, &code).unwrap();

        let header = first
            .vault
            .update_header(&move |mut current: VaultHeader| {
                current.recovery = wrap.clone();
                current
            })
            .await
            .unwrap();

        assert_eq!(header.current_epoch, 2);
        assert!(
            first
                .crypto
                .verify_header_mac(&rotated, &header.canonical_unsigned_bytes(), header.mac.as_deref())
        );
        assert_eq!(first.vault.read_header().await.unwrap(), Some(header));
        let refused = first
            .vault
            .update_header(&|mut current: VaultHeader| {
                current.vault_id = "vlt_other".to_string();
                current
            })
            .await
            .unwrap_err();
        assert_eq!(refused.code, "validation_failed");
        let joiner = make_device(&cloud, "joiner");
        joiner.account.sign_in();
        joiner.vault.unlock(&code).await.unwrap();
        assert_eq!(joiner.vault.require().await.unwrap().keyring.current_epoch, 2);
    }

    #[tokio::test]
    async fn install_registers_the_device_and_merges_epochs() {
        let cloud = Cloud::new();
        let (first, _) = first_device(&cloud).await;
        let context = first.vault.require().await.unwrap();
        let guest = make_device(&cloud, "guest");
        assert_eq!(
            guest
                .vault
                .install(&context.layout, &context.keyring)
                .await
                .unwrap_err()
                .code,
            "telegram_not_authorized"
        );
        guest.account.sign_in();
        let mut other_layout = context.layout.clone();
        other_layout.vault_id = "vlt_other".to_string();
        assert_eq!(
            guest
                .vault
                .install(&other_layout, &context.keyring)
                .await
                .unwrap_err()
                .code,
            "validation_failed"
        );

        let status = guest.vault.install(&context.layout, &context.keyring).await.unwrap();

        assert_eq!(status.state, VaultState::Bootstrapping);
        assert!(status.created_at.is_some());
        assert!(guest.vault.current().await.unwrap().is_some());
        let rows = guest.devices.list(false).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].current && !rows[0].public_key.is_empty());
        let rotated = first.crypto.rotate_keyring(&context.keyring).unwrap();
        guest.vault.install(&context.layout, &rotated).await.unwrap();
        let epochs: Vec<i64> = guest
            .vault
            .require()
            .await
            .unwrap()
            .keyring
            .keys
            .keys()
            .copied()
            .collect();
        assert_eq!(epochs, vec![1, 2]);
    }

    #[tokio::test]
    async fn create_resumes_after_a_crash_before_the_header() {
        let cloud = Cloud::new();
        let device = make_device(&cloud, "desk");
        device.account.sign_in();
        *device.transport.fail_publish.lock() = true;

        assert_eq!(device.vault.create().await.unwrap_err().code, "power_cut");
        let status = device.vault.status().await.unwrap();
        assert_eq!(status.state, VaultState::NoVault);
        assert_eq!(status.creation.unwrap().state, VaultCreationState::Failed);
        assert!(device.state.get_value(LAYOUT_KEY).await.unwrap().is_none());
        *device.transport.fail_publish.lock() = false;

        let created = device.vault.create().await.unwrap();

        assert_eq!(device.transport.find_vaults().await.unwrap().len(), 1);
        assert_eq!(created.status.state, VaultState::Ready);
        let raw = device.key_store.get(VAULT_KEYRING).await.unwrap().unwrap();
        let stored = device.crypto.keyring_from_bytes(&raw).unwrap();
        assert_eq!(created.status.vault_id, Some(stored.vault_id));
    }

    #[tokio::test]
    async fn create_refuses_when_the_account_already_has_a_vault() {
        let cloud = Cloud::new();
        let _ = first_device(&cloud).await;
        let other = make_device(&cloud, "other");
        other.account.sign_in();
        assert_eq!(other.vault.create().await.unwrap_err().code, "vault_already_exists");
    }

    #[tokio::test]
    async fn a_different_account_does_not_reuse_the_stored_vault() {
        let cloud = Cloud::new();
        let (device, _) = first_device(&cloud).await;
        let raw = device.state.get_value(LAYOUT_KEY).await.unwrap().unwrap();
        let (layout, _) = layout_from_json(&raw).unwrap();
        device
            .state
            .set_value(LAYOUT_KEY, &layout_to_json(&layout, 1))
            .await
            .unwrap();

        assert_eq!(device.vault.status().await.unwrap().state, VaultState::Locked);
        assert!(device.vault.current().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn current_context_is_cached_until_the_keyring_changes() {
        let cloud = Cloud::new();
        let (first, _) = first_device(&cloud).await;
        first.vault.invalidate();
        *first.account.status_calls.lock() = 0;

        let context = first.vault.current().await.unwrap().unwrap();
        assert_eq!(*first.account.status_calls.lock(), 1);
        for _ in 0..5 {
            assert_eq!(first.vault.current().await.unwrap().unwrap().keyring, context.keyring);
        }
        assert_eq!(*first.account.status_calls.lock(), 1);

        let rotated = first.crypto.rotate_keyring(&context.keyring).unwrap();
        first.vault.update_keyring(&rotated).await.unwrap();
        let refreshed = first.vault.current().await.unwrap().unwrap();
        assert_eq!(refreshed.keyring.current_epoch, 2);
        assert_eq!(*first.account.status_calls.lock(), 2);

        // Another process writes the keyring: the stored revision changes and the cache is dropped.
        first.state.set_value(KEYRING_REVISION_KEY, "elsewhere").await.unwrap();
        assert_eq!(first.vault.current().await.unwrap().unwrap().keyring, refreshed.keyring);
        assert_eq!(*first.account.status_calls.lock(), 3);
    }

    #[tokio::test]
    async fn header_json_round_trip_is_stable() {
        let cloud = Cloud::new();
        let (device, _) = first_device(&cloud).await;
        let header = device.vault.read_header().await.unwrap().unwrap();
        assert_eq!(VaultHeader::from_json(&header.to_json()).unwrap(), header);
    }

    #[tokio::test]
    async fn forgetting_keys_after_removal_locks_the_vault() {
        let cloud = Cloud::new();
        let (device, _) = first_device(&cloud).await;
        device.vault.forget_keys_after_removal().await.unwrap();
        assert!(device.vault.current().await.unwrap().is_none());
        assert_eq!(device.vault.status().await.unwrap().state, VaultState::Locked);
    }

    #[test]
    fn layout_json_is_canonical_and_round_trips() {
        let layout = VaultLayout {
            vault_id: "vlt_abc".to_string(),
            files_channel_id: 1,
            sync_channel_id: 2,
            inbox_channel_id: 3,
        };
        let raw = layout_to_json(&layout, 42);
        assert_eq!(
            raw,
            r#"{"account_user_id":42,"files":1,"inbox":3,"sync":2,"vault_id":"vlt_abc"}"#
        );
        assert_eq!(layout_from_json(&raw).unwrap(), (layout.clone(), Some(42)));
        let legacy = r#"{"vault_id":"vlt_abc","files":"1","sync":2,"inbox":3}"#;
        assert_eq!(layout_from_json(legacy).unwrap(), (layout, None));
        assert_eq!(layout_from_json("{}").unwrap_err().code, "validation_failed");
        assert_eq!(layout_from_json("[]").unwrap_err().code, "validation_failed");
    }

    #[test]
    fn merging_keyrings_keeps_every_epoch_and_refuses_conflicts() {
        let crypto = FakeCrypto;
        let first = crypto.generate_keyring("vlt_a").unwrap();
        let rotated = crypto.rotate_keyring(&first).unwrap();
        let merged = merge_keyrings(&first, &rotated).unwrap();
        assert_eq!(merged.current_epoch, 2);
        assert_eq!(merged.keys.len(), 2);
        let other = crypto.generate_keyring("vlt_a").unwrap();
        assert_eq!(merge_keyrings(&first, &other).unwrap_err().code, "integrity_failed");
    }

    #[test]
    fn creation_steps_follow_the_channels() {
        let creation = Mutex::new(Some(VaultCreationProgress::started()));
        mark_creation_step(&creation, VaultCreationStep::Files, VaultCreationState::Running);
        channel_ready(&creation, VaultChannelRole::Files);
        channel_ready(&creation, VaultChannelRole::Sync);
        let progress = creation.lock().clone().unwrap();
        let states: Vec<VaultCreationState> = progress.steps.iter().map(|(_, state)| *state).collect();
        assert_eq!(
            states,
            vec![
                VaultCreationState::Done,
                VaultCreationState::Done,
                VaultCreationState::Running,
                VaultCreationState::Pending,
                VaultCreationState::Pending,
            ]
        );
    }

    #[test]
    fn tokens_are_sixteen_hex_characters() {
        let token = token_hex8();
        assert_eq!(token.len(), 16);
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(token, token_hex8());
    }
}
