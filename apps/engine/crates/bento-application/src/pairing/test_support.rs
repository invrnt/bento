//! In-memory doubles for pairing and device unit tests (no SQLite, Telegram, network, filesystem or real crypto).
//!
//! The crypto doubles are deterministic stand-ins with the same
//! success/failure behaviour as the real adapters (a wrong code fails key confirmation, a foreign grant fails to
//! open), not real cryptography.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use parking_lot::Mutex;
use rand::RngExt as _;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};

use bento_domain::account::{AcceptedLogin, AccountStatus, LoginStep, TelegramAccount, TelegramAuthorization};
use bento_domain::devices::{Device, DevicePlatform};
use bento_domain::errors::DomainError;
use bento_domain::pairing::{PairingRole, RoomMode, default_room_mode};
use bento_domain::security::{DeviceIdentity, RecoveryWrap, SealPurpose, VaultKeyring};
use bento_domain::sync::{SyncMessageKind, SyncMessageRef};
use bento_domain::telegram::InboxItem;
use bento_domain::vault::{VaultHeader, VaultLayout, VaultState, VaultStatus};
use bento_ports::pairing::{DeviceRepositoryPort, PairingChannelPort, PairingRelayPort};
use bento_ports::security::{
    FallbackPairingKeysPort, FallbackTranscript, PairingCryptoFactoryPort, PairingCryptoSessionPort, VaultCryptoPort,
};
use bento_ports::sync::SyncStateRepositoryPort;
use bento_ports::telegram::{OnChannel, TelegramAccountPort, VaultTransportPort};
use bento_ports::vault::{HeaderMutation, VaultContext, VaultSessionPort};

use super::codec::pairing_error_with;
use super::session::{CommitmentVerifier, LocalDeviceInfo, PairingTimeouts};
use super::{PairingDeps, PairingService};

pub const LAYOUT_VAULT_ID: &str = "vlt_unit";

pub fn layout() -> VaultLayout {
    VaultLayout {
        vault_id: LAYOUT_VAULT_ID.to_owned(),
        files_channel_id: -1001,
        sync_channel_id: -1002,
        inbox_channel_id: -1003,
    }
}

pub fn account() -> TelegramAccount {
    TelegramAccount::new(1, "Ana")
}

pub fn unit_timeouts() -> PairingTimeouts {
    PairingTimeouts {
        session_ttl: 10.0,
        step: 1.0,
        login_token_wait: 1.0,
        login_poll_interval: 0.02,
        authorization_grace: 0.5,
        terminal_retention: 60.0,
        fallback_poll_interval: 0.02,
        review_wait: 1.0,
        cleanup: 0.5,
        ..PairingTimeouts::default()
    }
}

fn integrity(what: &str) -> DomainError {
    DomainError::integrity_failed(what)
}

fn sha256(parts: &[&[u8]]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u32).to_le_bytes());
        hasher.update(part);
    }
    hasher.finalize().to_vec()
}

fn random_bytes() -> Vec<u8> {
    rand::rng().random::<[u8; 32]>().to_vec()
}

// Relay ----------------------------------------------------------------------------------------------

type Item = Result<Vec<u8>, String>;

pub struct MemoryChannel {
    room: Arc<MemoryRoom>,
    role: PairingRole,
    inbox_tx: mpsc::UnboundedSender<Item>,
    inbox_rx: tokio::sync::Mutex<mpsc::UnboundedReceiver<Item>>,
    pub sent: Mutex<Vec<Vec<u8>>>,
    closed: AtomicBool,
}

pub struct MemoryRoom {
    host: Mutex<Option<Arc<MemoryChannel>>>,
    guest: Mutex<Option<Arc<MemoryChannel>>>,
    joined: watch::Sender<bool>,
    burned: AtomicBool,
    opener: PairingRole,
}

impl MemoryRoom {
    fn slot(&self, role: PairingRole) -> &Mutex<Option<Arc<MemoryChannel>>> {
        match role {
            PairingRole::Host => &self.host,
            PairingRole::Guest => &self.guest,
        }
    }

    fn peer(&self, role: PairingRole) -> Option<Arc<MemoryChannel>> {
        let other = if role == PairingRole::Host {
            PairingRole::Guest
        } else {
            PairingRole::Host
        };
        self.slot(other).lock().clone()
    }
}

/// `Box<dyn PairingChannelPort>` handle over a shared channel.
struct ChannelHandle(Arc<MemoryChannel>);

#[async_trait]
impl PairingChannelPort for ChannelHandle {
    async fn wait_for_peer(&self, timeout_seconds: f64) -> Result<bool, DomainError> {
        let mut joined = self.0.room.joined.subscribe();
        let wait = joined.wait_for(|joined| *joined);
        Ok(tokio::time::timeout(super::core::seconds(timeout_seconds), wait)
            .await
            .is_ok())
    }

    async fn send(&self, frame: &[u8]) -> Result<(), DomainError> {
        let channel = &self.0;
        if channel.closed.load(Ordering::SeqCst) || channel.room.burned.load(Ordering::SeqCst) {
            return Err(pairing_error_with("pairing_peer_left", "peer left"));
        }
        let peer = channel
            .room
            .peer(channel.role)
            .ok_or_else(|| pairing_error_with("pairing_peer_left", "no peer"))?;
        channel.sent.lock().push(frame.to_vec());
        let _ = peer.inbox_tx.send(Ok(frame.to_vec()));
        Ok(())
    }

    async fn receive(&self, timeout_seconds: f64) -> Result<Vec<u8>, DomainError> {
        let mut inbox = self.0.inbox_rx.lock().await;
        match tokio::time::timeout(super::core::seconds(timeout_seconds), inbox.recv()).await {
            Err(_) | Ok(None) => Err(pairing_error_with("pairing_timeout", "timeout")),
            Ok(Some(Ok(frame))) => Ok(frame),
            Ok(Some(Err(code))) => {
                let _ = self.0.inbox_tx.send(Err(code.clone()));
                Err(pairing_error_with(&code, &code))
            }
        }
    }

    async fn close(&self) -> Result<(), DomainError> {
        let channel = &self.0;
        if channel.closed.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        if !channel.room.burned.swap(true, Ordering::SeqCst) {
            if let Some(peer) = channel.room.peer(channel.role) {
                let _ = peer.inbox_tx.send(Err("pairing_peer_left".to_owned()));
            }
        }
        Ok(())
    }
}

/// Rooms keyed by nameplate. `supports_mode = false` behaves like a relay older than `mode` (ignores it).
pub struct MemoryRelay {
    rooms: Mutex<HashMap<String, Arc<MemoryRoom>>>,
    taken: Mutex<i64>,
    supports_mode: bool,
    pub opened: Mutex<Vec<(String, PairingRole)>>,
    pub modes: Mutex<Vec<Option<RoomMode>>>,
}

impl MemoryRelay {
    pub fn new(taken: i64, supports_mode: bool) -> Self {
        Self {
            rooms: Mutex::new(HashMap::new()),
            taken: Mutex::new(taken),
            supports_mode,
            opened: Mutex::new(Vec::new()),
            modes: Mutex::new(Vec::new()),
        }
    }

    fn new_channel(room: &Arc<MemoryRoom>, role: PairingRole) -> Arc<MemoryChannel> {
        let (inbox_tx, inbox_rx) = mpsc::unbounded_channel();
        Arc::new(MemoryChannel {
            room: Arc::clone(room),
            role,
            inbox_tx,
            inbox_rx: tokio::sync::Mutex::new(inbox_rx),
            sent: Mutex::new(Vec::new()),
            closed: AtomicBool::new(false),
        })
    }
}

/// What a test can observe of one side of a `MemoryRelay` room.
#[derive(Debug, Clone, Default)]
pub struct RoomSide {
    pub sent: Vec<Vec<u8>>,
    pub closed: bool,
}

impl MemoryRelay {
    /// One side of the room at `nameplate` (None when the room or that side never existed).
    pub fn room_side(&self, nameplate: &str, role: PairingRole) -> Option<RoomSide> {
        let room = self.rooms.lock().get(nameplate).cloned()?;
        let channel = room.slot(role).lock().clone()?;
        Some(RoomSide {
            sent: channel.sent.lock().clone(),
            closed: channel.closed.load(Ordering::SeqCst),
        })
    }

    /// Whether the room at `nameplate` was used and burned.
    pub fn room_burned(&self, nameplate: &str) -> bool {
        self.rooms
            .lock()
            .get(nameplate)
            .is_some_and(|room| room.burned.load(Ordering::SeqCst))
    }
}

impl Default for MemoryRelay {
    fn default() -> Self {
        Self::new(0, true)
    }
}

#[async_trait]
impl PairingRelayPort for MemoryRelay {
    async fn available(&self) -> Result<bool, DomainError> {
        Ok(true)
    }

    async fn open_room(
        &self,
        nameplate: &str,
        role: PairingRole,
        mode: Option<RoomMode>,
    ) -> Result<Box<dyn PairingChannelPort>, DomainError> {
        self.opened.lock().push((nameplate.to_owned(), role));
        self.modes.lock().push(mode);
        let effective = match mode {
            Some(mode) if self.supports_mode => mode,
            _ => default_room_mode(role),
        };
        let mut rooms = self.rooms.lock();
        if effective == RoomMode::Open {
            let mut taken = self.taken.lock();
            if *taken > 0 || rooms.contains_key(nameplate) {
                *taken -= 1;
                return Err(pairing_error_with("pairing_nameplate_taken", "taken"));
            }
            let (joined, _) = watch::channel(false);
            let room = Arc::new(MemoryRoom {
                host: Mutex::new(None),
                guest: Mutex::new(None),
                joined,
                burned: AtomicBool::new(false),
                opener: role,
            });
            let channel = Self::new_channel(&room, role);
            *room.slot(role).lock() = Some(Arc::clone(&channel));
            rooms.insert(nameplate.to_owned(), room);
            return Ok(Box::new(ChannelHandle(channel)));
        }
        let room = match rooms.get(nameplate) {
            Some(room)
                if room.opener != role && !(room.burned.load(Ordering::SeqCst) && room.slot(role).lock().is_none()) =>
            {
                Arc::clone(room)
            }
            _ => return Err(pairing_error_with("pairing_room_not_found", "missing")),
        };
        if room.slot(role).lock().is_some() {
            return Err(pairing_error_with("pairing_room_full", "full"));
        }
        let channel = Self::new_channel(&room, role);
        *room.slot(role).lock() = Some(Arc::clone(&channel));
        room.joined.send_replace(true);
        Ok(Box::new(ChannelHandle(channel)))
    }
}

// Telegram account -----------------------------------------------------------------------------------

pub struct StubAccount {
    authorized: Mutex<bool>,
    token_counter: Mutex<i64>,
    pub accepted: Mutex<Vec<Vec<u8>>>,
    accept_error: Mutex<Option<String>>,
    authorizations: Mutex<Vec<TelegramAuthorization>>,
    terminate_error: Mutex<Option<String>>,
    terminated: Mutex<Vec<i64>>,
    on_accept: Mutex<Option<AcceptHook>>,
}

/// Called with each accepted login token (e.g. to sign the guest in, like Telegram does).
pub type AcceptHook = Arc<dyn Fn(&[u8]) + Send + Sync>;

impl StubAccount {
    pub fn new(authorized: bool) -> Self {
        Self {
            authorized: Mutex::new(authorized),
            token_counter: Mutex::new(0),
            accepted: Mutex::new(Vec::new()),
            accept_error: Mutex::new(None),
            authorizations: Mutex::new(Vec::new()),
            terminate_error: Mutex::new(None),
            terminated: Mutex::new(Vec::new()),
            on_accept: Mutex::new(None),
        }
    }

    pub fn on_accept(&self, hook: AcceptHook) {
        *self.on_accept.lock() = Some(hook);
    }

    pub fn is_authorized(&self) -> bool {
        *self.authorized.lock()
    }

    pub fn set_authorized(&self, authorized: bool) {
        *self.authorized.lock() = authorized;
    }

    /// What Telegram does when a QR login token expires: the next poll shows a new one.
    pub fn rotate_token(&self) {
        *self.token_counter.lock() += 1;
    }

    pub fn fail_accept(&self, code: &str) {
        *self.accept_error.lock() = Some(code.to_owned());
    }

    pub fn set_authorizations(&self, items: Vec<TelegramAuthorization>) {
        *self.authorizations.lock() = items;
    }

    pub fn fail_terminate(&self, code: &str) {
        *self.terminate_error.lock() = Some(code.to_owned());
    }

    pub fn terminated(&self) -> Vec<i64> {
        self.terminated.lock().clone()
    }

    fn qr(&self) -> AccountStatus {
        let token = format!("token-{}", self.token_counter.lock());
        AccountStatus {
            qr_url: Some(format!("tg://login?token={token}")),
            qr_token: Some(token.into_bytes()),
            ..AccountStatus::new(LoginStep::QrPending)
        }
    }

    fn current(&self) -> AccountStatus {
        if self.is_authorized() {
            AccountStatus {
                account: Some(account()),
                ..AccountStatus::new(LoginStep::Authorized)
            }
        } else {
            AccountStatus::new(LoginStep::SignedOut)
        }
    }
}

#[async_trait]
impl TelegramAccountPort for StubAccount {
    async fn status(&self) -> Result<AccountStatus, DomainError> {
        Ok(self.current())
    }

    async fn start_qr_login(&self) -> Result<AccountStatus, DomainError> {
        self.poll_login().await
    }

    async fn poll_login(&self) -> Result<AccountStatus, DomainError> {
        Ok(if self.is_authorized() {
            self.current()
        } else {
            self.qr()
        })
    }

    async fn start_phone_login(&self, _phone: &str) -> Result<AccountStatus, DomainError> {
        Ok(AccountStatus::new(LoginStep::CodeRequired))
    }

    async fn submit_code(&self, _code: &str) -> Result<AccountStatus, DomainError> {
        Ok(self.current())
    }

    async fn submit_password(&self, _password: &str) -> Result<AccountStatus, DomainError> {
        Ok(self.current())
    }

    async fn accept_login_token(&self, token: &[u8]) -> Result<AcceptedLogin, DomainError> {
        self.accepted.lock().push(token.to_vec());
        let hook = self.on_accept.lock().clone();
        if let Some(hook) = hook {
            hook(token);
        }
        if let Some(code) = self.accept_error.lock().clone() {
            return Err(DomainError::simple(code, "refused"));
        }
        Ok(AcceptedLogin {
            authorization_hash: Some(4242),
            device_model: None,
        })
    }

    async fn list_authorizations(&self) -> Result<Vec<TelegramAuthorization>, DomainError> {
        Ok(self.authorizations.lock().clone())
    }

    async fn terminate_authorization(&self, authorization_hash: i64) -> Result<(), DomainError> {
        if let Some(code) = self.terminate_error.lock().clone() {
            return Err(DomainError::simple(code, "refused"));
        }
        self.terminated.lock().push(authorization_hash);
        Ok(())
    }

    async fn log_out(&self) -> Result<(), DomainError> {
        self.set_authorized(false);
        Ok(())
    }

    async fn avatar_jpeg(&self) -> Result<Option<Vec<u8>>, DomainError> {
        Ok(None)
    }
}

// Transport ------------------------------------------------------------------------------------------

#[derive(Default)]
pub struct MemoryTransport {
    pub messages: Mutex<Vec<SyncMessageRef>>,
    pub documents: Mutex<HashMap<i64, Vec<u8>>>,
    pub header_text: Mutex<Option<String>>,
    pub deleted: Mutex<Vec<i64>>,
}

impl MemoryTransport {
    pub fn documents_of(&self, kind: SyncMessageKind) -> Vec<Vec<u8>> {
        let documents = self.documents.lock();
        self.messages
            .lock()
            .iter()
            .filter(|reference| reference.kind == kind)
            .filter_map(|reference| documents.get(&reference.message_id).cloned())
            .collect()
    }

    pub fn texts(&self) -> Vec<String> {
        self.messages
            .lock()
            .iter()
            .filter_map(|reference| reference.text.clone())
            .collect()
    }
}

#[async_trait]
impl VaultTransportPort for MemoryTransport {
    async fn find_vaults(&self) -> Result<Vec<VaultLayout>, DomainError> {
        Ok(vec![layout()])
    }

    async fn create_vault(&self, _vault_id: &str, _on_channel: Option<OnChannel>) -> Result<VaultLayout, DomainError> {
        Ok(layout())
    }

    async fn read_header_text(&self, _layout: &VaultLayout) -> Result<Option<String>, DomainError> {
        Ok(self.header_text.lock().clone())
    }

    async fn publish_header_text(&self, _layout: &VaultLayout, text: &str) -> Result<i64, DomainError> {
        *self.header_text.lock() = Some(text.to_owned());
        Ok(0)
    }

    async fn post_sync_document(
        &self,
        _layout: &VaultLayout,
        kind: SyncMessageKind,
        payload: &[u8],
    ) -> Result<SyncMessageRef, DomainError> {
        let mut messages = self.messages.lock();
        let reference = SyncMessageRef {
            message_id: messages.len() as i64 + 1,
            kind,
            filename: format!("doc{}", kind.suffix()),
            size_bytes: payload.len() as i64,
            created_at: Utc::now(),
            text: None,
            edited: false,
        };
        messages.push(reference.clone());
        self.documents.lock().insert(reference.message_id, payload.to_vec());
        Ok(reference)
    }

    async fn post_sync_text(
        &self,
        _layout: &VaultLayout,
        kind: SyncMessageKind,
        text: &str,
    ) -> Result<SyncMessageRef, DomainError> {
        let mut messages = self.messages.lock();
        let reference = SyncMessageRef {
            message_id: messages.len() as i64 + 1,
            kind,
            filename: String::new(),
            size_bytes: text.len() as i64,
            created_at: Utc::now(),
            text: Some(text.to_owned()),
            edited: false,
        };
        messages.push(reference.clone());
        Ok(reference)
    }

    async fn list_sync_messages(
        &self,
        _layout: &VaultLayout,
        after_message_id: i64,
        limit: i64,
    ) -> Result<Vec<SyncMessageRef>, DomainError> {
        let deleted = self.deleted.lock().clone();
        Ok(self
            .messages
            .lock()
            .iter()
            .filter(|reference| reference.message_id > after_message_id && !deleted.contains(&reference.message_id))
            .take(limit.max(0) as usize)
            .cloned()
            .collect())
    }

    async fn download_sync_document(
        &self,
        _layout: &VaultLayout,
        message_id: i64,
        _max_bytes: Option<i64>,
    ) -> Result<Vec<u8>, DomainError> {
        self.documents
            .lock()
            .get(&message_id)
            .cloned()
            .ok_or_else(|| DomainError::simple("not_found", "missing"))
    }

    async fn delete_sync_messages(&self, _layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
        self.deleted.lock().extend_from_slice(message_ids);
        Ok(())
    }

    async fn wait_for_activity(&self, _layout: &VaultLayout, _timeout_seconds: f64) -> Result<bool, DomainError> {
        Ok(false)
    }

    async fn list_inbox(
        &self,
        _layout: &VaultLayout,
        _after_message_id: i64,
        _limit: i64,
    ) -> Result<Vec<InboxItem>, DomainError> {
        Ok(Vec::new())
    }

    async fn download_inbox_item(
        &self,
        _layout: &VaultLayout,
        _message_id: i64,
        destination: &Path,
    ) -> Result<PathBuf, DomainError> {
        Ok(destination.to_path_buf())
    }

    async fn react_inbox_item(&self, _layout: &VaultLayout, _message_id: i64, _emoji: &str) -> Result<(), DomainError> {
        Ok(())
    }

    async fn delete_inbox_items(&self, _layout: &VaultLayout, _message_ids: &[i64]) -> Result<(), DomainError> {
        Ok(())
    }
}

// Repositories ---------------------------------------------------------------------------------------

#[derive(Default)]
pub struct MemoryDevices {
    items: Mutex<BTreeMap<String, Device>>,
}

impl MemoryDevices {
    pub fn item(&self, device_id: &str) -> Option<Device> {
        self.items.lock().get(device_id).cloned()
    }
}

#[async_trait]
impl DeviceRepositoryPort for MemoryDevices {
    async fn list(&self, include_removed: bool) -> Result<Vec<Device>, DomainError> {
        Ok(self
            .items
            .lock()
            .values()
            .filter(|item| include_removed || item.active())
            .cloned()
            .collect())
    }

    async fn get(&self, device_id: &str) -> Result<Option<Device>, DomainError> {
        Ok(self.item(device_id))
    }

    async fn save(&self, device: &Device) -> Result<(), DomainError> {
        self.items.lock().insert(device.id.clone(), device.clone());
        Ok(())
    }
}

/// `SyncStateRepositoryPort` double (key/value text).
#[derive(Default)]
pub struct MemorySyncState {
    pub values: Mutex<HashMap<String, String>>,
}

#[async_trait]
impl SyncStateRepositoryPort for MemorySyncState {
    async fn get_value(&self, key: &str) -> Result<Option<String>, DomainError> {
        Ok(self.values.lock().get(key).cloned())
    }

    async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError> {
        self.values.lock().insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    async fn is_batch_applied(&self, _batch_id: &str) -> Result<bool, DomainError> {
        Ok(false)
    }
}

// Vault session --------------------------------------------------------------------------------------

pub struct MemoryVault {
    keyring: Mutex<Option<VaultKeyring>>,
    identity: DeviceIdentity,
    pub installed: Mutex<Vec<(VaultLayout, VaultKeyring)>>,
    account: Option<Arc<StubAccount>>,
    fail_header: AtomicBool,
    reads_header: AtomicBool,
    last_header: Mutex<Option<VaultHeader>>,
    install_open: watch::Sender<bool>,
}

impl MemoryVault {
    pub fn new(keyring: Option<VaultKeyring>) -> Self {
        Self::with_account(keyring, None)
    }

    /// `install` fails with `telegram_not_authorized` while `account` is signed out.
    pub fn with_account(keyring: Option<VaultKeyring>, account: Option<Arc<StubAccount>>) -> Self {
        Self {
            keyring: Mutex::new(keyring),
            identity: FakeVaultCrypto.generate_device_identity(),
            installed: Mutex::new(Vec::new()),
            account,
            fail_header: AtomicBool::new(false),
            reads_header: AtomicBool::new(false),
            last_header: Mutex::new(None),
            install_open: watch::channel(true).0,
        }
    }

    /// Make `install` wait until `release_install` (keeps a guest in `bootstrapping`).
    pub fn hold_install(&self) {
        self.install_open.send_replace(false);
    }

    pub fn release_install(&self) {
        self.install_open.send_replace(true);
    }

    pub fn identity(&self) -> DeviceIdentity {
        self.identity.clone()
    }

    pub fn keyring(&self) -> Option<VaultKeyring> {
        self.keyring.lock().clone()
    }

    pub fn fail_header_update(&self, fail: bool) {
        self.fail_header.store(fail, Ordering::SeqCst);
    }

    /// From now on `read_header` returns the last published header while it is at the current epoch, starting with
    /// one published here (otherwise it always returns `None`).
    pub fn pin_header(&self) {
        let keyring = self.keyring().expect("a keyring to pin a header with");
        let crypto = FakeVaultCrypto;
        *self.last_header.lock() = Some(VaultHeader {
            vault_id: LAYOUT_VAULT_ID.to_owned(),
            created_at: Utc::now(),
            layout: layout(),
            current_epoch: keyring.current_epoch,
            recovery: crypto
                .wrap_for_recovery(&keyring, &crypto.generate_recovery_code())
                .unwrap(),
            snapshot: None,
            mac: Some("old".to_owned()),
        });
        self.reads_header.store(true, Ordering::SeqCst);
    }

    pub fn last_header(&self) -> Option<VaultHeader> {
        self.last_header.lock().clone()
    }

    fn context(&self) -> Option<VaultContext> {
        let keyring = self.keyring()?;
        Some(VaultContext::personal(
            layout(),
            keyring,
            self.identity.clone(),
            account(),
        ))
    }
}

#[async_trait]
impl VaultSessionPort for MemoryVault {
    async fn status(&self) -> Result<VaultStatus, DomainError> {
        let state = if self.keyring.lock().is_some() {
            VaultState::Ready
        } else {
            VaultState::Locked
        };
        Ok(VaultStatus {
            vault_id: Some(LAYOUT_VAULT_ID.to_owned()),
            ..VaultStatus::new(state)
        })
    }

    async fn current(&self) -> Result<Option<VaultContext>, DomainError> {
        Ok(self.context())
    }

    async fn require(&self) -> Result<VaultContext, DomainError> {
        self.context().ok_or_else(DomainError::vault_locked)
    }

    async fn device_identity(&self) -> Result<DeviceIdentity, DomainError> {
        Ok(self.identity.clone())
    }

    async fn install(&self, layout: &VaultLayout, keyring: &VaultKeyring) -> Result<VaultStatus, DomainError> {
        let mut open = self.install_open.subscribe();
        let _ = open.wait_for(|open| *open).await;
        if self.account.as_ref().is_some_and(|account| !account.is_authorized()) {
            return Err(DomainError::simple("telegram_not_authorized", "not signed in"));
        }
        *self.keyring.lock() = Some(keyring.clone());
        self.installed.lock().push((layout.clone(), keyring.clone()));
        Ok(VaultStatus {
            vault_id: Some(layout.vault_id.clone()),
            ..VaultStatus::new(VaultState::Bootstrapping)
        })
    }

    async fn update_keyring(&self, keyring: &VaultKeyring) -> Result<(), DomainError> {
        *self.keyring.lock() = Some(keyring.clone());
        Ok(())
    }

    async fn read_header(&self) -> Result<Option<VaultHeader>, DomainError> {
        if !self.reads_header.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let epoch = self.keyring().map(|keyring| keyring.current_epoch);
        Ok(self.last_header().filter(|header| Some(header.current_epoch) == epoch))
    }

    async fn update_header(&self, mutate: HeaderMutation<'_>) -> Result<VaultHeader, DomainError> {
        if self.fail_header.load(Ordering::SeqCst) {
            return Err(DomainError::storage_unavailable("telegram"));
        }
        let keyring = self.keyring().ok_or_else(DomainError::vault_locked)?;
        let crypto = FakeVaultCrypto;
        let header = VaultHeader {
            vault_id: LAYOUT_VAULT_ID.to_owned(),
            created_at: Utc::now(),
            layout: layout(),
            current_epoch: keyring.current_epoch,
            recovery: crypto.wrap_for_recovery(&keyring, &crypto.generate_recovery_code())?,
            snapshot: None,
            mac: Some("old".to_owned()),
        };
        let updated = mutate(header);
        *self.last_header.lock() = Some(updated.clone());
        Ok(updated)
    }
}

// Crypto ---------------------------------------------------------------------------------------------

/// Deterministic `VaultCryptoPort` stand-in: boxes are tagged with the recipient key and AAD, never encrypted.
#[derive(Debug, Clone, Copy, Default)]
pub struct FakeVaultCrypto;

fn frame(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(&(part.len() as u32).to_le_bytes());
        out.extend_from_slice(part);
    }
    out
}

fn unframe(data: &[u8], count: usize) -> Option<Vec<Vec<u8>>> {
    let mut parts = Vec::new();
    let mut offset = 0usize;
    for _ in 0..count {
        let length = u32::from_le_bytes(data.get(offset..offset + 4)?.try_into().ok()?) as usize;
        offset += 4;
        parts.push(data.get(offset..offset + length)?.to_vec());
        offset += length;
    }
    (offset == data.len()).then_some(parts)
}

impl VaultCryptoPort for FakeVaultCrypto {
    fn generate_keyring(&self, vault_id: &str) -> Result<VaultKeyring, DomainError> {
        VaultKeyring::new(vault_id, 1, BTreeMap::from([(1, random_bytes())]))
    }

    fn rotate_keyring(&self, keyring: &VaultKeyring) -> Result<VaultKeyring, DomainError> {
        let mut keys = keyring.keys.clone();
        let epoch = keyring.current_epoch + 1;
        keys.insert(epoch, random_bytes());
        VaultKeyring::new(keyring.vault_id.clone(), epoch, keys)
    }

    fn keyring_to_bytes(&self, keyring: &VaultKeyring) -> Result<Vec<u8>, DomainError> {
        let keys: Map<String, Value> = keyring
            .keys
            .iter()
            .map(|(epoch, key)| (epoch.to_string(), Value::from(URL_SAFE_NO_PAD.encode(key))))
            .collect();
        Ok(serde_json::to_vec(
            &json!({"vault_id": keyring.vault_id, "current_epoch": keyring.current_epoch, "keys": keys}),
        )
        .expect("json"))
    }

    fn keyring_from_bytes(&self, payload: &[u8]) -> Result<VaultKeyring, DomainError> {
        let value: Value = serde_json::from_slice(payload).map_err(|_| integrity("keyring"))?;
        let mut keys = BTreeMap::new();
        for (epoch, key) in value["keys"].as_object().ok_or_else(|| integrity("keyring"))? {
            let epoch: i64 = epoch.parse().map_err(|_| integrity("keyring"))?;
            let key = URL_SAFE_NO_PAD
                .decode(key.as_str().unwrap_or_default())
                .map_err(|_| integrity("keyring"))?;
            keys.insert(epoch, key);
        }
        VaultKeyring::new(
            value["vault_id"].as_str().unwrap_or_default(),
            value["current_epoch"].as_i64().unwrap_or_default(),
            keys,
        )
    }

    fn seal(
        &self,
        _keyring: &VaultKeyring,
        purpose: SealPurpose,
        plaintext: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        Ok(frame(&[&[purpose.value()], aad, plaintext]))
    }

    fn open(
        &self,
        _keyring: &VaultKeyring,
        purpose: SealPurpose,
        envelope: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        let parts = unframe(envelope, 3).ok_or_else(|| integrity("envelope"))?;
        if parts[0] != [purpose.value()] || parts[1] != aad {
            return Err(integrity("envelope"));
        }
        Ok(parts[2].clone())
    }

    fn seal_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        payload: &Value,
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        self.seal(keyring, purpose, &serde_json::to_vec(payload).expect("json"), aad)
    }

    fn open_json(
        &self,
        keyring: &VaultKeyring,
        purpose: SealPurpose,
        envelope: &[u8],
        aad: &[u8],
        _max_json_bytes: Option<i64>,
    ) -> Result<Value, DomainError> {
        serde_json::from_slice(&self.open(keyring, purpose, envelope, aad)?).map_err(|_| integrity("json"))
    }

    fn header_mac(&self, keyring: &VaultKeyring, canonical_unsigned: &[u8]) -> Result<String, DomainError> {
        let key = keyring.keys.get(&keyring.current_epoch).cloned().unwrap_or_default();
        Ok(URL_SAFE_NO_PAD.encode(sha256(&[&key, canonical_unsigned])))
    }

    fn verify_header_mac(&self, keyring: &VaultKeyring, canonical_unsigned: &[u8], mac: Option<&str>) -> bool {
        mac.is_some_and(|mac| {
            self.header_mac(keyring, canonical_unsigned)
                .is_ok_and(|expected| expected == mac)
        })
    }

    fn generate_recovery_code(&self) -> String {
        hex::encode(rand::rng().random::<[u8; 8]>())
    }

    fn normalize_recovery_code(&self, code: &str) -> Result<String, DomainError> {
        Ok(code.trim().to_owned())
    }

    fn wrap_for_recovery(&self, keyring: &VaultKeyring, recovery_code: &str) -> Result<RecoveryWrap, DomainError> {
        Ok(RecoveryWrap {
            alg: "fake".to_owned(),
            nonce: recovery_code.to_owned(),
            wrapped_keyring: URL_SAFE_NO_PAD.encode(self.keyring_to_bytes(keyring)?),
            confirmed_at: None,
        })
    }

    fn unwrap_with_recovery(
        &self,
        wrap: &RecoveryWrap,
        recovery_code: &str,
        vault_id: &str,
    ) -> Result<VaultKeyring, DomainError> {
        if wrap.nonce != recovery_code {
            return Err(DomainError::recovery_code_invalid());
        }
        let bytes = URL_SAFE_NO_PAD
            .decode(&wrap.wrapped_keyring)
            .map_err(|_| DomainError::recovery_code_invalid())?;
        let keyring = self.keyring_from_bytes(&bytes)?;
        if keyring.vault_id != vault_id {
            return Err(DomainError::recovery_code_invalid());
        }
        Ok(keyring)
    }

    fn generate_device_identity(&self) -> DeviceIdentity {
        DeviceIdentity::new(
            format!("dev_{}", hex::encode(rand::rng().random::<[u8; 16]>())),
            random_bytes(),
            random_bytes(),
        )
        .expect("valid identity")
    }

    fn device_identity_to_bytes(&self, identity: &DeviceIdentity) -> Result<Vec<u8>, DomainError> {
        Ok(frame(&[
            identity.device_id.as_bytes(),
            &identity.private_key,
            &identity.public_key,
        ]))
    }

    fn device_identity_from_bytes(&self, payload: &[u8]) -> Result<DeviceIdentity, DomainError> {
        let parts = unframe(payload, 3).ok_or_else(|| integrity("identity"))?;
        DeviceIdentity::new(
            String::from_utf8_lossy(&parts[0]).into_owned(),
            parts[1].clone(),
            parts[2].clone(),
        )
    }

    fn seal_for_device(
        &self,
        recipient_public_key: &[u8],
        plaintext: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, DomainError> {
        Ok(frame(&[recipient_public_key, aad, plaintext]))
    }

    fn open_sealed(&self, identity: &DeviceIdentity, sealed: &[u8], aad: &[u8]) -> Result<Vec<u8>, DomainError> {
        let parts = unframe(sealed, 3).ok_or_else(|| integrity("sealed"))?;
        if parts[0] != identity.public_key || parts[1] != aad {
            return Err(integrity("sealed"));
        }
        Ok(parts[2].clone())
    }

    fn grant_auth(
        &self,
        identity: &DeviceIdentity,
        recipient_public_key: &[u8],
        payload: &[u8],
    ) -> Result<String, DomainError> {
        let mut keys = [identity.public_key.as_slice(), recipient_public_key];
        keys.sort();
        Ok(URL_SAFE_NO_PAD.encode(sha256(&[keys[0], keys[1], payload])))
    }

    fn verify_grant_auth(
        &self,
        identity: &DeviceIdentity,
        sender_public_key: &[u8],
        payload: &[u8],
        tag: &str,
    ) -> bool {
        let mut keys = [identity.public_key.as_slice(), sender_public_key];
        keys.sort();
        URL_SAFE_NO_PAD.encode(sha256(&[keys[0], keys[1], payload])) == tag
    }
}

/// SPAKE2 stand-in: key confirmation succeeds only when both sides used the same password.
struct FakePairingSession {
    password: Vec<u8>,
    role: PairingRole,
    finished: Mutex<bool>,
}

impl FakePairingSession {
    fn confirmation_for(&self, role: PairingRole) -> Vec<u8> {
        sha256(&[b"confirm", &self.password, role.as_str().as_bytes()])
    }
}

impl PairingCryptoSessionPort for FakePairingSession {
    fn start(&self) -> Result<Vec<u8>, DomainError> {
        Ok(frame(&[b"spake", self.role.as_str().as_bytes()]))
    }

    fn finish(&self, peer_message: &[u8]) -> Result<(), DomainError> {
        let parts = unframe(peer_message, 2).ok_or_else(|| integrity("spake"))?;
        if parts[0] != b"spake" || parts[1] == self.role.as_str().as_bytes() {
            return Err(integrity("spake"));
        }
        *self.finished.lock() = true;
        Ok(())
    }

    fn confirmation(&self) -> Result<Vec<u8>, DomainError> {
        Ok(self.confirmation_for(self.role))
    }

    fn verify_peer_confirmation(&self, confirmation: &[u8]) -> Result<(), DomainError> {
        let peer = if self.role == PairingRole::Host {
            PairingRole::Guest
        } else {
            PairingRole::Host
        };
        if confirmation != self.confirmation_for(peer).as_slice() {
            return Err(integrity("confirmation"));
        }
        Ok(())
    }

    fn sas(&self) -> Result<(String, String, String, String), DomainError> {
        let digest = sha256(&[b"sas", &self.password]);
        let emoji = |index: usize| format!("e{}", digest[index] % 64);
        Ok((emoji(0), emoji(1), emoji(2), emoji(3)))
    }

    fn encrypt_message(&self, payload: &Map<String, Value>) -> Result<Vec<u8>, DomainError> {
        Ok(serde_json::to_vec(payload).expect("json"))
    }

    fn decrypt_message(&self, frame: &[u8]) -> Result<Map<String, Value>, DomainError> {
        match serde_json::from_slice::<Value>(frame) {
            Ok(Value::Object(map)) => Ok(map),
            _ => Err(integrity("message")),
        }
    }
}

fn transcript_hash(transcript: &FallbackTranscript) -> Vec<u8> {
    sha256(&[
        transcript.request_id.as_bytes(),
        &transcript.guest_device_public_key,
        &transcript.guest_ephemeral_public_key,
        &transcript.host_ephemeral_public_key,
    ])
}

/// Ephemeral-key stand-in: the SAS and the grant tag depend only on the shared transcript.
struct FakeFallbackKeys {
    public_key: Vec<u8>,
}

impl FallbackPairingKeysPort for FakeFallbackKeys {
    fn public_key(&self) -> Vec<u8> {
        self.public_key.clone()
    }

    fn commitment(&self, device_public_key: &[u8], request_id: &str) -> String {
        fake_commitment(&self.public_key, device_public_key, request_id)
    }

    fn sas_with(
        &self,
        _peer_public_key: &[u8],
        transcript: &FallbackTranscript,
    ) -> Result<(String, String, String, String), DomainError> {
        let digest = transcript_hash(transcript);
        let emoji = |index: usize| format!("e{}", digest[index] % 64);
        Ok((emoji(0), emoji(1), emoji(2), emoji(3)))
    }

    fn sas_number_with(&self, _peer_public_key: &[u8], transcript: &FallbackTranscript) -> Result<u8, DomainError> {
        Ok(10 + transcript_hash(transcript)[4] % 90)
    }

    fn grant_key_with(&self, _peer_public_key: &[u8], transcript: &FallbackTranscript) -> Result<Vec<u8>, DomainError> {
        Ok(transcript_hash(transcript))
    }

    fn seal_grant(
        &self,
        _peer_public_key: &[u8],
        sealed_keyring: &[u8],
        transcript: &FallbackTranscript,
    ) -> Result<Vec<u8>, DomainError> {
        Ok(frame(&[&transcript_hash(transcript), sealed_keyring]))
    }

    fn open_grant(
        &self,
        _peer_public_key: &[u8],
        grant: &[u8],
        transcript: &FallbackTranscript,
    ) -> Result<Vec<u8>, DomainError> {
        let parts = unframe(grant, 2).ok_or_else(|| integrity("grant"))?;
        if parts[0] != transcript_hash(transcript) {
            return Err(integrity("grant"));
        }
        Ok(parts[1].clone())
    }
}

fn fake_commitment(eph_pub: &[u8], device_public_key: &[u8], request_id: &str) -> String {
    URL_SAFE_NO_PAD.encode(sha256(&[eph_pub, device_public_key, request_id.as_bytes()]))
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FakePairingCrypto;

impl PairingCryptoFactoryPort for FakePairingCrypto {
    fn host_session(&self, password: &[u8]) -> Box<dyn PairingCryptoSessionPort> {
        Box::new(FakePairingSession {
            password: password.to_vec(),
            role: PairingRole::Host,
            finished: Mutex::new(false),
        })
    }

    fn guest_session(&self, password: &[u8]) -> Box<dyn PairingCryptoSessionPort> {
        Box::new(FakePairingSession {
            password: password.to_vec(),
            role: PairingRole::Guest,
            finished: Mutex::new(false),
        })
    }

    fn fallback_keys(&self) -> Box<dyn FallbackPairingKeysPort> {
        Box::new(FakeFallbackKeys {
            public_key: random_bytes(),
        })
    }
}

pub fn fake_verify_commitment() -> CommitmentVerifier {
    Arc::new(
        |commitment: &str, eph_pub: &[u8], device_public_key: &[u8], request_id: &str| {
            fake_commitment(eph_pub, device_public_key, request_id) == commitment
        },
    )
}

// Assembled devices ----------------------------------------------------------------------------------

pub struct UnitDevice {
    pub vault: Arc<MemoryVault>,
    pub account: Arc<StubAccount>,
    pub transport: Arc<MemoryTransport>,
    pub devices: Arc<MemoryDevices>,
    pub service: PairingService,
}

pub struct UnitDeviceOptions {
    pub keyring: Option<VaultKeyring>,
    pub authorized: bool,
    pub transport: Option<Arc<MemoryTransport>>,
    pub timeouts: PairingTimeouts,
    pub name: String,
    pub sync_state: Option<Arc<MemorySyncState>>,
}

impl Default for UnitDeviceOptions {
    fn default() -> Self {
        Self {
            keyring: None,
            authorized: true,
            transport: None,
            timeouts: unit_timeouts(),
            name: "Equipo · Linux".to_owned(),
            sync_state: None,
        }
    }
}

pub fn make_unit_device(relay: Arc<MemoryRelay>, options: UnitDeviceOptions) -> UnitDevice {
    let account = Arc::new(StubAccount::new(options.authorized));
    let vault = Arc::new(MemoryVault::with_account(options.keyring, Some(Arc::clone(&account))));
    let transport = options.transport.unwrap_or_default();
    let devices = Arc::new(MemoryDevices::default());
    let service = PairingService::new(PairingDeps {
        relay,
        crypto: Arc::new(FakePairingCrypto),
        vault_crypto: Arc::new(FakeVaultCrypto),
        vault: vault.clone(),
        account: account.clone(),
        transport: transport.clone(),
        devices: devices.clone(),
        verify_commitment: fake_verify_commitment(),
        local_device: LocalDeviceInfo {
            name: options.name,
            platform: DevicePlatform::Linux,
            app_version: "0.1.0".to_owned(),
        }
        .into(),
        sync_state: options
            .sync_state
            .map(|state| state as Arc<dyn SyncStateRepositoryPort>),
        timeouts: Some(options.timeouts),
        clock: None,
        notifier: None,
        phone: None,
    });
    UnitDevice {
        vault,
        account,
        transport,
        devices,
        service,
    }
}

// Logs -----------------------------------------------------------------------------------------------

/// Records every `tracing` event (target and rendered fields) while installed with `tracing::subscriber::set_default`.
/// `#[tokio::test]` runs spawned tasks on the test thread, so the thread-local default sees them too.
#[derive(Clone, Default)]
pub struct LogCapture {
    pub lines: Arc<Mutex<Vec<String>>>,
}

struct LineVisitor(String);

impl tracing::field::Visit for LineVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0.push_str(&format!(" {value:?}"));
        } else {
            self.0.push_str(&format!(" {}={value:?}", field.name()));
        }
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "message" {
            self.0.push_str(&format!(" {value}"));
        } else {
            self.0.push_str(&format!(" {}={value}", field.name()));
        }
    }
}

impl LogCapture {
    /// Install as the thread-local subscriber.
    ///
    /// With a single live dispatcher, tracing-core takes a lock-free shortcut: a callsite first hit on another test
    /// thread computes its interest from that thread's default (none, so `never`) and caches it, after this capture
    /// was installed, dropping our events. A second dispatcher kept alive for the whole process turns that shortcut
    /// off, so every registration asks all live dispatchers, this capture included.
    pub fn install(&self) -> tracing::subscriber::DefaultGuard {
        static KEEP_REGISTRY_SHARED: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
        KEEP_REGISTRY_SHARED.get_or_init(|| tracing::Dispatch::new(Silent));
        let guard = tracing::subscriber::set_default(self.clone());
        tracing::callsite::rebuild_interest_cache();
        guard
    }

    pub fn text(&self) -> String {
        self.lines.lock().join("\n")
    }
}

/// Records nothing; asks to be consulted per event so it never caches a callsite as `never`.
struct Silent;

impl tracing::Subscriber for Silent {
    fn register_callsite(&self, _metadata: &'static tracing::Metadata<'static>) -> tracing::subscriber::Interest {
        tracing::subscriber::Interest::sometimes()
    }

    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        false
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, _event: &tracing::Event<'_>) {}

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

impl tracing::Subscriber for LogCapture {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut visitor = LineVisitor(event.metadata().target().to_owned());
        event.record(&mut visitor);
        self.lines.lock().push(visitor.0);
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

#[cfg(test)]
mod log_capture_tests {
    use super::LogCapture;

    fn emit(marker: &str) {
        tracing::info!(target: "bento.log_capture_probe", "probe {marker}");
    }

    #[test]
    fn events_survive_a_callsite_first_hit_on_another_thread() {
        let logs = LogCapture::default();
        let _guard = logs.install();
        // Another test thread, with no subscriber of its own, is the first to hit the shared callsite.
        std::thread::spawn(|| emit("elsewhere")).join().unwrap();
        emit("here");
        assert!(logs.text().contains("probe here"), "{}", logs.text());
        assert!(!logs.text().contains("elsewhere"));
    }
}
