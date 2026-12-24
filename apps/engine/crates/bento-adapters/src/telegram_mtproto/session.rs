//! One MTProto client per process on this device's Telegram session.
//!
//! The session lives in the key store as a Telethon `StringSession` string (`telegram.session`); each process
//! builds its own in-memory client from it and rebuilds the client whenever the stored string changes (another
//! process signed in or out), so API and worker never share client state.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use grammers_tl_types as tl;
use tokio::sync::{Mutex as AsyncMutex, OwnedSemaphorePermit};

use bento_domain::account::TelegramAccount;
use bento_domain::errors::{DomainError, TELEGRAM_NOT_AUTHORIZED};
use bento_ports::key_store::{KeyStorePort, TELEGRAM_SESSION, TELEGRAM_SPACE_CHANNELS};

use super::client::{CHANNEL_ID_OFFSET, MtprotoClient};
use super::errors::{MtprotoError, not_authorized, storage_unavailable, to_domain_error};
use super::fast_upload::FastUploadSender;
use super::messages::iter_dialogs;
use super::upload::PartSender;

/// Bound for small account requests (connect, auth check, `get_me`). An answer can be lost (e.g. right after
/// "Server resent the older message"); a timeout surfaces as `telegram_network`, so callers retry instead of
/// hanging (a lost `get_me` once froze a worker's sync loop for good).
pub const SHORT_REQUEST_TIMEOUT_SECONDS: f64 = 30.0;

/// Dedicated upload connections a big upload spreads its parts over (zero-gzip, `Full`, `TCP_NODELAY`,
/// keeping the main client free for `send_document`, Sync and Inbox). One MTProto connection tops out at a few
/// MB/s on a high-latency link, so desktop/CLI opens 8; Android configures 4.
pub const UPLOAD_CONNECTIONS: usize = 8;
/// Upload connections on mobile hosts (smaller memory/radio footprint).
pub const ANDROID_UPLOAD_CONNECTIONS: usize = 4;
/// Extra upload connections close after this long without an upload.
pub const UPLOAD_POOL_IDLE: Duration = Duration::from_secs(60);

/// How long an access hash Telegram refused, and that the dialog list could not replace, waits for another walk of it.
const RELEARN_PAUSE: Duration = Duration::from_secs(30 * 60);

/// Retries/flood-wait handling around one Telegram request (see `bento_infrastructure::mtproto::flood`).
///
/// The session runs the operation; after attempt `attempt` (0-based) fails, the policy either waits and returns
/// `Ok(())` (the operation runs again) or returns the error to raise.
#[async_trait]
pub trait CallPolicy: Send + Sync {
    async fn on_error(&self, error: MtprotoError, attempt: u32) -> Result<(), MtprotoError>;
}

/// No retries: for tests and one-shot tools.
#[derive(Debug, Default, Clone, Copy)]
pub struct DirectPolicy;

#[async_trait]
impl CallPolicy for DirectPolicy {
    async fn on_error(&self, error: MtprotoError, _attempt: u32) -> Result<(), MtprotoError> {
        Err(error)
    }
}

/// Run `operation` under `policy` until it succeeds or the policy gives up.
pub async fn run_with_policy<T, F, Fut>(policy: &dyn CallPolicy, operation: F) -> Result<T, MtprotoError>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<T, MtprotoError>>,
{
    let mut attempt = 0u32;
    loop {
        match operation().await {
            Ok(value) => return Ok(value),
            Err(error) => {
                policy.on_error(error, attempt).await?;
                attempt = attempt.saturating_add(1);
            }
        }
    }
}

/// A held transfer slot; dropping it frees the slot.
#[derive(Debug, Default)]
pub struct TransferSlot {
    _permit: Option<OwnedSemaphorePermit>,
}

impl TransferSlot {
    pub fn new(permit: OwnedSemaphorePermit) -> Self {
        Self { _permit: Some(permit) }
    }

    pub fn unlimited() -> Self {
        Self { _permit: None }
    }
}

/// Parallel transfer slots plus the upload bandwidth budget (see `bento_infrastructure::mtproto::transfer`).
#[async_trait]
pub trait TransferLimiter: Send + Sync {
    async fn upload_slot(&self) -> TransferSlot;

    async fn download_slot(&self) -> TransferSlot;

    async fn thumbnail_slot(&self) -> TransferSlot;

    async fn consume_upload(&self, size_bytes: i64);
}

#[derive(Debug, Default, Clone, Copy)]
pub struct UnlimitedTransfers;

#[async_trait]
impl TransferLimiter for UnlimitedTransfers {
    async fn upload_slot(&self) -> TransferSlot {
        TransferSlot::unlimited()
    }

    async fn download_slot(&self) -> TransferSlot {
        TransferSlot::unlimited()
    }

    async fn thumbnail_slot(&self) -> TransferSlot {
        TransferSlot::unlimited()
    }

    async fn consume_upload(&self, _size_bytes: i64) {}
}

/// Builds a new, not yet connected client on an in-memory copy of `session_string`.
#[async_trait]
pub trait ClientFactory: Send + Sync {
    async fn create(&self, session_string: &str) -> Result<MtprotoClient, DomainError>;
}

#[derive(Default)]
struct ClientSlot {
    client: Option<MtprotoClient>,
    session_string: Option<String>,
}

/// Dedicated zero-gzip upload connections, built from the main client's home DC authorization key.
#[derive(Default)]
struct UploadPool {
    session_string: Option<String>,
    senders: Vec<FastUploadSender>,
    /// Uploads holding [`UploadSenders`] now.
    users: usize,
    /// Bumped whenever the pool goes idle or is replaced; an idle timer only closes the generation it saw.
    generation: u64,
}

impl UploadPool {
    /// Live dedicated senders built from `session_string`.
    fn serves(&self, session_string: &str) -> bool {
        self.session_string.as_deref() == Some(session_string)
            && !self.senders.is_empty()
            && self.senders.iter().all(FastUploadSender::is_alive)
    }

    fn close(&mut self) {
        for sender in self.senders.drain(..) {
            sender.disconnect();
        }
        self.session_string = None;
        self.generation = self.generation.wrapping_add(1);
    }
}

/// The connections one upload spreads its parts over. Dropping it lets dedicated connections close after
/// [`UPLOAD_POOL_IDLE`] if no other upload holds them.
pub struct UploadSenders {
    senders: Vec<Arc<dyn PartSender>>,
    dedicated: Vec<FastUploadSender>,
    pool: Option<Arc<parking_lot::Mutex<UploadPool>>>,
    idle_after: Duration,
}

impl UploadSenders {
    pub fn senders(&self) -> &[Arc<dyn PartSender>] {
        &self.senders
    }

    /// Dedicated fast upload connections (empty when falling back to the main client alone).
    pub fn dedicated(&self) -> &[FastUploadSender] {
        &self.dedicated
    }
}

impl Drop for UploadSenders {
    fn drop(&mut self) {
        let Some(pool) = self.pool.take() else {
            return;
        };
        let generation = {
            let mut state = pool.lock();
            state.users = state.users.saturating_sub(1);
            if state.users > 0 {
                return;
            }
            state.generation = state.generation.wrapping_add(1);
            state.generation
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            pool.lock().close();
            return;
        };
        let idle_after = self.idle_after;
        runtime.spawn(async move {
            tokio::time::sleep(idle_after).await;
            let mut state = pool.lock();
            if state.users == 0 && state.generation == generation {
                state.close();
            }
        });
    }
}

#[derive(Default)]
struct AuthState {
    authorized: Option<bool>,
    me: Option<TelegramAccount>,
}

pub struct MtprotoSession {
    factory: Arc<dyn ClientFactory>,
    key_store: Arc<dyn KeyStorePort>,
    pub policy: Arc<dyn CallPolicy>,
    pub transfers: Arc<dyn TransferLimiter>,
    slot: AsyncMutex<ClientSlot>,
    state: parking_lot::Mutex<AuthState>,
    peers: parking_lot::Mutex<HashMap<i64, tl::enums::InputPeer>>,
    dialogs_lock: AsyncMutex<()>,
    /// Held from reading the `Bento` chat folder to writing it back: two channels added at once would lose one.
    pub(super) folder_lock: AsyncMutex<()>,
    /// Access hashes of the shared spaces' channels, as stored; `None` until first needed.
    space_channels: AsyncMutex<Option<BTreeMap<i64, i64>>>,
    /// By channel: the access hash Telegram refused, and when the dialog list had no other.
    refused_channels: parking_lot::Mutex<HashMap<i64, (tl::enums::InputPeer, Instant)>>,
    short_request_timeout_ms: AtomicU64,
    uploads: Arc<parking_lot::Mutex<UploadPool>>,
    uploads_init: AsyncMutex<()>,
    upload_connections: usize,
    upload_idle: Duration,
}

/// The input peer of a channel by its marked id (`-100...`).
fn channel_peer(marked_id: i64, access_hash: i64) -> Option<tl::enums::InputPeer> {
    let channel_id = marked_id.checked_neg()?.checked_sub(CHANNEL_ID_OFFSET)?;
    (channel_id > 0).then(|| {
        tl::types::InputPeerChannel {
            channel_id,
            access_hash,
        }
        .into()
    })
}

impl MtprotoSession {
    pub fn new(
        factory: Arc<dyn ClientFactory>,
        key_store: Arc<dyn KeyStorePort>,
        policy: Option<Arc<dyn CallPolicy>>,
        transfers: Option<Arc<dyn TransferLimiter>>,
    ) -> Self {
        Self {
            factory,
            key_store,
            policy: policy.unwrap_or_else(|| Arc::new(DirectPolicy)),
            transfers: transfers.unwrap_or_else(|| Arc::new(UnlimitedTransfers)),
            slot: AsyncMutex::new(ClientSlot::default()),
            state: parking_lot::Mutex::new(AuthState::default()),
            peers: parking_lot::Mutex::new(HashMap::new()),
            dialogs_lock: AsyncMutex::new(()),
            folder_lock: AsyncMutex::new(()),
            space_channels: AsyncMutex::new(None),
            refused_channels: parking_lot::Mutex::new(HashMap::new()),
            short_request_timeout_ms: AtomicU64::new((SHORT_REQUEST_TIMEOUT_SECONDS * 1000.0) as u64),
            uploads: Arc::new(parking_lot::Mutex::new(UploadPool::default())),
            uploads_init: AsyncMutex::new(()),
            upload_connections: UPLOAD_CONNECTIONS,
            upload_idle: UPLOAD_POOL_IDLE,
        }
    }

    /// Spread uploads over `connections` dedicated connections (1: the main client only), closing idle ones after
    /// `idle`.
    pub fn with_upload_connections(mut self, connections: usize, idle: Duration) -> Self {
        self.upload_connections = connections.max(1);
        self.upload_idle = idle;
        self
    }

    /// Dedicated zero-gzip upload connections on `main`'s authorization key (keeping `main` free for
    /// `send_document`, Sync and Inbox). Falls back to `main` alone when `upload_connections == 1`, `main` is no
    /// longer the active session client, or its endpoint has no authorization key yet.
    pub async fn upload_senders(&self, main: &MtprotoClient) -> UploadSenders {
        let alone = |main: &MtprotoClient| UploadSenders {
            senders: vec![Arc::new(main.clone())],
            dedicated: Vec::new(),
            pool: None,
            idle_after: self.upload_idle,
        };
        if self.upload_connections <= 1 {
            return alone(main);
        }
        let session_string = {
            let slot = self.slot.lock().await;
            match (&slot.client, &slot.session_string) {
                (Some(current), Some(stored)) if current.same(main) && !stored.is_empty() => stored.clone(),
                _ => return alone(main),
            }
        };
        if let Some(senders) = self.take_pooled(&session_string) {
            return senders;
        }
        let _init = self.uploads_init.lock().await;
        if let Some(senders) = self.take_pooled(&session_string) {
            return senders;
        }
        let Some(endpoint) = main.upload_endpoint() else {
            return alone(main);
        };
        let built: Vec<FastUploadSender> = (0..self.upload_connections)
            .map(|_| FastUploadSender::new(endpoint.clone()))
            .collect();
        {
            let mut state = self.uploads.lock();
            state.close();
            state.senders = built;
            state.session_string = Some(session_string.clone());
        }
        self.take_pooled(&session_string).unwrap_or_else(|| alone(main))
    }

    fn take_pooled(&self, session_string: &str) -> Option<UploadSenders> {
        let mut state = self.uploads.lock();
        if !state.serves(session_string) {
            return None;
        }
        state.users += 1;
        state.generation = state.generation.wrapping_add(1);
        let dedicated = state.senders.clone();
        let senders: Vec<Arc<dyn PartSender>> = dedicated
            .iter()
            .map(|sender| Arc::new(sender.clone()) as Arc<dyn PartSender>)
            .collect();
        Some(UploadSenders {
            senders,
            dedicated,
            pool: Some(Arc::clone(&self.uploads)),
            idle_after: self.upload_idle,
        })
    }

    pub fn short_request_timeout_seconds(&self) -> f64 {
        self.short_request_timeout_ms.load(Ordering::SeqCst) as f64 / 1000.0
    }

    pub fn set_short_request_timeout_seconds(&self, seconds: f64) {
        self.short_request_timeout_ms
            .store((seconds.max(0.0) * 1000.0) as u64, Ordering::SeqCst);
    }

    async fn stored_session(&self) -> Result<String, DomainError> {
        let raw = self.key_store.get(TELEGRAM_SESSION).await?;
        Ok(raw
            .map(|value| String::from_utf8_lossy(&value).into_owned())
            .unwrap_or_default())
    }

    /// The connected client for the currently stored session (signed in or not).
    pub async fn client(&self) -> Result<MtprotoClient, DomainError> {
        let stored = self.stored_session().await?;
        let client = {
            let mut slot = self.slot.lock().await;
            if slot.client.is_some() && slot.session_string.as_deref() != Some(stored.as_str()) {
                self.disconnect_locked(&mut slot);
            }
            if slot.client.is_none() {
                slot.client = Some(self.factory.create(&stored).await?);
                slot.session_string = Some(stored);
                *self.state.lock() = AuthState::default();
                self.peers.lock().clear();
                self.refused_channels.lock().clear();
                *self.space_channels.lock().await = None;
            }
            slot.client.clone().ok_or_else(not_authorized)?
        };
        if !client.is_connected() {
            let bounded = client.clone();
            self.guard(|| {
                let client = bounded.clone();
                self.bounded(async move { client.connect().await })
            })
            .await?;
        }
        Ok(client)
    }

    pub async fn has_stored_session(&self) -> Result<bool, DomainError> {
        let raw = self.key_store.get(TELEGRAM_SESSION).await?;
        Ok(raw.is_some_and(|value| !String::from_utf8_lossy(&value).trim().is_empty()))
    }

    pub async fn authorized_client(&self) -> Result<MtprotoClient, DomainError> {
        let client = self.client().await?;
        let known = self.state.lock().authorized;
        let authorized = match known {
            Some(value) => value,
            None => {
                let checking = client.clone();
                let value = self
                    .guard(|| {
                        let client = checking.clone();
                        self.bounded(async move { client.is_user_authorized().await })
                    })
                    .await?;
                self.state.lock().authorized = Some(value);
                value
            }
        };
        if !authorized {
            return Err(not_authorized());
        }
        Ok(client)
    }

    /// Run `operation(client)` on the signed-in client under the call policy, translating MTProto errors.
    pub async fn call<T, F, Fut>(&self, operation: F) -> Result<T, DomainError>
    where
        F: Fn(MtprotoClient) -> Fut + Send + Sync,
        Fut: Future<Output = Result<T, MtprotoError>> + Send,
        T: Send,
    {
        let client = self.authorized_client().await?;
        self.guard(|| operation(client.clone())).await
    }

    /// Like [`Self::call`] on the client whether or not it is signed in (login flows).
    pub async fn call_unauthorized<T, F, Fut>(&self, operation: F) -> Result<T, DomainError>
    where
        F: Fn(MtprotoClient) -> Fut + Send + Sync,
        Fut: Future<Output = Result<T, MtprotoError>> + Send,
        T: Send,
    {
        let client = self.client().await?;
        self.guard(|| operation(client.clone())).await
    }

    /// The signed-in account (cached until the session changes), or `None`.
    pub async fn account(&self) -> Result<Option<TelegramAccount>, DomainError> {
        if !self.has_stored_session().await? {
            // Never signed in here: answer without the network (a first launch must not wait on Telegram's DCs).
            return Ok(None);
        }
        let client = self.client().await?;
        {
            let state = self.state.lock();
            if state.authorized == Some(false) {
                return Ok(None);
            }
            if let Some(me) = &state.me {
                return Ok(Some(me.clone()));
            }
        }
        let asking = client.clone();
        let user = self
            .guard(|| {
                let client = asking.clone();
                self.bounded(async move { client.get_me().await })
            })
            .await?;
        let mut state = self.state.lock();
        match user {
            None => {
                state.authorized = Some(false);
                Ok(None)
            }
            Some(user) => {
                state.authorized = Some(true);
                let account = account_from_user(&user);
                state.me = Some(account.clone());
                Ok(Some(account))
            }
        }
    }

    /// Persist the session of a client that just signed in.
    pub async fn save_session(&self, client: &MtprotoClient) -> Result<(), DomainError> {
        let value = client.save_session();
        self.key_store.put(TELEGRAM_SESSION, value.as_bytes()).await?;
        let mut slot = self.slot.lock().await;
        if slot.client.as_ref().is_some_and(|current| current.same(client)) {
            slot.session_string = Some(value);
            let mut state = self.state.lock();
            state.authorized = Some(true);
            state.me = None;
        }
        Ok(())
    }

    /// Drop the stored session and the client (after logging out).
    pub async fn forget(&self) -> Result<(), DomainError> {
        self.key_store.delete(TELEGRAM_SESSION).await?;
        *self.space_channels.lock().await = None;
        if let Err(error) = self.key_store.delete(TELEGRAM_SPACE_CHANNELS).await {
            tracing::info!("Could not forget the channels of the shared spaces ({})", error.code);
        }
        self.reload().await;
        Ok(())
    }

    /// Disconnect; the next call reconnects with whatever session is stored then (`account_reload`).
    pub async fn reload(&self) {
        let mut slot = self.slot.lock().await;
        self.disconnect_locked(&mut slot);
    }

    pub fn mark_unauthorized(&self) {
        let mut state = self.state.lock();
        state.authorized = Some(false);
        state.me = None;
    }

    /// Input peer for a marked id; walks the dialogs once when the access hash is not known yet.
    pub async fn input_peer(&self, client: &MtprotoClient, peer_id: i64) -> Result<tl::enums::InputPeer, MtprotoError> {
        self.find_peer(client, peer_id)
            .await?
            .ok_or_else(|| MtprotoError::Domain(storage_unavailable()))
    }

    /// Like [`Self::input_peer`], with `None` when the id could not be located: neither met since this client was
    /// built (see [`Self::find_space_channel`]) nor in the dialog list. That list can be incomplete, so `None` does not
    /// say that the chat is gone.
    pub(super) async fn find_peer(
        &self,
        client: &MtprotoClient,
        peer_id: i64,
    ) -> Result<Option<tl::enums::InputPeer>, MtprotoError> {
        if let Some(cached) = self.peers.lock().get(&peer_id).cloned() {
            return Ok(Some(cached));
        }
        let mut peer = client.get_input_entity(peer_id);
        if peer.is_none() {
            let _guard = self.dialogs_lock.lock().await;
            let known = self.peers.lock().contains_key(&peer_id);
            if !known {
                // Telethon walked `iter_dialogs()` until it met the id; one full walk caches every dialog.
                for dialog in iter_dialogs(client, None).await? {
                    if let Some(input) = dialog.input_peer {
                        self.peers.lock().entry(dialog.id).or_insert(input);
                    }
                    if dialog.id == peer_id {
                        break;
                    }
                }
            }
            peer = self.peers.lock().get(&peer_id).cloned();
        }
        if let Some(peer) = &peer {
            self.peers.lock().insert(peer_id, peer.clone());
        }
        Ok(peer)
    }

    /// [`Self::find_peer`] for a channel of a shared space, whose access hash also survives restarts: once this account
    /// is out of a channel no list has it, and only the hash lets Telegram be asked about it.
    pub(super) async fn find_space_channel(
        &self,
        client: &MtprotoClient,
        channel_id: i64,
    ) -> Result<Option<tl::enums::InputPeer>, MtprotoError> {
        let stored = self.stored_channel_hash(channel_id).await?;
        let met = self.peers.lock().contains_key(&channel_id);
        if !met && let Some(peer) = stored.and_then(|hash| channel_peer(channel_id, hash)) {
            self.remember_peer(channel_id, peer.clone());
            return Ok(Some(peer));
        }
        let found = self.find_peer(client, channel_id).await?;
        if let Some(tl::enums::InputPeer::Channel(channel)) = &found
            && stored != Some(channel.access_hash)
        {
            self.store_channel_hash(channel_id, channel.access_hash).await?;
        }
        Ok(found)
    }

    /// Telegram refused `refused` as the name of `channel_id` (`CHANNEL_INVALID`): the access hash is not, or is no
    /// longer, this account's. Learns the channel's hash again from what this client met since, else from the dialog
    /// list. `None` when nothing else names it, which says nothing about whether the channel exists: the old hash stays,
    /// and the list is not walked again for it until [`RELEARN_PAUSE`] passes.
    pub(super) async fn relearn_channel(
        &self,
        client: &MtprotoClient,
        channel_id: i64,
        refused: &tl::enums::InputPeer,
    ) -> Result<Option<tl::enums::InputPeer>, MtprotoError> {
        let other = |peer: &tl::enums::InputPeer| peer != refused;
        let known = |session: &Self| {
            let cached = session.peers.lock().get(&channel_id).cloned();
            cached
                .filter(other)
                .or_else(|| client.get_input_entity(channel_id).filter(other))
        };
        let mut found = known(self);
        if found.is_none() {
            let _guard = self.dialogs_lock.lock().await;
            // Whoever held the lock may have learned it.
            found = known(self);
            if found.is_none() && !self.refused_lately(channel_id, refused) {
                found = iter_dialogs(client, None)
                    .await?
                    .into_iter()
                    .find(|dialog| dialog.id == channel_id)
                    .and_then(|dialog| dialog.input_peer)
                    .filter(other);
                if found.is_none() {
                    self.note_refused(channel_id, refused);
                }
            }
        }
        if let Some(peer) = &found {
            self.remember_peer(channel_id, peer.clone());
            if let tl::enums::InputPeer::Channel(channel) = peer
                && self.stored_channel_hash(channel_id).await?.is_some()
            {
                self.store_channel_hash(channel_id, channel.access_hash).await?;
            }
            tracing::info!("Learned the access hash of a shared space channel again");
        }
        Ok(found)
    }

    pub(super) fn note_refused(&self, channel_id: i64, refused: &tl::enums::InputPeer) {
        let refusal = (refused.clone(), Instant::now());
        self.refused_channels.lock().insert(channel_id, refusal);
    }

    fn refused_lately(&self, channel_id: i64, refused: &tl::enums::InputPeer) -> bool {
        let known = self.refused_channels.lock();
        known
            .get(&channel_id)
            .is_some_and(|(peer, at)| peer == refused && at.elapsed() < RELEARN_PAUSE)
    }

    // `space_channels` is never held across a request to Telegram: every space waits for it.

    async fn stored_channel_hash(&self, channel_id: i64) -> Result<Option<i64>, MtprotoError> {
        let mut stored = self.space_channels.lock().await;
        let hashes = self.load_channel_hashes(&mut stored).await?;
        Ok(hashes.get(&channel_id).copied())
    }

    async fn store_channel_hash(&self, channel_id: i64, access_hash: i64) -> Result<(), MtprotoError> {
        let mut stored = self.space_channels.lock().await;
        let hashes = self.load_channel_hashes(&mut stored).await?;
        let mut changed = hashes.clone();
        changed.insert(channel_id, access_hash);
        let bytes = serde_json::to_vec(&changed).map_err(|_| DomainError::integrity("space_channels"))?;
        self.key_store.put(TELEGRAM_SPACE_CHANNELS, &bytes).await?;
        *hashes = changed;
        Ok(())
    }

    async fn load_channel_hashes<'a>(
        &self,
        stored: &'a mut Option<BTreeMap<i64, i64>>,
    ) -> Result<&'a mut BTreeMap<i64, i64>, MtprotoError> {
        let hashes = match stored.take() {
            Some(hashes) => hashes,
            // Unreadable means learning them again.
            None => self
                .key_store
                .get(TELEGRAM_SPACE_CHANNELS)
                .await?
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default(),
        };
        Ok(stored.insert(hashes))
    }

    pub fn remember_peer(&self, peer_id: i64, peer: tl::enums::InputPeer) {
        self.peers.lock().insert(peer_id, peer);
    }

    /// Bound a short request with `short_request_timeout_seconds` (a timeout is `telegram_network`).
    pub fn bounded<T, Fut>(&self, operation: Fut) -> impl Future<Output = Result<T, MtprotoError>> + Send + use<T, Fut>
    where
        Fut: Future<Output = Result<T, MtprotoError>> + Send,
    {
        let timeout = Duration::from_millis(self.short_request_timeout_ms.load(Ordering::SeqCst));
        async move {
            match tokio::time::timeout(timeout, operation).await {
                Ok(result) => result,
                Err(_) => Err(MtprotoError::Timeout),
            }
        }
    }

    async fn guard<T, F, Fut>(&self, operation: F) -> Result<T, DomainError>
    where
        F: Fn() -> Fut + Send + Sync,
        Fut: Future<Output = Result<T, MtprotoError>> + Send,
    {
        match run_with_policy(self.policy.as_ref(), operation).await {
            Ok(value) => Ok(value),
            Err(error) => {
                let mapped = to_domain_error(&error);
                if mapped.code == TELEGRAM_NOT_AUTHORIZED {
                    self.mark_unauthorized();
                }
                Err(mapped)
            }
        }
    }

    fn disconnect_locked(&self, slot: &mut ClientSlot) {
        self.uploads.lock().close();
        let client = slot.client.take();
        slot.session_string = None;
        *self.state.lock() = AuthState::default();
        self.peers.lock().clear();
        if let Some(client) = client {
            // A dead connection is already disconnected.
            client.disconnect();
        }
    }
}

pub fn account_from_user(user: &tl::types::User) -> TelegramAccount {
    let names: Vec<&str> = [user.first_name.as_deref(), user.last_name.as_deref()]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    let display = if names.is_empty() {
        user.username
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Telegram".to_string())
    } else {
        names.join(" ")
    };
    TelegramAccount {
        user_id: user.id,
        display_name: display,
        username: user.username.clone(),
        phone_masked: mask_phone(user.phone.as_deref()),
        premium: user.premium,
    }
}

/// `+57 ••• ••• 12`: enough to recognize the account, never the full number.
pub fn mask_phone(phone: Option<&str>) -> Option<String> {
    let digits: String = phone.unwrap_or("").chars().filter(char::is_ascii_digit).collect();
    if digits.len() < 4 {
        return None;
    }
    Some(format!("+{} ••• ••• {}", &digits[..2], &digits[digits.len() - 2..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phones_are_masked() {
        assert_eq!(mask_phone(Some("+57 300 123 4512")).as_deref(), Some("+57 ••• ••• 12"));
        assert_eq!(mask_phone(Some("573001234512")).as_deref(), Some("+57 ••• ••• 12"));
        assert_eq!(mask_phone(Some("123")), None);
        assert_eq!(mask_phone(None), None);
    }

    #[test]
    fn a_stored_channel_is_named_by_its_marked_id_and_hash() {
        let marked = super::super::client::marked_channel_id(1234);
        let Some(tl::enums::InputPeer::Channel(channel)) = channel_peer(marked, 99) else {
            panic!("a channel");
        };
        assert_eq!((channel.channel_id, channel.access_hash), (1234, 99));
        for other in [0, 77, -77, -CHANNEL_ID_OFFSET, i64::MIN] {
            assert!(channel_peer(other, 99).is_none(), "{other} is not a channel");
        }
    }

    #[test]
    fn direct_policy_never_retries() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let attempts = std::sync::atomic::AtomicU32::new(0);
        let result: Result<(), MtprotoError> = runtime.block_on(run_with_policy(&DirectPolicy, || {
            attempts.fetch_add(1, Ordering::SeqCst);
            async { Err(MtprotoError::Timeout) }
        }));
        assert!(matches!(result, Err(MtprotoError::Timeout)));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn unlimited_transfers_never_block() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let limits = UnlimitedTransfers;
            let _a = limits.upload_slot().await;
            let _b = limits.upload_slot().await;
            limits.consume_upload(10).await;
        });
    }
}
