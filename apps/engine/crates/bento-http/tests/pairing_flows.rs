//! Two in-process devices pairing over the fake Telegram cloud: the Sync-channel fallback (commit-then-reveal, no
//! relay) and the relay flow over a WebSocket relay double.
//!
//! Each device has its own key store, SQLite catalog and
//! `PairingService`, and shares one fake cloud directory; the real `VaultCrypto`, `PairingCryptoFactory`,
//! `WebSocketPairingRelay` and `SQLiteDeviceRepository` are used.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use bento_adapters::db::Database;
use bento_adapters::fake_telegram::cloud::{Clock, FakeTelegramCloud};
use bento_adapters::fake_telegram::options::{FAKE_LOGIN_CODE, FakeTelegramOptions};
use bento_adapters::pairing::{WebSocketPairingRelay, WebSocketPairingRelayOptions};
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_adapters::security::phone_mailbox::PhoneMailboxCrypto;
use bento_adapters::security::{
    FallbackPairingKeys, InMemoryKeyStore, PairingCryptoFactory, VaultCrypto, verify_commitment,
};
use bento_application::devices::telegram_device_model;
use bento_application::pairing::core::PairingDeps;
use bento_application::pairing::{
    LocalDeviceInfo, PairingService, PairingTimeouts, PairingView, PhoneDeps, b64url_decode, b64url_encode,
};
use bento_domain::account::{AcceptedLogin, AccountStatus, LoginStep, TelegramAuthorization};
use bento_domain::devices::{Device, DevicePlatform};
use bento_domain::errors::DomainError;
use bento_domain::pairing::{PairingCode, PairingRole, PairingState, PairingTransport, PairingVaultInfo};
use bento_domain::security::{DeviceIdentity, VaultKeyring};
use bento_domain::sync::{SyncMessageKind, SyncMessageRef};
use bento_domain::telegram::InboxItem;
use bento_domain::vault::{VaultHeader, VaultLayout, VaultState, VaultStatus};
use bento_infrastructure::runtime::{FakeTelegramRuntimeOptions, TelegramRuntime, create_fake_telegram_runtime};
use bento_ports::device::{NotifierEvent, NotifierPort};
use bento_ports::key_store::{DEVICE_IDENTITY, KeyStorePort, VAULT_KEYRING};
use bento_ports::pairing::{DeviceRepositoryPort, MailboxItem, PhoneMailboxPort, PushTarget};
use bento_ports::security::FallbackTranscript;
use bento_ports::security::PhoneMailboxCryptoPort;
use bento_ports::telegram::{OnChannel, TelegramAccountPort, VaultTransportPort};
use bento_ports::vault::{HeaderMutation, VaultContext, VaultSessionPort};

const VAULT_ID: &str = "vlt_pairingtest";
/// The fake account's phone number, as typed and as digits.
const ACCOUNT_PHONE: &str = "+57 300 000 0001";
const ACCOUNT_DIGITS: &str = "573000000001";

fn fast() -> PairingTimeouts {
    PairingTimeouts {
        step: 5.0,
        login_token_wait: 5.0,
        login_poll_interval: 0.05,
        authorization_grace: 2.0,
        fallback_poll_interval: 0.05,
        review_wait: 3.0,
        cleanup: 2.0,
        ..PairingTimeouts::default()
    }
}

fn not_authorized() -> DomainError {
    DomainError::simple("telegram_not_authorized", "Not signed in")
}

fn sas_vec(sas: (String, String, String, String)) -> Vec<String> {
    vec![sas.0, sas.1, sas.2, sas.3]
}

async fn sleep(seconds: f64) {
    tokio::time::sleep(Duration::from_secs_f64(seconds)).await;
}

// Vault session double ---------------------------------------------------------------------------------

/// `VaultSessionPort` double: keyring and layout in memory/the key store, header in the fake Sync channel.
struct FakeVaultSession {
    runtime: TelegramRuntime,
    key_store: Arc<InMemoryKeyStore>,
    crypto: Arc<VaultCrypto>,
    devices: Arc<SQLiteDeviceRepository>,
    name: String,
    layout: Mutex<Option<VaultLayout>>,
    installs: Mutex<Vec<(VaultLayout, VaultKeyring)>>,
}

impl FakeVaultSession {
    fn layout(&self) -> Option<VaultLayout> {
        self.layout.lock().unwrap().clone()
    }

    fn installs(&self) -> usize {
        self.installs.lock().unwrap().len()
    }

    async fn authorized(&self) -> bool {
        self.runtime.account.status().await.unwrap().authorized()
    }

    async fn keyring(&self) -> Option<VaultKeyring> {
        let raw = self.key_store.get(VAULT_KEYRING).await.unwrap()?;
        Some(self.crypto.keyring_from_bytes(&raw).unwrap())
    }

    /// First device: channels, keyring and a signed header with a recovery wrap.
    async fn create_vault(&self, vault_id: &str) {
        let layout = self.runtime.transport.create_vault(vault_id, None).await.unwrap();
        let keyring = self.crypto.generate_keyring(vault_id).unwrap();
        let recovery_code = self.crypto.generate_recovery_code();
        let mut header = VaultHeader {
            vault_id: vault_id.to_owned(),
            created_at: Utc::now(),
            layout: layout.clone(),
            current_epoch: keyring.current_epoch,
            recovery: self.crypto.wrap_for_recovery(&keyring, &recovery_code).unwrap(),
            snapshot: None,
            mac: None,
        };
        header.mac = Some(
            self.crypto
                .header_mac(&keyring, &header.canonical_unsigned_bytes())
                .unwrap(),
        );
        self.runtime
            .transport
            .publish_header_text(&layout, &header.to_json())
            .await
            .unwrap();
        self.install(&layout, &keyring).await.unwrap();
    }
}

#[async_trait]
impl VaultSessionPort for FakeVaultSession {
    async fn status(&self) -> Result<VaultStatus, DomainError> {
        if !self.authorized().await {
            return Ok(VaultStatus::new(VaultState::SignedOut));
        }
        if let (Some(_), Some(layout)) = (self.keyring().await, self.layout()) {
            return Ok(VaultStatus {
                vault_id: Some(layout.vault_id),
                ..VaultStatus::new(VaultState::Ready)
            });
        }
        let layouts = self.runtime.transport.find_vaults().await?;
        Ok(match layouts.first() {
            None => VaultStatus::new(VaultState::NoVault),
            Some(layout) => VaultStatus {
                vault_id: Some(layout.vault_id.clone()),
                ..VaultStatus::new(VaultState::Locked)
            },
        })
    }

    async fn current(&self) -> Result<Option<VaultContext>, DomainError> {
        let account = self.runtime.account.status().await?;
        let (Some(keyring), Some(layout)) = (self.keyring().await, self.layout()) else {
            return Ok(None);
        };
        let Some(user) = account.account.clone().filter(|_| account.authorized()) else {
            return Ok(None);
        };
        Ok(Some(VaultContext::personal(
            layout,
            keyring,
            self.device_identity().await?,
            user,
        )))
    }

    async fn require(&self) -> Result<VaultContext, DomainError> {
        if let Some(context) = self.current().await? {
            return Ok(context);
        }
        if !self.authorized().await {
            return Err(not_authorized());
        }
        if self.runtime.transport.find_vaults().await?.is_empty() {
            return Err(DomainError::vault_not_found());
        }
        Err(DomainError::vault_locked())
    }

    async fn device_identity(&self) -> Result<DeviceIdentity, DomainError> {
        match self.key_store.get(DEVICE_IDENTITY).await? {
            Some(raw) => self.crypto.device_identity_from_bytes(&raw),
            None => {
                let identity = self.crypto.generate_device_identity();
                self.key_store
                    .put(DEVICE_IDENTITY, &self.crypto.device_identity_to_bytes(&identity)?)
                    .await?;
                Ok(identity)
            }
        }
    }

    async fn install(&self, layout: &VaultLayout, keyring: &VaultKeyring) -> Result<VaultStatus, DomainError> {
        if !self.authorized().await {
            return Err(not_authorized());
        }
        *self.layout.lock().unwrap() = Some(layout.clone());
        self.key_store
            .put(VAULT_KEYRING, &self.crypto.keyring_to_bytes(keyring)?)
            .await?;
        let identity = self.device_identity().await?;
        let mut device = Device::new(
            identity.device_id.clone(),
            self.name.clone(),
            DevicePlatform::Linux,
            b64url_encode(&identity.public_key),
            Utc::now(),
        );
        device.current = true;
        self.devices.save(&device).await?;
        self.installs.lock().unwrap().push((layout.clone(), keyring.clone()));
        Ok(VaultStatus {
            vault_id: Some(layout.vault_id.clone()),
            ..VaultStatus::new(VaultState::Bootstrapping)
        })
    }

    async fn update_keyring(&self, keyring: &VaultKeyring) -> Result<(), DomainError> {
        if let Some(current) = self.keyring().await {
            assert!(
                current.keys.keys().all(|epoch| keyring.keys.contains_key(epoch)),
                "rotated keyrings keep every older epoch"
            );
        }
        self.key_store
            .put(VAULT_KEYRING, &self.crypto.keyring_to_bytes(keyring)?)
            .await
    }

    async fn read_header(&self) -> Result<Option<VaultHeader>, DomainError> {
        let Some(layout) = self.layout() else {
            return Ok(None);
        };
        let Some(text) = self.runtime.transport.read_header_text(&layout).await? else {
            return Ok(None);
        };
        let header = VaultHeader::from_json(&text)?;
        let Some(keyring) = self.keyring().await else {
            return Ok(Some(header));
        };
        // A header is MACed with the epoch it declares; after a local rotation that is older than ours.
        if !keyring.keys.contains_key(&header.current_epoch) {
            return Ok(None);
        }
        let at_epoch = VaultKeyring {
            current_epoch: header.current_epoch,
            ..keyring
        };
        if !self
            .crypto
            .verify_header_mac(&at_epoch, &header.canonical_unsigned_bytes(), header.mac.as_deref())
        {
            return Ok(None);
        }
        Ok(Some(header))
    }

    async fn update_header(&self, mutate: HeaderMutation<'_>) -> Result<VaultHeader, DomainError> {
        let header = self.read_header().await?.expect("a readable header");
        let layout = self.layout().expect("an installed layout");
        let keyring = self.keyring().await.expect("a keyring");
        let mut signed = mutate(header);
        signed.mac = Some(self.crypto.header_mac(&keyring, &signed.canonical_unsigned_bytes())?);
        self.runtime
            .transport
            .publish_header_text(&layout, &signed.to_json())
            .await?;
        Ok(signed)
    }
}

// Account spy -------------------------------------------------------------------------------------------

/// Wraps a `TelegramAccountPort`, recording accepted login tokens and optionally failing them.
struct AccountSpy {
    inner: Arc<dyn TelegramAccountPort>,
    accept_error: Mutex<Option<DomainError>>,
    accepted_tokens: Mutex<Vec<Vec<u8>>>,
    /// The account's phone number (digits) as Telegram would report it once signed in.
    phone: Mutex<Option<String>>,
}

impl AccountSpy {
    fn accepted(&self) -> Vec<Vec<u8>> {
        self.accepted_tokens.lock().unwrap().clone()
    }

    fn fail_accepts(&self, error: DomainError) {
        *self.accept_error.lock().unwrap() = Some(error);
    }
}

#[async_trait]
impl TelegramAccountPort for AccountSpy {
    async fn status(&self) -> Result<AccountStatus, DomainError> {
        self.inner.status().await
    }
    async fn start_qr_login(&self) -> Result<AccountStatus, DomainError> {
        self.inner.start_qr_login().await
    }
    async fn poll_login(&self) -> Result<AccountStatus, DomainError> {
        self.inner.poll_login().await
    }
    async fn start_phone_login(&self, phone: &str) -> Result<AccountStatus, DomainError> {
        self.inner.start_phone_login(phone).await
    }
    async fn submit_code(&self, code: &str) -> Result<AccountStatus, DomainError> {
        self.inner.submit_code(code).await
    }
    async fn submit_password(&self, password: &str) -> Result<AccountStatus, DomainError> {
        self.inner.submit_password(password).await
    }
    async fn accept_login_token(&self, token: &[u8]) -> Result<AcceptedLogin, DomainError> {
        self.accepted_tokens.lock().unwrap().push(token.to_vec());
        let failure = self.accept_error.lock().unwrap().clone();
        match failure {
            Some(error) => Err(error),
            None => self.inner.accept_login_token(token).await,
        }
    }
    async fn list_authorizations(&self) -> Result<Vec<TelegramAuthorization>, DomainError> {
        self.inner.list_authorizations().await
    }
    async fn terminate_authorization(&self, authorization_hash: i64) -> Result<(), DomainError> {
        self.inner.terminate_authorization(authorization_hash).await
    }
    async fn log_out(&self) -> Result<(), DomainError> {
        self.inner.log_out().await
    }
    async fn avatar_jpeg(&self) -> Result<Option<Vec<u8>>, DomainError> {
        self.inner.avatar_jpeg().await
    }
    async fn account_phone(&self) -> Result<Option<String>, DomainError> {
        if !self.inner.status().await?.authorized() {
            return Ok(None);
        }
        Ok(self.phone.lock().unwrap().clone())
    }
}

// Phone mailbox ----------------------------------------------------------------------------------------

/// The relay's phone mailboxes, in memory and shared by every device of a test.
#[derive(Default)]
struct MemoryMailbox {
    requests: Mutex<HashMap<String, Vec<MailboxItem>>>,
    registrations: Mutex<HashMap<(String, String), Option<PushTarget>>>,
}

#[async_trait]
impl PhoneMailboxPort for MemoryMailbox {
    async fn register(
        &self,
        bucket: &str,
        device: &str,
        _secret: &str,
        push: Option<&PushTarget>,
    ) -> Result<(), DomainError> {
        self.registrations
            .lock()
            .unwrap()
            .insert((bucket.to_owned(), device.to_owned()), push.cloned());
        Ok(())
    }
    async fn unregister(&self, bucket: &str, device: &str, _secret: &str) -> Result<(), DomainError> {
        self.registrations
            .lock()
            .unwrap()
            .remove(&(bucket.to_owned(), device.to_owned()));
        Ok(())
    }
    async fn post(&self, bucket: &str, sealed: &str) -> Result<(), DomainError> {
        let mut requests = self.requests.lock().unwrap();
        let items = requests.entry(bucket.to_owned()).or_default();
        items.push(MailboxItem {
            id: format!("req_{}", items.len()),
            sealed: sealed.to_owned(),
        });
        Ok(())
    }
    async fn list(&self, bucket: &str) -> Result<Vec<MailboxItem>, DomainError> {
        Ok(self.requests.lock().unwrap().get(bucket).cloned().unwrap_or_default())
    }
}

// Transport hook ---------------------------------------------------------------------------------------

/// Delegating `VaultTransportPort` that can post a queued text just before this device's next `pair_offer`
/// (the same race the fallback post can hit).
struct HookedTransport {
    inner: Arc<dyn VaultTransportPort>,
    before_offer: Mutex<Option<String>>,
}

#[async_trait]
impl VaultTransportPort for HookedTransport {
    async fn find_vaults(&self) -> Result<Vec<VaultLayout>, DomainError> {
        self.inner.find_vaults().await
    }
    async fn create_vault(&self, vault_id: &str, on_channel: Option<OnChannel>) -> Result<VaultLayout, DomainError> {
        self.inner.create_vault(vault_id, on_channel).await
    }
    async fn read_header_text(&self, layout: &VaultLayout) -> Result<Option<String>, DomainError> {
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
        let is_offer = serde_json::from_str::<Value>(text)
            .ok()
            .is_some_and(|value| value["bento"] == "pair_offer");
        if is_offer {
            let queued = self.before_offer.lock().unwrap().take();
            if let Some(queued) = queued {
                self.inner.post_sync_text(layout, kind, &queued).await?;
            }
        }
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
        self.inner.react_inbox_item(layout, message_id, emoji).await
    }
    async fn delete_inbox_items(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
        self.inner.delete_inbox_items(layout, message_ids).await
    }
}

// Notifier ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct RecordingNotifier(Mutex<Vec<NotifierEvent>>);

impl NotifierPort for RecordingNotifier {
    fn emit(&self, event: NotifierEvent) {
        self.0.lock().unwrap().push(event);
    }
}

// Manual clock -----------------------------------------------------------------------------------------

#[derive(Clone)]
struct ManualClock(Arc<AtomicU64>);

impl ManualClock {
    fn new() -> Self {
        let now = Utc::now().timestamp_millis() as f64 / 1000.0;
        Self(Arc::new(AtomicU64::new(now.to_bits())))
    }

    fn advance(&self, seconds: f64) {
        let current = f64::from_bits(self.0.load(Ordering::SeqCst));
        self.0.store((current + seconds).to_bits(), Ordering::SeqCst);
    }

    fn clock(&self) -> Clock {
        let cell = Arc::clone(&self.0);
        Arc::new(move || f64::from_bits(cell.load(Ordering::SeqCst)))
    }
}

// Pairing device ---------------------------------------------------------------------------------------

#[derive(Default)]
struct DeviceOptions {
    relay_url: String,
    timeouts: Option<PairingTimeouts>,
    clock: Option<ManualClock>,
    notifier: Option<Arc<RecordingNotifier>>,
    mailbox: Option<Arc<MemoryMailbox>>,
}

/// One Bento instance: its own key store and SQLite catalog, sharing the fake cloud directory.
struct PairingDevice {
    runtime: TelegramRuntime,
    account: Arc<AccountSpy>,
    vault: Arc<FakeVaultSession>,
    devices: Arc<SQLiteDeviceRepository>,
    crypto: Arc<VaultCrypto>,
    key_store: Arc<InMemoryKeyStore>,
    transport: Arc<HookedTransport>,
    pairing: PairingService,
    identity: DeviceIdentity,
}

impl PairingDevice {
    fn device_id(&self) -> String {
        self.identity.device_id.clone()
    }

    async fn sign_in(&self) {
        self.runtime.account.start_phone_login(ACCOUNT_PHONE).await.unwrap();
        let status = self.runtime.account.submit_code(FAKE_LOGIN_CODE).await.unwrap();
        assert!(status.authorized());
    }

    async fn get(&self, pairing_id: &str) -> PairingView {
        self.pairing.get(pairing_id).await.unwrap()
    }

    async fn wait_for(&self, pairing_id: &str, state: PairingState) -> PairingView {
        wait_for_state(&self.pairing, pairing_id, state).await
    }
}

/// The number the new device shows (what the person reads there and types on the host).
async fn number_of(guest: &PairingDevice, guest_id: &str) -> Option<u8> {
    guest.get(guest_id).await.session.sas_number
}

fn make_pairing_device(root: &Path, name: &str, options: DeviceOptions) -> PairingDevice {
    let data_dir = root.join(name);
    std::fs::create_dir_all(&data_dir).unwrap();
    let crypto = Arc::new(VaultCrypto::default());
    let identity = crypto.generate_device_identity();
    let key_store = Arc::new(
        InMemoryKeyStore::new([(DEVICE_IDENTITY, crypto.device_identity_to_bytes(&identity).unwrap())]).unwrap(),
    );
    let telegram_options = FakeTelegramOptions {
        device_model: telegram_device_model(&identity.device_id),
        platform: "linux".to_owned(),
        app_name: "Bento test".to_owned(),
        manual_login: true,
        ..FakeTelegramOptions::default()
    };
    let runtime = create_fake_telegram_runtime(
        root.join("cloud"),
        key_store.clone() as Arc<dyn KeyStorePort>,
        FakeTelegramRuntimeOptions {
            options: Some(telegram_options),
            clock: options.clock.as_ref().map(ManualClock::clock),
            ..FakeTelegramRuntimeOptions::default()
        },
    );
    let account = Arc::new(AccountSpy {
        inner: runtime.account.clone(),
        accept_error: Mutex::new(None),
        accepted_tokens: Mutex::new(Vec::new()),
        phone: Mutex::new(Some(ACCOUNT_DIGITS.to_owned())),
    });
    let database = Database::open(data_dir.join("bento.sqlite3")).unwrap();
    let devices = Arc::new(SQLiteDeviceRepository::new(database));
    let vault = Arc::new(FakeVaultSession {
        runtime: runtime.clone(),
        key_store: key_store.clone(),
        crypto: crypto.clone(),
        devices: devices.clone(),
        name: format!("{name} · Linux"),
        layout: Mutex::new(None),
        installs: Mutex::new(Vec::new()),
    });
    let transport = Arc::new(HookedTransport {
        inner: runtime.transport.clone(),
        before_offer: Mutex::new(None),
    });
    let pairing = PairingService::new(PairingDeps {
        relay: Arc::new(WebSocketPairingRelay::new(
            &options.relay_url,
            WebSocketPairingRelayOptions {
                open_timeout: 5.0,
                health_timeout: 2.0,
            },
        )),
        crypto: Arc::new(PairingCryptoFactory::default()),
        vault_crypto: crypto.clone(),
        vault: vault.clone(),
        account: account.clone(),
        transport: transport.clone(),
        devices: devices.clone(),
        verify_commitment: Arc::new(verify_commitment),
        local_device: LocalDeviceInfo {
            name: format!("{name} · Linux"),
            platform: DevicePlatform::Linux,
            app_version: "0.1.0".to_owned(),
        }
        .into(),
        sync_state: None,
        timeouts: Some(options.timeouts.unwrap_or_else(fast)),
        clock: None,
        notifier: options.notifier.map(|notifier| notifier as Arc<dyn NotifierPort>),
        phone: options.mailbox.map(|mailbox| PhoneDeps {
            mailbox: mailbox as Arc<dyn PhoneMailboxPort>,
            crypto: Arc::new(PhoneMailboxCrypto::with_iterations(10)),
            key_store: key_store.clone() as Arc<dyn KeyStorePort>,
        }),
    });
    PairingDevice {
        runtime,
        account,
        vault,
        devices,
        crypto,
        key_store,
        transport,
        pairing,
        identity,
    }
}

async fn wait_for_state(pairing: &PairingService, pairing_id: &str, target: PairingState) -> PairingView {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let view = pairing.get(pairing_id).await.unwrap();
        let state = view.session.state;
        if state == target {
            return view;
        }
        assert!(
            Instant::now() < deadline,
            "pairing stayed in {state:?} (error {:?})",
            view.session.error_code
        );
        assert!(
            !state.terminal(),
            "pairing ended in {state:?} ({:?}) instead of {target:?}",
            view.session.error_code
        );
        sleep(0.02).await;
    }
}

/// Runs `body` and always closes both pairing services afterwards.
async fn closing<F: Future<Output = ()>>(devices: &[&PairingDevice], body: F) {
    let outcome = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(body)).await;
    for device in devices {
        device.pairing.close().await;
    }
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

fn cloud(root: &Path) -> FakeTelegramCloud {
    FakeTelegramCloud::new(root.join("cloud"))
}

/// Every pairing text (`bento: pair_*`) in the Sync channel, oldest first.
fn pairing_texts(root: &Path, sync_channel_id: i64) -> Vec<Value> {
    let (_, messages) = cloud(root).read_chat(sync_channel_id, None).unwrap();
    messages
        .into_iter()
        .filter(|message| message.media.is_none())
        .filter_map(|message| message.text)
        .filter_map(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(|payload| payload["bento"].as_str().is_some_and(|kind| kind.starts_with("pair_")))
        .collect()
}

async fn wait_for_text(root: &Path, sync_channel_id: i64, kind: &str) -> Value {
    for _ in 0..300 {
        if let Some(found) = pairing_texts(root, sync_channel_id)
            .into_iter()
            .find(|item| item["bento"] == kind)
        {
            return found;
        }
        sleep(0.01).await;
    }
    panic!("no {kind} was posted");
}

async fn post_pairing(device: &PairingDevice, layout: &VaultLayout, payload: &Value) {
    device
        .runtime
        .transport
        .post_sync_text(layout, SyncMessageKind::Pairing, &payload.to_string())
        .await
        .unwrap();
}

fn transcript(request_id: &str, device_key: &[u8], guest_eph: &[u8], host_eph: &[u8]) -> FallbackTranscript {
    FallbackTranscript {
        request_id: request_id.to_owned(),
        guest_device_public_key: device_key.to_vec(),
        guest_ephemeral_public_key: guest_eph.to_vec(),
        host_ephemeral_public_key: host_eph.to_vec(),
    }
}

/// A header MACed with `keyring` instead of the vault's, published as the pinned header.
async fn pin_header_signed_with(device: &PairingDevice, layout: &VaultLayout, keyring: &VaultKeyring) {
    let text = device
        .runtime
        .transport
        .read_header_text(layout)
        .await
        .unwrap()
        .unwrap();
    let mut header = VaultHeader::from_json(&text).unwrap();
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
}

// Sync-channel fallback --------------------------------------------------------------------------------

async fn fallback_devices(root: &Path) -> (PairingDevice, PairingDevice) {
    fallback_devices_with(root, DeviceOptions::default()).await
}

async fn fallback_devices_with(root: &Path, host_options: DeviceOptions) -> (PairingDevice, PairingDevice) {
    let host = make_pairing_device(root, "host", host_options);
    let guest = make_pairing_device(root, "guest", DeviceOptions::default());
    host.sign_in().await;
    host.vault.create_vault(VAULT_ID).await;
    guest.sign_in().await;
    (host, guest)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fallback_pairing_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (host, guest) = fallback_devices(root).await;
    closing(&[&host, &guest], async {
        assert_eq!(guest.vault.status().await.unwrap().state, VaultState::Locked);
        let requested = guest.pairing.request_access().await.unwrap();
        assert_eq!(requested.session.role, PairingRole::Guest);
        assert_eq!(requested.session.transport, PairingTransport::Telegram);
        assert_eq!(requested.session.state, PairingState::Waiting);
        let guest_id = requested.session.id.clone();

        let requests = host.pairing.list_requests().await.unwrap();
        let listed: Vec<_> = requests
            .iter()
            .map(|item| (item.device_name.clone(), item.platform))
            .collect();
        assert_eq!(listed, vec![("guest · Linux".to_owned(), DevicePlatform::Linux)]);
        let reviewed = host.pairing.review_request(&requests[0].id).await.unwrap();
        assert_eq!(reviewed.session.state, PairingState::AwaitingApproval);
        assert_eq!(reviewed.session.peer.as_ref().unwrap().device_name, "guest · Linux");

        let guest_view = guest.wait_for(&guest_id, PairingState::AwaitingApproval).await;
        assert_eq!(guest_view.session.sas, reviewed.session.sas);
        assert_eq!(reviewed.session.sas.as_ref().unwrap().len(), 4);
        let layout = host.vault.layout().unwrap();
        let header_text = host.runtime.transport.read_header_text(&layout).await.unwrap().unwrap();
        assert_eq!(
            guest_view.session.vault,
            Some(PairingVaultInfo {
                created_at: Some(VaultHeader::from_json(&header_text).unwrap().created_at),
                devices_count: Some(1),
            })
        );
        assert_eq!(reviewed.session.vault, None, "only the guest shows vault details");

        // Number confirmation: the guest shows the number, the host asks for it and never shows it.
        let number = guest_view.session.sas_number.expect("the guest shows a number");
        assert!((10..=99).contains(&number));
        assert_eq!(reviewed.session.sas_number, None, "the host never shows the number");
        assert!(reviewed.session.number_entry, "the host asks for the number");
        assert!(!guest_view.session.number_entry, "only the host asks for it");
        let missing = host.pairing.approve_request(&requests[0].id, None).await.unwrap_err();
        assert_eq!(missing.code, "validation_failed");
        assert!(!guest_view.session.host_approved);

        let approving = host
            .pairing
            .approve_request(&requests[0].id, Some(number))
            .await
            .unwrap();
        assert!(matches!(
            approving.session.state,
            PairingState::Approving | PairingState::Completed
        ));
        host.wait_for(&reviewed.session.id, PairingState::Completed).await;

        // The grant is already in the channel, but the guest opens nothing until the user confirms here.
        sleep(0.3).await;
        let mut unconfirmed = guest.get(&guest_id).await;
        for _ in 0..50 {
            if unconfirmed.session.host_approved {
                break;
            }
            sleep(0.1).await;
            unconfirmed = guest.get(&guest_id).await;
        }
        assert_eq!(unconfirmed.session.state, PairingState::AwaitingApproval);
        assert!(
            unconfirmed.session.host_approved,
            "the guest says the other device approved"
        );
        assert_eq!(guest.vault.installs(), 0);
        let confirmed = guest.pairing.confirm(&guest_id).await.unwrap();
        assert!(matches!(
            confirmed.session.state,
            PairingState::Approving | PairingState::Bootstrapping | PairingState::Completed
        ));
        guest.wait_for(&guest_id, PairingState::Completed).await;

        assert!(guest.vault.keyring().await.is_some());
        assert!(guest.vault.keyring().await == host.vault.keyring().await);
        assert_eq!(guest.vault.status().await.unwrap().state, VaultState::Ready);
        let recorded = host.devices.get(&guest.device_id()).await.unwrap().unwrap();
        assert_eq!(recorded.public_key, b64url_encode(&guest.identity.public_key));
        assert!(host.pairing.list_requests().await.unwrap().is_empty());

        let texts = pairing_texts(root, layout.sync_channel_id);
        assert!(
            texts.is_empty(),
            "the guest deletes every pairing message of its request: {texts:?}"
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fallback_wrong_number_refuses_the_request() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (host, guest) = fallback_devices(root).await;
    closing(&[&host, &guest], async {
        let guest_id = guest.pairing.request_access().await.unwrap().session.id;
        let requests = host.pairing.list_requests().await.unwrap();
        let reviewed = host.pairing.review_request(&requests[0].id).await.unwrap();
        assert_eq!(reviewed.session.state, PairingState::AwaitingApproval);
        assert!(reviewed.session.number_entry);
        let number = guest
            .wait_for(&guest_id, PairingState::AwaitingApproval)
            .await
            .session
            .sas_number
            .unwrap();
        let wrong = if number == 99 { 98 } else { number + 1 };

        let refused = host
            .pairing
            .approve_request(&requests[0].id, Some(wrong))
            .await
            .unwrap();
        let refused = if refused.session.state.terminal() {
            refused
        } else {
            host.wait_for(&refused.session.id, PairingState::Failed).await
        };
        assert_eq!(refused.session.state, PairingState::Failed);
        assert_eq!(refused.session.error_code.as_deref(), Some("pairing_number_mismatch"));

        let failed = guest.wait_for(&guest_id, PairingState::Failed).await;
        assert_eq!(failed.session.error_code.as_deref(), Some("pairing_number_mismatch"));
        assert_eq!(guest.vault.installs(), 0);
        assert!(host.pairing.list_requests().await.unwrap().is_empty());
        assert!(host.devices.get(&guest.device_id()).await.unwrap().is_none());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fallback_requires_telegram_sign_in() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let host = make_pairing_device(root, "host", DeviceOptions::default());
    host.sign_in().await;
    host.vault.create_vault(VAULT_ID).await;
    let guest = make_pairing_device(root, "guest", DeviceOptions::default());
    closing(&[&host, &guest], async {
        let error = guest.pairing.request_access().await.unwrap_err();
        assert_eq!(error.code, "telegram_not_authorized");
        let paired = host.pairing.request_access().await.unwrap_err();
        assert_eq!(paired.code, "pairing_already_paired");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_rejects_a_reveal_that_does_not_match_the_commitment() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (host, guest) = fallback_devices(root).await;
    let layout = host.vault.layout().unwrap();
    closing(&[&host, &guest], async {
        // A forged request whose reveal uses a different ephemeral key than the one committed to.
        let committed = FallbackPairingKeys::new(None);
        let forged = FallbackPairingKeys::new(None);
        let request_id = "f".repeat(32);
        let public_key = guest.identity.public_key.clone();
        let request = json!({
            "bento": "pair_request",
            "v": 1,
            "request_id": request_id,
            "device_id": guest.device_id(),
            "device_name": "Intruso",
            "platform": "linux",
            "public_key": b64url_encode(&public_key),
            "commitment": committed.commitment(&public_key, &request_id).unwrap(),
        });
        post_pairing(&host, &layout, &request).await;
        let requests = host.pairing.list_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let reveal = json!({
            "bento": "pair_reveal",
            "v": 1,
            "request_id": request_id,
            "eph_pub": b64url_encode(&forged.public_key()),
        });
        let (view, ()) = tokio::join!(host.pairing.review_request(&requests[0].id), async {
            wait_for_text(root, layout.sync_channel_id, "pair_offer").await;
            post_pairing(&host, &layout, &reveal).await;
        });
        let mut view = view.unwrap();
        if !view.session.state.terminal() {
            view = host.wait_for(&view.session.id, PairingState::Failed).await;
        }
        assert_eq!(view.session.state, PairingState::Failed);
        assert_eq!(view.session.error_code.as_deref(), Some("pairing_commitment_mismatch"));
        assert_eq!(view.session.sas, None);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rejected_request_ends_the_guest_session() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, guest) = fallback_devices(tmp.path()).await;
    closing(&[&host, &guest], async {
        let requested = guest.pairing.request_access().await.unwrap();
        let requests = host.pairing.list_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        host.pairing.review_request(&requests[0].id).await.unwrap();
        let rejected = host.pairing.reject_request(&requests[0].id).await.unwrap();
        assert_eq!(rejected.session.state, PairingState::Rejected);
        guest.wait_for(&requested.session.id, PairingState::Rejected).await;
        assert!(host.pairing.list_requests().await.unwrap().is_empty());
        assert_eq!(guest.vault.status().await.unwrap().state, VaultState::Locked);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rejecting_an_unreviewed_request() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (host, guest) = fallback_devices(root).await;
    closing(&[&host, &guest], async {
        let requested = guest.pairing.request_access().await.unwrap();
        let requests = host.pairing.list_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let rejected = host.pairing.reject_request(&requests[0].id).await.unwrap();
        assert_eq!(rejected.session.state, PairingState::Rejected);
        assert_eq!(rejected.session.role, PairingRole::Host);
        assert_eq!(rejected.session.peer.as_ref().unwrap().device_name, "guest · Linux");
        guest.wait_for(&requested.session.id, PairingState::Rejected).await;
        let gone = host.pairing.review_request(&requests[0].id).await.unwrap_err();
        assert_eq!(gone.code, "pairing_request_not_found");
        let layout = host.vault.layout().unwrap();
        let kinds: Vec<Value> = pairing_texts(root, layout.sync_channel_id)
            .into_iter()
            .map(|text| text["bento"].clone())
            .collect();
        assert_eq!(kinds, vec![json!("pair_reject")], "the guest removed its own request");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guest_ignores_a_grant_forged_by_a_channel_writer() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (host, guest) = fallback_devices(root).await;
    let layout = host.vault.layout().unwrap();
    closing(&[&host, &guest], async {
        let requested = guest.pairing.request_access().await.unwrap();
        let guest_id = requested.session.id.clone();
        let requests = host.pairing.list_requests().await.unwrap();
        let request_id = requests[0].id.clone();
        let reviewed = host.pairing.review_request(&request_id).await.unwrap();
        assert_eq!(reviewed.session.state, PairingState::AwaitingApproval);

        // Everything a channel writer can read: the request, the host offer, and the guest reveal.
        let texts: HashMap<String, Value> = pairing_texts(root, layout.sync_channel_id)
            .into_iter()
            .map(|item| (item["bento"].as_str().unwrap().to_owned(), item))
            .collect();
        let field = |kind: &str, name: &str| b64url_decode(texts[kind][name].as_str().unwrap(), 32).unwrap();
        let guest_eph = field("pair_reveal", "eph_pub");
        let host_eph = field("pair_offer", "eph_pub");
        let device_key = field("pair_request", "public_key");
        let attacker_keyring = guest.crypto.generate_keyring(&layout.vault_id).unwrap();
        // The attacker also pins a header MACed with its own keyring, so the header check alone would pass.
        let genuine_header = host.runtime.transport.read_header_text(&layout).await.unwrap().unwrap();
        pin_header_signed_with(&host, &layout, &attacker_keyring).await;
        let sealed = guest
            .crypto
            .seal_for_device(
                &device_key,
                &guest.crypto.keyring_to_bytes(&attacker_keyring).unwrap(),
                request_id.as_bytes(),
            )
            .unwrap();
        let intruder = FallbackPairingKeys::new(None);
        let forged = intruder
            .seal_grant(
                &guest_eph,
                &sealed,
                &transcript(&request_id, &device_key, &guest_eph, &intruder.public_key()),
            )
            .unwrap();
        for payload in [
            json!({"bento": "pair_grant", "v": 1, "request_id": request_id, "grant": b64url_encode(&forged)}),
            json!({"bento": "pair_grant", "v": 1, "request_id": request_id, "grant": b64url_encode(&[0u8; 64])}),
            json!({"bento": "pair_grant", "v": 1, "request_id": request_id, "sealed_keyring": b64url_encode(&sealed)}),
        ] {
            post_pairing(&host, &layout, &payload).await;
        }
        assert_ne!(host_eph, intruder.public_key());

        sleep(0.3).await; // several guest polls
        assert_eq!(guest.get(&guest_id).await.session.state, PairingState::AwaitingApproval);
        guest.pairing.confirm(&guest_id).await.unwrap();
        sleep(0.5).await;
        let waiting = guest.get(&guest_id).await;
        assert_eq!(
            waiting.session.state,
            PairingState::Approving,
            "confirmed, still waiting for the genuine grant"
        );
        assert_eq!(guest.vault.installs(), 0);
        assert!(guest.vault.keyring().await.is_none());

        // The genuine host can still complete the pairing once the real header is pinned again.
        host.runtime
            .transport
            .publish_header_text(&layout, &genuine_header)
            .await
            .unwrap();
        host.pairing
            .approve_with_number(&reviewed.session.id, number_of(&guest, &guest_id).await)
            .await
            .unwrap();
        guest.wait_for(&guest_id, PairingState::Completed).await;
        let installed = guest.vault.keyring().await.unwrap();
        assert!(Some(installed.clone()) == host.vault.keyring().await);
        assert!(installed != attacker_keyring);
    })
    .await;
}

/// Telegram (or a removed device with a live session) answers the request before any real device.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guest_never_installs_the_keys_of_a_channel_writer_that_answers_first() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (host, guest) = fallback_devices(root).await;
    let layout = host.vault.layout().unwrap();
    closing(&[&host, &guest], async {
        let requested = guest.pairing.request_access().await.unwrap();
        let guest_id = requested.session.id.clone();
        let request = wait_for_text(root, layout.sync_channel_id, "pair_request").await;
        let request_id = request["request_id"].as_str().unwrap().to_owned();
        let attacker = FallbackPairingKeys::new(None);
        let offer = json!({
            "bento": "pair_offer",
            "v": 1,
            "request_id": request_id,
            "eph_pub": b64url_encode(&attacker.public_key()),
            "devices": 3,
        });
        post_pairing(&host, &layout, &offer).await;
        let shown = guest.wait_for(&guest_id, PairingState::AwaitingApproval).await;
        let reveal = wait_for_text(root, layout.sync_channel_id, "pair_reveal").await;
        let guest_eph = b64url_decode(reveal["eph_pub"].as_str().unwrap(), 32).unwrap();
        let device_key = b64url_decode(request["public_key"].as_str().unwrap(), 32).unwrap();
        assert_eq!(reveal["offer"], json!(b64url_encode(&attacker.public_key())));
        // The guest shows the attacker's emojis (and its unverified device count), which no device of the user
        // shows.
        let attacker_transcript = transcript(&request_id, &device_key, &guest_eph, &attacker.public_key());
        assert_eq!(
            shown.session.sas,
            Some(sas_vec(attacker.sas_with(&guest_eph, &attacker_transcript).unwrap()))
        );
        assert_eq!(shown.session.vault.as_ref().unwrap().devices_count, Some(3));

        // The user's real device is told that someone else answered, instead of showing other emojis.
        let listed = host.pairing.list_requests().await.unwrap();
        assert_eq!(listed.len(), 1);
        let taken = host.pairing.review_request(&listed[0].id).await.unwrap();
        assert_eq!(taken.session.state, PairingState::Failed);
        assert_eq!(taken.session.error_code.as_deref(), Some("pairing_request_taken"));
        assert_eq!(taken.session.sas, None);
        assert!(host.pairing.list_requests().await.unwrap().is_empty());

        // The attacker grants its own keyring and pins a header MACed with it.
        let attacker_keyring = guest.crypto.generate_keyring(&layout.vault_id).unwrap();
        pin_header_signed_with(&host, &layout, &attacker_keyring).await;
        let sealed = guest
            .crypto
            .seal_for_device(
                &device_key,
                &guest.crypto.keyring_to_bytes(&attacker_keyring).unwrap(),
                request_id.as_bytes(),
            )
            .unwrap();
        let grant = attacker.seal_grant(&guest_eph, &sealed, &attacker_transcript).unwrap();
        let payload = json!({"bento": "pair_grant", "v": 1, "request_id": request_id, "grant": b64url_encode(&grant)});
        post_pairing(&host, &layout, &payload).await;
        sleep(0.4).await; // several guest polls
        let waiting = guest.get(&guest_id).await;
        assert_eq!(waiting.session.state, PairingState::AwaitingApproval);
        assert_eq!(guest.vault.installs(), 0);
        assert!(guest.vault.keyring().await.is_none());

        // "No coinciden": the guest cancels and never installs anything.
        let cancelled = guest.pairing.cancel(&guest_id).await.unwrap();
        assert_eq!(cancelled.session.state, PairingState::Cancelled);
        assert_eq!(guest.vault.installs(), 0);
        assert_eq!(guest.vault.status().await.unwrap().state, VaultState::Locked);
    })
    .await;
}

async fn host_reports_a_reveal_that_answers_another_offer(before_our_offer: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (host, guest) = fallback_devices(root).await;
    let layout = host.vault.layout().unwrap();
    closing(&[&host, &guest], async {
        let committed = FallbackPairingKeys::new(None);
        let other_host = FallbackPairingKeys::new(None);
        let request_id = "e".repeat(32);
        let public_key = guest.identity.public_key.clone();
        let request = json!({
            "bento": "pair_request",
            "v": 1,
            "request_id": request_id,
            "device_id": guest.device_id(),
            "device_name": "Portátil",
            "platform": "linux",
            "public_key": b64url_encode(&public_key),
            "commitment": committed.commitment(&public_key, &request_id).unwrap(),
        });
        post_pairing(&host, &layout, &request).await;
        let reveal = json!({
            "bento": "pair_reveal",
            "v": 1,
            "request_id": request_id,
            "eph_pub": b64url_encode(&committed.public_key()),
            "offer": b64url_encode(&other_host.public_key()),
        });
        let requests = host.pairing.list_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        if before_our_offer {
            // The guest reveals to another device between this host's last scan and its own offer.
            *host.transport.before_offer.lock().unwrap() = Some(reveal.to_string());
        }
        let (view, ()) = tokio::join!(host.pairing.review_request(&requests[0].id), async {
            wait_for_text(root, layout.sync_channel_id, "pair_offer").await;
            if !before_our_offer {
                post_pairing(&host, &layout, &reveal).await;
            }
        });
        let mut view = view.unwrap();
        if !view.session.state.terminal() {
            view = host.wait_for(&view.session.id, PairingState::Failed).await;
        }
        assert_eq!(view.session.state, PairingState::Failed);
        assert_eq!(view.session.error_code.as_deref(), Some("pairing_request_taken"));
        assert_eq!(view.session.sas, None);
        assert!(host.pairing.list_requests().await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_reports_a_reveal_that_answers_another_offer_after_our_offer() {
    host_reports_a_reveal_that_answers_another_offer(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_reports_a_reveal_that_answers_another_offer_before_our_offer() {
    host_reports_a_reveal_that_answers_another_offer(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guest_may_confirm_before_the_host_approves() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, guest) = fallback_devices(tmp.path()).await;
    closing(&[&host, &guest], async {
        let requested = guest.pairing.request_access().await.unwrap();
        let guest_id = requested.session.id.clone();
        let early = guest.pairing.confirm(&guest_id).await.unwrap_err();
        assert_eq!(
            early.code, "pairing_state_conflict",
            "nothing to confirm before an offer"
        );
        let requests = host.pairing.list_requests().await.unwrap();
        let reviewed = host.pairing.review_request(&requests[0].id).await.unwrap();
        let host_confirm = host.pairing.confirm(&reviewed.session.id).await.unwrap_err();
        assert_eq!(host_confirm.code, "pairing_state_conflict");

        guest.wait_for(&guest_id, PairingState::AwaitingApproval).await;
        let confirmed = guest.pairing.confirm(&guest_id).await.unwrap();
        assert_eq!(confirmed.session.state, PairingState::Approving);
        assert_eq!(confirmed.session.sas, reviewed.session.sas);
        assert!(guest.pairing.confirm(&guest_id).await.is_err());
        sleep(0.2).await;
        assert_eq!(guest.get(&guest_id).await.session.state, PairingState::Approving);

        host.pairing
            .approve_request(&requests[0].id, number_of(&guest, &guest_id).await)
            .await
            .unwrap();
        guest.wait_for(&guest_id, PairingState::Completed).await;
        assert!(guest.vault.keyring().await.is_some());
        assert!(guest.vault.keyring().await == host.vault.keyring().await);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fallback_refuses_to_choose_between_several_vaults() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (host, guest) = fallback_devices(root).await;
    let other = make_pairing_device(root, "other", DeviceOptions::default());
    other.sign_in().await;
    other.vault.create_vault("vlt_second").await;
    closing(&[&host, &guest, &other], async {
        let ambiguous = guest.pairing.request_access().await.unwrap_err();
        assert_eq!(ambiguous.code, "pairing_vault_ambiguous");
        // No request reached either Sync channel.
        for device in [&host, &other] {
            let layout = device.vault.layout().unwrap();
            assert!(
                pairing_texts(root, layout.sync_channel_id).is_empty(),
                "no request was posted"
            );
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removed_device_cannot_rejoin_through_the_sync_channel() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, guest) = fallback_devices(tmp.path()).await;
    let when = Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap();
    let mut removed = Device::new(
        guest.device_id(),
        "guest · Linux",
        DevicePlatform::Linux,
        b64url_encode(&guest.identity.public_key),
        when,
    );
    removed.removed_at = Some(when);
    host.devices.save(&removed).await.unwrap();
    closing(&[&host, &guest], async {
        let requested = guest.pairing.request_access().await.unwrap();
        let requests = host.pairing.list_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let refused = host.pairing.review_request(&requests[0].id).await.unwrap_err();
        assert_eq!(refused.code, "pairing_device_removed");
        let failed = guest.wait_for(&requested.session.id, PairingState::Failed).await;
        assert_eq!(failed.session.error_code.as_deref(), Some("pairing_device_removed"));
        assert_eq!(guest.vault.installs(), 0);
        assert_eq!(
            host.devices.get(&guest.device_id()).await.unwrap(),
            Some(removed.clone()),
            "pairing never clears removed_at"
        );
        assert!(host.pairing.list_requests().await.unwrap().is_empty());
    })
    .await;
}

/// A removed device keeps older epochs and can pin an older-epoch header: it proves nothing about the grant.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guest_refuses_a_grant_whose_keyring_is_newer_than_the_pinned_header() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, guest) = fallback_devices(tmp.path()).await;
    let keyring = host.vault.keyring().await.unwrap();
    let mut keys = keyring.keys.clone();
    keys.insert(2, vec![5u8; 32]);
    let rotated = VaultKeyring {
        vault_id: keyring.vault_id.clone(),
        current_epoch: 2,
        keys,
    };
    // The header stays at epoch 1.
    host.key_store
        .put(VAULT_KEYRING, &host.crypto.keyring_to_bytes(&rotated).unwrap())
        .await
        .unwrap();
    closing(&[&host, &guest], async {
        let requested = guest.pairing.request_access().await.unwrap();
        let guest_id = requested.session.id.clone();
        let requests = host.pairing.list_requests().await.unwrap();
        host.pairing.review_request(&requests[0].id).await.unwrap();
        guest.wait_for(&guest_id, PairingState::AwaitingApproval).await;
        host.pairing
            .approve_request(&requests[0].id, number_of(&guest, &guest_id).await)
            .await
            .unwrap();
        guest.pairing.confirm(&guest_id).await.unwrap();

        let failed = guest.wait_for(&guest_id, PairingState::Failed).await;
        assert_eq!(failed.session.error_code.as_deref(), Some("pairing_grant_invalid"));
        assert_eq!(guest.vault.installs(), 0);
        assert!(guest.vault.keyring().await.is_none());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn edited_pairing_messages_and_headers_are_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (host, guest) = fallback_devices(root).await;
    let layout = host.vault.layout().unwrap();
    closing(&[&host, &guest], async {
        guest.pairing.request_access().await.unwrap();
        let fake = cloud(root);
        let (_, messages) = fake.read_chat(layout.sync_channel_id, None).unwrap();
        let requests: Vec<_> = messages
            .iter()
            .filter(|item| {
                item.text
                    .as_deref()
                    .is_some_and(|text| text.contains("\"pair_request\""))
            })
            .collect();
        assert_eq!(requests.len(), 1);
        // Same text, but edited: Bento never edits pairing messages, so the request is not listed.
        fake.edit_message(
            layout.sync_channel_id,
            requests[0].id,
            requests[0].text.as_deref(),
            None,
            None,
        )
        .unwrap();
        assert!(host.pairing.list_requests().await.unwrap().is_empty());

        let pinned = fake
            .chat(layout.sync_channel_id, None)
            .unwrap()
            .pinned_message_id
            .unwrap();
        let header = host.runtime.transport.read_header_text(&layout).await.unwrap().unwrap();
        fake.edit_message(layout.sync_channel_id, pinned, Some(&header), None, None)
            .unwrap();
        let error = guest.pairing.request_access().await.unwrap_err();
        assert_eq!(error.code, DomainError::vault_not_found().code);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_fallback_request_emits_pairing_request_once() {
    let tmp = tempfile::tempdir().unwrap();
    let notifier = Arc::new(RecordingNotifier::default());
    let (host, guest) = fallback_devices_with(
        tmp.path(),
        DeviceOptions {
            notifier: Some(notifier.clone()),
            ..DeviceOptions::default()
        },
    )
    .await;
    closing(&[&host, &guest], async {
        guest.pairing.request_access().await.unwrap();
        let requests = host.pairing.list_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let events: Vec<(String, Value)> = notifier
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|event| (event.name.clone(), Value::Object(event.payload.clone())))
            .collect();
        assert_eq!(
            events,
            vec![(
                "pairing_request".to_owned(),
                json!({"request_id": requests[0].id, "device_name": "guest · Linux", "platform": "linux"})
            )]
        );
        host.pairing.list_requests().await.unwrap();
        assert_eq!(notifier.0.lock().unwrap().len(), 1, "already announced");
    })
    .await;
}

// Relay double -----------------------------------------------------------------------------------------

type Outbox = mpsc::UnboundedSender<Message>;

struct Room {
    opener: String,
    sockets: HashMap<String, Outbox>,
    burned: bool,
    guest_joined: bool,
}

/// In-process relay following `docs/api/pairing-relay-contract.md`: opener first,
/// `nameplate_taken`, `room_not_found` / `room_full` for joiners, burn on the close command or a disconnect,
/// error frames followed by close `4001`, and `GET /v1/health` on the same port.
struct RelayDouble {
    url: String,
    rooms: Arc<Mutex<HashMap<String, Room>>>,
    server: JoinHandle<()>,
}

impl RelayDouble {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let rooms = Arc::new(Mutex::new(HashMap::new()));
        let state = Arc::clone(&rooms);
        let server = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(relay_connection(stream, Arc::clone(&state)));
            }
        });
        Self { url, rooms, server }
    }

    fn burned(&self, nameplate: &str) -> bool {
        self.rooms
            .lock()
            .unwrap()
            .get(nameplate)
            .is_some_and(|room| room.burned)
    }
}

impl Drop for RelayDouble {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn control(value: Value) -> Message {
    Message::text(value.to_string())
}

fn close_frame(code: u16, reason: &str) -> Message {
    Message::Close(Some(CloseFrame {
        code: CloseCode::from(code),
        reason: reason.to_owned().into(),
    }))
}

/// Marks the room burned and tells every socket (but the initiator) that the peer left.
fn burn(room: &mut Room, initiator: Option<&str>) {
    if room.burned {
        return;
    }
    room.burned = true;
    for (role, outbox) in room.sockets.drain() {
        if Some(role.as_str()) != initiator {
            let _ = outbox.send(control(json!({"type": "peer_left"})));
        }
        let _ = outbox.send(control(json!({"type": "closed", "reason": "burned"})));
        let _ = outbox.send(close_frame(1000, "burned"));
    }
}

async fn relay_connection(stream: TcpStream, rooms: Arc<Mutex<HashMap<String, Room>>>) {
    use tokio::io::AsyncWriteExt as _;

    let mut head = [0u8; 512];
    let Ok(read) = stream.peek(&mut head).await else {
        return;
    };
    let request_line = String::from_utf8_lossy(&head[..read]).to_string();
    if request_line.starts_with("GET /v1/health") {
        let body = r#"{"ok":true,"version":"0.0.0-double"}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let mut stream = stream;
        let mut sink = [0u8; 2048];
        let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut sink).await;
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
        return;
    }

    let path = Arc::new(Mutex::new(String::new()));
    let seen = Arc::clone(&path);
    let callback = move |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
        *seen.lock().unwrap() = request.uri().to_string();
        Ok(response)
    };
    let Ok(socket) = tokio_tungstenite::accept_hdr_async(stream, callback).await else {
        return;
    };
    let uri = path.lock().unwrap().clone();
    let (nameplate, query) = uri.trim_start_matches("/v1/rooms/").split_once('?').unwrap_or(("", ""));
    let nameplate = nameplate.to_owned();
    let params: HashMap<&str, &str> = query.split('&').filter_map(|pair| pair.split_once('=')).collect();
    let role = params.get("role").copied().unwrap_or("").to_owned();
    let default_mode = if role == "host" { "open" } else { "join" };
    let mode = params.get("mode").copied().unwrap_or(default_mode).to_owned();

    let (mut sink, mut source) = socket.split();
    let (outbox, mut outbox_rx) = mpsc::unbounded_channel::<Message>();
    let writer = tokio::spawn(async move {
        while let Some(message) = outbox_rx.recv().await {
            let closing = matches!(message, Message::Close(_));
            if sink.send(message).await.is_err() || closing {
                break;
            }
        }
    });
    let welcome = control(json!({"type": "welcome", "role": role, "expires_at": "2030-01-01T00:00:00.000Z"}));
    let rejected: Option<&str> = {
        let mut rooms = rooms.lock().unwrap();
        if mode == "open" {
            if rooms.contains_key(&nameplate) {
                Some("nameplate_taken")
            } else {
                let _ = outbox.send(welcome);
                rooms.insert(
                    nameplate.clone(),
                    Room {
                        opener: role.clone(),
                        sockets: HashMap::from([(role.clone(), outbox.clone())]),
                        burned: false,
                        guest_joined: false,
                    },
                );
                None
            }
        } else {
            match rooms.get_mut(&nameplate) {
                None => Some("room_not_found"),
                Some(room) if room.opener == role => Some("room_not_found"),
                Some(room) if room.burned => Some(if room.guest_joined {
                    "room_full"
                } else {
                    "room_not_found"
                }),
                Some(room) if room.guest_joined => Some("room_full"),
                Some(room) => match room.sockets.get(&room.opener).cloned() {
                    None => {
                        burn(room, None);
                        Some("room_not_found")
                    }
                    Some(opener) => {
                        room.guest_joined = true;
                        room.sockets.insert(role.clone(), outbox.clone());
                        let _ = outbox.send(welcome);
                        let _ = outbox.send(control(json!({"type": "peer_joined"})));
                        let _ = opener.send(control(json!({"type": "peer_joined"})));
                        None
                    }
                },
            }
        }
    };
    if let Some(code) = rejected {
        let _ = outbox.send(control(json!({"type": "error", "code": code})));
        let _ = outbox.send(close_frame(4001, code));
        drop(outbox);
        let _ = writer.await;
        return;
    }

    let peer_role = if role == "host" { "guest" } else { "host" };
    while let Some(Ok(message)) = source.next().await {
        let mut rooms = rooms.lock().unwrap();
        let Some(room) = rooms.get_mut(&nameplate) else {
            break;
        };
        if room.burned {
            break;
        }
        match message {
            Message::Binary(data) => match room.sockets.get(peer_role) {
                Some(peer) => {
                    let _ = peer.send(Message::Binary(data));
                }
                None => {
                    let _ = outbox.send(control(json!({"type": "error", "code": "protocol"})));
                    let _ = outbox.send(close_frame(4001, "protocol"));
                    burn(room, Some(&role));
                    break;
                }
            },
            Message::Text(text) => {
                if serde_json::from_str::<Value>(text.as_str()).ok() == Some(json!({"type": "close"})) {
                    burn(room, Some(&role));
                } else {
                    let _ = outbox.send(control(json!({"type": "error", "code": "protocol"})));
                    let _ = outbox.send(close_frame(4001, "protocol"));
                    burn(room, Some(&role));
                }
                break;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    {
        let mut rooms = rooms.lock().unwrap();
        if let Some(room) = rooms.get_mut(&nameplate)
            && room
                .sockets
                .get(&role)
                .is_some_and(|socket| socket.same_channel(&outbox))
        {
            burn(room, None);
        }
    }
    drop(outbox);
    let _ = writer.await;
}

// Relay flow -------------------------------------------------------------------------------------------

async fn relay_devices(
    root: &Path,
    relay: &RelayDouble,
    clock: Option<ManualClock>,
    guest_timeouts: Option<PairingTimeouts>,
) -> (PairingDevice, PairingDevice) {
    let host = make_pairing_device(
        root,
        "host",
        DeviceOptions {
            relay_url: relay.url.clone(),
            clock: clock.clone(),
            ..DeviceOptions::default()
        },
    );
    let guest = make_pairing_device(
        root,
        "guest",
        DeviceOptions {
            relay_url: relay.url.clone(),
            clock,
            timeouts: guest_timeouts,
            ..DeviceOptions::default()
        },
    );
    host.sign_in().await;
    host.vault.create_vault(VAULT_ID).await;
    (host, guest)
}

async fn until_both_awaiting(host: &PairingDevice, guest: &PairingDevice, host_id: &str, guest_id: &str) {
    let host_view = host.wait_for(host_id, PairingState::AwaitingApproval).await;
    let guest_view = guest.wait_for(guest_id, PairingState::AwaitingApproval).await;
    assert_eq!(host_view.session.sas.as_ref().map(Vec::len), Some(4));
    assert_eq!(host_view.session.sas, guest_view.session.sas);
    assert_eq!(host_view.session.peer.as_ref().unwrap().device_name, "guest · Linux");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guest_without_telegram_is_signed_in_by_the_host_and_receives_the_vault() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let relay = RelayDouble::start().await;
    let (host, guest) = relay_devices(root, &relay, None, None).await;
    closing(&[&host, &guest], async {
        assert_eq!(guest.vault.status().await.unwrap().state, VaultState::SignedOut);
        let hosted = host.pairing.host().await.unwrap();
        assert_eq!(hosted.session.state, PairingState::Waiting);
        let code = hosted.session.code.clone().unwrap();
        let joined = guest.pairing.join(&code.link()).await.unwrap();
        assert_eq!(joined.session.code, None);

        until_both_awaiting(&host, &guest, &hosted.session.id, &joined.session.id).await;
        let approving = host.pairing.approve(&hosted.session.id).await.unwrap();
        assert_eq!(approving.session.state, PairingState::Approving);

        let done_host = host.wait_for(&hosted.session.id, PairingState::Completed).await;
        let done_guest = guest.wait_for(&joined.session.id, PairingState::Completed).await;
        assert_eq!(done_host.session.code, None);
        assert_eq!(done_guest.session.error_code, None);

        assert!(guest.runtime.account.status().await.unwrap().authorized());
        assert!(guest.vault.keyring().await.is_some());
        assert!(guest.vault.keyring().await == host.vault.keyring().await);
        assert_eq!(
            Some(guest.vault.installs.lock().unwrap()[0].0.clone()),
            host.vault.layout()
        );
        assert_eq!(guest.vault.status().await.unwrap().state, VaultState::Ready);

        let recorded = host.devices.get(&guest.device_id()).await.unwrap().unwrap();
        assert!(!recorded.current && recorded.active());
        assert_eq!(recorded.public_key, b64url_encode(&guest.identity.public_key));
        let model = telegram_device_model(&guest.device_id());
        let guest_session = cloud(root)
            .authorizations(None)
            .unwrap()
            .into_iter()
            .find(|item| item.device_model == model)
            .expect("the guest's Telegram session");
        assert_eq!(recorded.telegram_auth_hash, Some(guest_session.hash));
        assert_eq!(host.account.accepted().len(), 1);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wrong_code_fails_on_both_sides_and_burns_the_room() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = RelayDouble::start().await;
    let (host, guest) = relay_devices(tmp.path(), &relay, None, None).await;
    guest.sign_in().await;
    closing(&[&host, &guest], async {
        let hosted = host.pairing.host().await.unwrap();
        let code = hosted.session.code.clone().unwrap();
        let wrong_secret = if code.secret != "0000000Z" {
            "0000000Z"
        } else {
            "0000000Y"
        };
        let wrong = PairingCode::new(code.nameplate.clone(), wrong_secret).unwrap();
        let joined = guest.pairing.join(&wrong.format()).await.unwrap();

        let failed_guest = guest.wait_for(&joined.session.id, PairingState::Failed).await;
        let failed_host = host.wait_for(&hosted.session.id, PairingState::Failed).await;
        assert_eq!(
            failed_guest.session.error_code.as_deref(),
            Some("pairing_code_mismatch")
        );
        assert_eq!(failed_host.session.error_code.as_deref(), Some("pairing_code_mismatch"));
        assert_eq!(failed_host.session.sas, None);
        assert_eq!(failed_guest.session.sas, None);
        assert!(relay.burned(&code.nameplate));

        let retry = guest.pairing.join(&code.format()).await.unwrap_err();
        assert_eq!(retry.code, "pairing_room_full");
        assert_eq!(host.devices.get(&guest.device_id()).await.unwrap(), None);
        assert_eq!(guest.vault.status().await.unwrap().state, VaultState::Locked);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rejection_ends_both_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = RelayDouble::start().await;
    let (host, guest) = relay_devices(tmp.path(), &relay, None, None).await;
    closing(&[&host, &guest], async {
        let hosted = host.pairing.host().await.unwrap();
        let code = hosted.session.code.clone().unwrap();
        let joined = guest.pairing.join(&code.format()).await.unwrap();
        until_both_awaiting(&host, &guest, &hosted.session.id, &joined.session.id).await;

        let rejected = host.pairing.reject(&hosted.session.id).await.unwrap();
        assert_eq!(rejected.session.state, PairingState::Rejected);
        let guest_view = guest.wait_for(&joined.session.id, PairingState::Rejected).await;
        assert_eq!(guest_view.session.sas, None);
        assert!(host.account.accepted().is_empty());
        assert_eq!(host.devices.get(&guest.device_id()).await.unwrap(), None);
        assert!(!guest.runtime.account.status().await.unwrap().authorized());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn expired_login_token_is_refreshed_on_request() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = RelayDouble::start().await;
    let clock = ManualClock::new();
    // The guest polls rarely, so a fresh token only arrives because the host asks for one.
    let guest_timeouts = PairingTimeouts {
        login_poll_interval: 3.0,
        ..fast()
    };
    let (host, guest) = relay_devices(tmp.path(), &relay, Some(clock.clone()), Some(guest_timeouts)).await;
    closing(&[&host, &guest], async {
        let hosted = host.pairing.host().await.unwrap();
        let code = hosted.session.code.clone().unwrap();
        let joined = guest.pairing.join(&code.format()).await.unwrap();
        until_both_awaiting(&host, &guest, &hosted.session.id, &joined.session.id).await;

        clock.advance(120.0); // the forwarded QR token is now expired
        host.pairing.approve(&hosted.session.id).await.unwrap();
        host.wait_for(&hosted.session.id, PairingState::Completed).await;
        guest.wait_for(&joined.session.id, PairingState::Completed).await;

        let accepted = host.account.accepted();
        assert!(accepted.len() >= 2, "accepted {} tokens", accepted.len());
        let unique: std::collections::HashSet<_> = accepted.iter().collect();
        assert_eq!(unique.len(), accepted.len());
        assert!(guest.runtime.account.status().await.unwrap().authorized());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn telegram_login_failed_falls_back_to_the_guest_qr() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let relay = RelayDouble::start().await;
    let (host, guest) = relay_devices(root, &relay, None, None).await;
    host.account
        .fail_accepts(DomainError::simple("telegram_network", "Network down"));
    closing(&[&host, &guest], async {
        let hosted = host.pairing.host().await.unwrap();
        let code = hosted.session.code.clone().unwrap();
        let joined = guest.pairing.join(&code.format()).await.unwrap();
        until_both_awaiting(&host, &guest, &hosted.session.id, &joined.session.id).await;
        host.pairing.approve(&hosted.session.id).await.unwrap();

        let needs = guest
            .wait_for(&joined.session.id, PairingState::NeedsTelegramLogin)
            .await;
        assert!(
            needs
                .telegram_login_url
                .as_deref()
                .is_some_and(|url| url.starts_with("tg://login?token=")),
            "{:?}",
            needs.telegram_login_url
        );
        assert!(needs.session.needs_telegram_qr);
        host.wait_for(&hosted.session.id, PairingState::NeedsTelegramLogin)
            .await;

        assert_eq!(cloud(root).approve_pending_logins().unwrap(), 1); // the phone scans it
        guest.wait_for(&joined.session.id, PairingState::Completed).await;
        host.wait_for(&hosted.session.id, PairingState::Completed).await;
        assert!(guest.vault.keyring().await.is_some());
        assert!(guest.vault.keyring().await == host.vault.keyring().await);
        let recorded = host.devices.get(&guest.device_id()).await.unwrap().unwrap();
        assert_eq!(recorded.telegram_auth_hash, None);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guest_can_sign_in_with_a_phone_code_while_pairing_waits_for_telegram() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = RelayDouble::start().await;
    let (host, guest) = relay_devices(tmp.path(), &relay, None, None).await;
    host.account
        .fail_accepts(DomainError::simple("telegram_network", "Network down"));
    closing(&[&host, &guest], async {
        let hosted = host.pairing.host().await.unwrap();
        let code = hosted.session.code.clone().unwrap();
        let joined = guest.pairing.join(&code.format()).await.unwrap();
        until_both_awaiting(&host, &guest, &hosted.session.id, &joined.session.id).await;
        host.pairing.approve(&hosted.session.id).await.unwrap();
        guest
            .wait_for(&joined.session.id, PairingState::NeedsTelegramLogin)
            .await;

        let code_step = guest
            .runtime
            .account
            .start_phone_login("+57 300 000 0002")
            .await
            .unwrap();
        assert_eq!(code_step.step, LoginStep::CodeRequired);
        sleep(fast().login_poll_interval * 4.0).await; // the guest keeps polling meanwhile
        let view = guest.get(&joined.session.id).await;
        assert_eq!(view.session.state, PairingState::NeedsTelegramLogin);
        assert_eq!(view.telegram_login_url, None);
        assert!(!view.session.needs_telegram_qr);
        // Not replaced by a QR.
        assert_eq!(
            guest.runtime.account.status().await.unwrap().step,
            LoginStep::CodeRequired
        );

        assert!(
            guest
                .runtime
                .account
                .submit_code(FAKE_LOGIN_CODE)
                .await
                .unwrap()
                .authorized()
        );
        guest.wait_for(&joined.session.id, PairingState::Completed).await;
        host.wait_for(&hosted.session.id, PairingState::Completed).await;
        assert!(guest.vault.keyring().await.is_some());
        assert!(guest.vault.keyring().await == host.vault.keyring().await);
    })
    .await;
}

// Phone sign-in ----------------------------------------------------------------------------------------

async fn phone_devices(
    root: &Path,
    relay: &RelayDouble,
    notifier: Option<Arc<RecordingNotifier>>,
) -> (PairingDevice, PairingDevice) {
    let (host, guest, _) = phone_devices_with_mailbox(root, relay, notifier).await;
    (host, guest)
}

async fn phone_devices_with_mailbox(
    root: &Path,
    relay: &RelayDouble,
    notifier: Option<Arc<RecordingNotifier>>,
) -> (PairingDevice, PairingDevice, Arc<MemoryMailbox>) {
    let mailbox = Arc::new(MemoryMailbox::default());
    let host = make_pairing_device(
        root,
        "host",
        DeviceOptions {
            relay_url: relay.url.clone(),
            notifier,
            mailbox: Some(mailbox.clone()),
            ..DeviceOptions::default()
        },
    );
    let guest = make_pairing_device(
        root,
        "guest",
        DeviceOptions {
            relay_url: relay.url.clone(),
            mailbox: Some(mailbox.clone()),
            ..DeviceOptions::default()
        },
    );
    host.sign_in().await;
    host.vault.create_vault(VAULT_ID).await;
    (host, guest, mailbox)
}

/// Lists requests until the phone request shows up (the host reads the mailbox at most every few seconds).
async fn phone_request_id(host: &PairingDevice) -> String {
    let requests = host.pairing.wake_for_phone_requests().await.unwrap();
    let request = requests
        .iter()
        .find(|request| request.id.starts_with("phone_"))
        .expect("a phone request");
    assert_eq!(request.device_name, "guest · Linux");
    request.id.clone()
}

/// Host reviews the request; both sides reach the number. Returns (request id, number, host pairing id).
async fn reviewed(host: &PairingDevice, guest: &PairingDevice, guest_id: &str) -> (String, u8, String) {
    let request_id = phone_request_id(host).await;
    let review = host.pairing.review_request(&request_id).await.unwrap();
    let host_view = host.wait_for(&review.session.id, PairingState::AwaitingApproval).await;
    let guest_view = guest.wait_for(guest_id, PairingState::AwaitingApproval).await;
    let number = guest_view.session.sas_number.expect("the guest shows a number");
    assert!((10..=99).contains(&number));
    assert!(guest_view.session.via_phone);
    assert!(!guest_view.session.number_entry);
    assert_eq!(host_view.session.sas_number, None, "the host never shows the number");
    assert!(host_view.session.number_entry, "the host asks for the number");
    // The approve-by-request route reaches the reviewed session.
    assert_eq!(
        host.pairing.approve_request(&request_id, None).await.unwrap_err().code,
        "validation_failed"
    );
    (request_id, number, review.session.id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn phone_sign_in_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = RelayDouble::start().await;
    let notifier = Arc::new(RecordingNotifier::default());
    let (host, guest) = phone_devices(tmp.path(), &relay, Some(notifier.clone())).await;
    closing(&[&host, &guest], async {
        assert_eq!(guest.vault.status().await.unwrap().state, VaultState::SignedOut);
        let started = guest.pairing.sign_in_with_phone(ACCOUNT_PHONE).await.unwrap();
        assert_eq!(started.session.state, PairingState::Waiting);
        assert!(started.session.via_phone);
        let (request_id, number, _) = reviewed(&host, &guest, &started.session.id).await;
        assert!(
            notifier
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|event| event.name == "pairing_request" && event.payload["request_id"] == request_id.as_str()),
            "the new request is announced"
        );
        host.pairing.approve_request(&request_id, Some(number)).await.unwrap();
        guest.wait_for(&started.session.id, PairingState::Completed).await;
        assert!(guest.runtime.account.status().await.unwrap().authorized());
        assert!(guest.vault.keyring().await == host.vault.keyring().await);
        assert_eq!(guest.vault.status().await.unwrap().state, VaultState::Ready);
        // Reviewed requests are no longer listed.
        let left = host.pairing.wake_for_phone_requests().await.unwrap();
        assert!(left.iter().all(|request| request.id != request_id));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn phone_sign_in_wrong_number_refuses_both_sides() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = RelayDouble::start().await;
    let (host, guest) = phone_devices(tmp.path(), &relay, None).await;
    closing(&[&host, &guest], async {
        let started = guest.pairing.sign_in_with_phone(ACCOUNT_PHONE).await.unwrap();
        let (request_id, number, host_id) = reviewed(&host, &guest, &started.session.id).await;
        let wrong = if number == 99 { 98 } else { number + 1 };
        host.pairing.approve_request(&request_id, Some(wrong)).await.unwrap();
        let host_view = wait_for_terminal(&host.pairing, &host_id).await;
        assert_eq!(host_view.session.error_code.as_deref(), Some("pairing_number_mismatch"));
        let guest_view = wait_for_terminal(&guest.pairing, &started.session.id).await;
        assert_eq!(guest_view.session.state, PairingState::Failed);
        assert_eq!(
            guest_view.session.error_code.as_deref(),
            Some("pairing_number_mismatch")
        );
        assert!(!guest.runtime.account.status().await.unwrap().authorized());
        assert_eq!(guest.vault.status().await.unwrap().state, VaultState::SignedOut);

        // A wrong number pauses phone requests on that device: someone who only knows the number cannot retry.
        guest.pairing.sign_in_with_phone(ACCOUNT_PHONE).await.unwrap();
        let requests = host.pairing.wake_for_phone_requests().await.unwrap();
        assert!(requests.iter().all(|request| !request.id.starts_with("phone_")));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn phone_sign_in_refuses_a_guest_that_joins_under_another_name() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = RelayDouble::start().await;
    let (host, guest, mailbox) = phone_devices_with_mailbox(tmp.path(), &relay, None).await;
    closing(&[&host, &guest], async {
        let started = guest.pairing.sign_in_with_phone(ACCOUNT_PHONE).await.unwrap();
        // The sealed request names one device; the guest then joins the room under another name.
        let code = started.session.code.clone().expect("the room's code");
        let crypto = PhoneMailboxCrypto::with_iterations(10);
        let digits = "573000000001";
        let payload = json!({"v": 1, "code": code.format(), "device_name": "Otro nombre", "platform": "linux"});
        let sealed = crypto.seal(digits, payload.to_string().as_bytes()).unwrap();
        for items in mailbox.requests.lock().unwrap().values_mut() {
            for item in items.iter_mut() {
                item.sealed = sealed.clone();
            }
        }
        let requests = host.pairing.wake_for_phone_requests().await.unwrap();
        let request = requests
            .iter()
            .find(|request| request.id.starts_with("phone_"))
            .expect("a phone request");
        assert_eq!(request.device_name, "Otro nombre");
        let review = host.pairing.review_request(&request.id).await.unwrap();
        let host_view = wait_for_terminal(&host.pairing, &review.session.id).await;
        assert_eq!(host_view.session.state, PairingState::Failed);
        assert_eq!(host_view.session.error_code.as_deref(), Some("pairing_protocol"));
        assert!(!host_view.session.number_entry);
        assert!(!guest.runtime.account.status().await.unwrap().authorized());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn phone_sign_in_installs_nothing_from_another_account() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = RelayDouble::start().await;
    let (host, guest) = phone_devices(tmp.path(), &relay, None).await;
    // The account the host signs the guest in to reports another number than the one typed.
    *guest.account.phone.lock().unwrap() = Some("573009999999".to_owned());
    closing(&[&host, &guest], async {
        let started = guest.pairing.sign_in_with_phone(ACCOUNT_PHONE).await.unwrap();
        let (request_id, number, _) = reviewed(&host, &guest, &started.session.id).await;
        host.pairing.approve_request(&request_id, Some(number)).await.unwrap();
        let guest_view = wait_for_terminal(&guest.pairing, &started.session.id).await;
        assert_eq!(guest_view.session.state, PairingState::Failed);
        assert_eq!(guest_view.session.error_code.as_deref(), Some("pairing_phone_mismatch"));
        assert!(guest.vault.installs.lock().unwrap().is_empty());
        assert!(
            !guest.runtime.account.status().await.unwrap().authorized(),
            "signed out again"
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn phone_requests_for_another_number_are_not_listed() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = RelayDouble::start().await;
    let (host, guest) = phone_devices(tmp.path(), &relay, None).await;
    closing(&[&host, &guest], async {
        guest.pairing.sign_in_with_phone("+57 300 000 0002").await.unwrap();
        let requests = host.pairing.wake_for_phone_requests().await.unwrap();
        assert!(requests.iter().all(|request| !request.id.starts_with("phone_")));
        assert_eq!(
            guest.pairing.sign_in_with_phone("12 34").await.unwrap_err().code,
            "validation_failed"
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn phone_request_can_be_dismissed_before_review() {
    let tmp = tempfile::tempdir().unwrap();
    let relay = RelayDouble::start().await;
    let (host, guest) = phone_devices(tmp.path(), &relay, None).await;
    closing(&[&host, &guest], async {
        guest.pairing.sign_in_with_phone(ACCOUNT_PHONE).await.unwrap();
        let request_id = phone_request_id(&host).await;
        let dismissed = host.pairing.reject_request(&request_id).await.unwrap();
        assert_eq!(dismissed.session.state, PairingState::Rejected);
        let requests = host.pairing.wake_for_phone_requests().await.unwrap();
        assert!(requests.iter().all(|request| request.id != request_id));
        assert_eq!(
            host.pairing.review_request(&request_id).await.unwrap_err().code,
            "pairing_request_not_found"
        );
        // "It wasn't me" pauses phone requests on that device too.
        guest.pairing.sign_in_with_phone(ACCOUNT_PHONE).await.unwrap();
        let requests = host.pairing.wake_for_phone_requests().await.unwrap();
        assert!(requests.iter().all(|request| !request.id.starts_with("phone_")));
    })
    .await;
}

async fn wait_for_terminal(pairing: &PairingService, pairing_id: &str) -> PairingView {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let view = pairing.get(pairing_id).await.unwrap();
        if view.session.state.terminal() {
            return view;
        }
        assert!(Instant::now() < deadline, "pairing stayed in {:?}", view.session.state);
        sleep(0.02).await;
    }
}
