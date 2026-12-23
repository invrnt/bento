//! The MTProto client of this process: a grammers [`SenderPool`] on an in-memory copy of the stored session.
//!
//! This plays the role of Telethon's `TelegramClient` for the adapters. grammers' high-level `Client` covers
//! the connection, raw `invoke`, and 2FA (SRP); everything Bento needs beyond that is raw TL here or in the
//! adapters:
//!
//! - DC migration on `PHONE_MIGRATE`/`NETWORK_MIGRATE`/`USER_MIGRATE` (Telethon `_switch_dc`), on QR login
//!   `auth.loginTokenMigrateTo`, and for files (`FILE_MIGRATE`, document `dc_id`), exporting the authorization to
//!   other DCs (`auth.exportAuthorization` / `auth.importAuthorization`) as Telethon's exported senders did.
//! - An in-memory entity cache (marked peer id → input peer), filled from every response that carries chats and
//!   users, like Telethon's in-memory `StringSession` entity cache.
//! - A raw update reader on the pool's update channel: `updateLoginToken` wakes a pending QR login and new
//!   channel messages wake `wait_for_activity` listeners (Telethon `events.NewMessage(chats=...)`).
//!
//! Flood waits are never slept inside grammers (the pool's retry policy has a zero threshold); the session's
//! `CallPolicy` owns them, like Telethon's `flood_sleep_threshold=0`.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use grammers_client::Client;
use grammers_mtsender::{AutoSleep, ConnectionParams, InvocationError, SenderPool, SenderPoolHandle};
use grammers_session::Session as _;
use grammers_session::storages::MemorySession;
use grammers_session::updates::UpdatesLike;
use grammers_tl_types as tl;
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc};
use tokio::task::JoinHandle;

use super::errors::MtprotoError;
use super::fast_upload::FastUploadConfig;
use super::session_string::{self, SessionStringError};

/// Offset Telegram's Bot API (and Telethon's marked ids) add to channel ids: `-100xxxxxxxxxx`.
pub const CHANNEL_ID_OFFSET: i64 = 1_000_000_000_000;
/// Largest request part (`upload.getFile` limit and `saveFilePart` size).
pub const MAX_CHUNK_SIZE: i32 = 512 * 1024;

/// Telethon `utils.get_peer_id` for a channel.
pub fn marked_channel_id(channel_id: i64) -> i64 {
    -(CHANNEL_ID_OFFSET + channel_id)
}

/// Telethon `utils.get_peer_id` for a basic group.
pub fn marked_chat_id(chat_id: i64) -> i64 {
    -chat_id
}

/// Telethon `utils.get_peer_id` for any peer.
pub fn marked_peer_id(peer: &tl::enums::Peer) -> i64 {
    match peer {
        tl::enums::Peer::User(user) => user.user_id,
        tl::enums::Peer::Chat(chat) => marked_chat_id(chat.chat_id),
        tl::enums::Peer::Channel(channel) => marked_channel_id(channel.channel_id),
    }
}

/// Telethon `utils.get_peer_id` for an input peer (`None` for `InputPeerEmpty`/`InputPeerSelf`).
pub fn marked_input_peer_id(peer: &tl::enums::InputPeer) -> Option<i64> {
    match peer {
        tl::enums::InputPeer::Chat(chat) => Some(marked_chat_id(chat.chat_id)),
        tl::enums::InputPeer::User(user) => Some(user.user_id),
        tl::enums::InputPeer::Channel(channel) => Some(marked_channel_id(channel.channel_id)),
        tl::enums::InputPeer::UserFromMessage(user) => Some(user.user_id),
        tl::enums::InputPeer::ChannelFromMessage(channel) => Some(marked_channel_id(channel.channel_id)),
        tl::enums::InputPeer::Empty | tl::enums::InputPeer::PeerSelf => None,
    }
}

/// Telethon `utils.get_input_channel`.
pub fn input_channel(peer: &tl::enums::InputPeer) -> Option<tl::enums::InputChannel> {
    match peer {
        tl::enums::InputPeer::Channel(channel) => Some(
            tl::types::InputChannel {
                channel_id: channel.channel_id,
                access_hash: channel.access_hash,
            }
            .into(),
        ),
        tl::enums::InputPeer::ChannelFromMessage(channel) => Some(
            tl::types::InputChannelFromMessage {
                peer: channel.peer.clone(),
                msg_id: channel.msg_id,
                channel_id: channel.channel_id,
            }
            .into(),
        ),
        _ => None,
    }
}

/// Input peer of a chat object (`utils.get_input_peer`), `None` for min/empty entities without an access hash.
pub fn input_peer_of_chat(chat: &tl::enums::Chat) -> Option<(i64, tl::enums::InputPeer)> {
    match chat {
        tl::enums::Chat::Chat(chat) => Some((
            marked_chat_id(chat.id),
            tl::types::InputPeerChat { chat_id: chat.id }.into(),
        )),
        tl::enums::Chat::Forbidden(chat) => Some((
            marked_chat_id(chat.id),
            tl::types::InputPeerChat { chat_id: chat.id }.into(),
        )),
        tl::enums::Chat::Channel(channel) if !channel.min => channel.access_hash.map(|access_hash| {
            (
                marked_channel_id(channel.id),
                tl::types::InputPeerChannel {
                    channel_id: channel.id,
                    access_hash,
                }
                .into(),
            )
        }),
        tl::enums::Chat::ChannelForbidden(channel) => Some((
            marked_channel_id(channel.id),
            tl::types::InputPeerChannel {
                channel_id: channel.id,
                access_hash: channel.access_hash,
            }
            .into(),
        )),
        _ => None,
    }
}

/// Input peer of a user object, `None` for min users and users without an access hash.
pub fn input_peer_of_user(user: &tl::enums::User) -> Option<(i64, tl::enums::InputPeer)> {
    match user {
        tl::enums::User::User(user) if !user.min => user.access_hash.map(|access_hash| {
            let peer: tl::enums::InputPeer = if user.is_self {
                tl::enums::InputPeer::PeerSelf
            } else {
                tl::types::InputPeerUser {
                    user_id: user.id,
                    access_hash,
                }
                .into()
            };
            (user.id, peer)
        }),
        _ => None,
    }
}

/// How this device presents itself to Telegram (`initConnection`), plus Bento's application credentials.
#[derive(Clone)]
pub struct ClientOptions {
    pub api_id: i32,
    pub api_hash: String,
    pub device_model: String,
    pub system_version: String,
    pub app_version: String,
    pub use_ipv6: bool,
}

impl std::fmt::Debug for ClientOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientOptions")
            .field("api_id", &self.api_id)
            .field("api_hash", &"<redacted>")
            .field("device_model", &self.device_model)
            .field("system_version", &self.system_version)
            .field("app_version", &self.app_version)
            .finish()
    }
}

/// Wake-ups the raw update reader delivers.
#[derive(Default)]
struct UpdateSignals {
    /// `updateLoginToken`: the QR token was accepted by another session.
    login_token: Notify,
    next_listener: AtomicU64,
    /// `(id, marked channel ids, notify)`: new messages in those channels wake `notify`.
    listeners: parking_lot::Mutex<Vec<(u64, HashSet<i64>, Arc<Notify>)>>,
}

impl UpdateSignals {
    fn new_channel_message(&self, channel_id: i64) {
        for (_, chats, notify) in self.listeners.lock().iter() {
            if chats.contains(&channel_id) {
                notify.notify_one();
            }
        }
    }

    /// A gap (connection closed, `updatesTooLong`): Telethon would catch up and deliver the messages; without
    /// a message box the listeners are woken so they poll instead.
    fn gap(&self) {
        for (_, _, notify) in self.listeners.lock().iter() {
            notify.notify_one();
        }
    }
}

struct Inner {
    client: Client,
    session: Arc<MemorySession>,
    handle: SenderPoolHandle,
    options: ClientOptions,
    pool_task: JoinHandle<()>,
    updates_task: JoinHandle<()>,
    signals: Arc<UpdateSignals>,
    exported_dcs: AsyncMutex<HashSet<i32>>,
    entities: parking_lot::Mutex<HashMap<i64, tl::enums::InputPeer>>,
    connected: AtomicBool,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.handle.quit();
        self.updates_task.abort();
        self.pool_task.abort();
    }
}

/// One MTProto connection pool on one session. Cheap to clone; dropping the last clone disconnects.
#[derive(Clone)]
pub struct MtprotoClient(Arc<Inner>);

impl MtprotoClient {
    /// A client on an in-memory copy of the Telethon `session_string` (empty: not signed in). Nothing touches
    /// the network until the first request. Must be called inside a tokio runtime.
    pub fn new(session_string: &str, options: ClientOptions) -> Result<Self, SessionStringError> {
        let telethon = session_string::decode_string_session(session_string)?;
        let session = Arc::new(session_string::memory_session(telethon.as_ref()));
        let params = ConnectionParams {
            device_model: options.device_model.clone(),
            system_version: options.system_version.clone(),
            app_version: options.app_version.clone(),
            use_ipv6: options.use_ipv6,
            // Flood waits are never slept here (`flood_sleep_threshold=0`); a dropped connection is retried once
            // on a new one, as Telethon's reconnect re-sent pending requests.
            retry_policy: Box::new(AutoSleep {
                tries: NonZeroU32::new(2).unwrap_or(NonZeroU32::MIN),
                threshold: Duration::ZERO,
                io_errors_as_flood_of: Some(Duration::from_secs(1)),
            }),
            ..ConnectionParams::default()
        };
        let SenderPool {
            runner,
            handle,
            updates,
        } = SenderPool::with_configuration(Arc::clone(&session), options.api_id, params);
        let thin = handle.thin.clone();
        let client = Client::new(handle);
        let pool_task = tokio::spawn(runner.run());
        let signals = Arc::new(UpdateSignals::default());
        let updates_task = tokio::spawn(read_updates(updates, Arc::clone(&signals)));
        Ok(Self(Arc::new(Inner {
            client,
            session,
            handle: thin,
            options,
            pool_task,
            updates_task,
            signals,
            exported_dcs: AsyncMutex::new(HashSet::new()),
            entities: parking_lot::Mutex::new(HashMap::new()),
            connected: AtomicBool::new(false),
        })))
    }

    pub fn same(&self, other: &MtprotoClient) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn api_id(&self) -> i32 {
        self.0.options.api_id
    }

    pub fn api_hash(&self) -> &str {
        &self.0.options.api_hash
    }

    /// The grammers client (for helpers grammers does have, e.g. `check_password`).
    pub fn raw(&self) -> &Client {
        &self.0.client
    }

    pub fn is_connected(&self) -> bool {
        self.0.connected.load(Ordering::SeqCst) && !self.0.pool_task.is_finished()
    }

    /// Telethon `connect()`. grammers connects on demand (first request per DC), so this only marks the client
    /// as in use; the first request carries the bounded timeout instead.
    pub async fn connect(&self) -> Result<(), MtprotoError> {
        if self.0.pool_task.is_finished() {
            return Err(MtprotoError::Invocation(InvocationError::Dropped(
                "the connection pool stopped",
            )));
        }
        self.0.connected.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Stop the pool (pending requests fail with `Dropped`).
    pub fn disconnect(&self) {
        self.0.connected.store(false, Ordering::SeqCst);
        self.0.handle.quit();
    }

    pub fn home_dc_id(&self) -> i32 {
        self.0.session.home_dc_id().unwrap_or(2)
    }

    /// Home DC address, permanent authorization key, and `initConnection` metadata for a dedicated fast upload
    /// connection (`FastUploadSender`), or `None` when the client has no authorization key or usable address yet.
    pub fn upload_endpoint(&self) -> Option<FastUploadConfig> {
        let dc_id = self.home_dc_id();
        let dc = self.0.session.dc_option(dc_id).ok()??;
        let auth_key = dc.auth_key?;
        let address = if self.0.options.use_ipv6 {
            std::net::SocketAddr::V6(dc.ipv6)
        } else {
            std::net::SocketAddr::V4(dc.ipv4)
        };
        if address.ip().is_unspecified() || address.port() == 0 {
            return None;
        }
        Some(FastUploadConfig {
            address,
            auth_key: zeroize::Zeroizing::new(auth_key),
            api_id: self.0.options.api_id,
            device_model: self.0.options.device_model.clone(),
            system_version: self.0.options.system_version.clone(),
            app_version: self.0.options.app_version.clone(),
        })
    }

    /// Telethon `client.session.save()`: the `StringSession` of the current home DC and its auth key.
    pub fn save_session(&self) -> String {
        session_string::save_memory_session(&self.0.session, self.0.options.use_ipv6)
    }

    /// Invoke in the home DC. `*_MIGRATE` answers (only seen before sign-in) move the home DC and retry once,
    /// like Telethon's `_switch_dc`.
    pub async fn invoke<R: tl::RemoteCall>(&self, request: &R) -> Result<R::Return, MtprotoError> {
        match self.0.client.invoke(request).await {
            Ok(value) => Ok(value),
            Err(InvocationError::Rpc(error))
                if error.code == 303
                    && matches!(
                        error.name.as_str(),
                        "PHONE_MIGRATE" | "NETWORK_MIGRATE" | "USER_MIGRATE"
                    ) =>
            {
                let new_dc = error
                    .value
                    .map(|value| value as i32)
                    .ok_or(MtprotoError::Invocation(InvocationError::Rpc(error.clone())))?;
                self.switch_dc(new_dc).await?;
                Ok(self.0.client.invoke(request).await?)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Make `dc_id` the home DC (login migrations). The old connection is closed; a new auth key is created for
    /// the new DC on first use.
    pub async fn switch_dc(&self, dc_id: i32) -> Result<(), MtprotoError> {
        let old = self.home_dc_id();
        if old == dc_id {
            return Ok(());
        }
        self.0.handle.disconnect_from_dc(old);
        self.0
            .session
            .set_home_dc_id(dc_id)
            .await
            .map_err(|error| MtprotoError::Invocation(InvocationError::Session(Box::new(error))))?;
        self.0.exported_dcs.lock().await.clear();
        Ok(())
    }

    /// Invoke in another DC with this account's authorization exported there first (Telethon's exported senders).
    pub async fn invoke_in_dc<R: tl::RemoteCall>(&self, dc_id: i32, request: &R) -> Result<R::Return, MtprotoError> {
        if dc_id == self.home_dc_id() {
            return self.invoke(request).await;
        }
        self.export_auth_to(dc_id, false).await?;
        match self.0.client.invoke_in_dc(dc_id, request).await {
            Ok(value) => Ok(value),
            Err(InvocationError::Rpc(error)) if error.name == "AUTH_KEY_UNREGISTERED" => {
                self.export_auth_to(dc_id, true).await?;
                Ok(self.0.client.invoke_in_dc(dc_id, request).await?)
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn export_auth_to(&self, dc_id: i32, force: bool) -> Result<(), MtprotoError> {
        let mut exported = self.0.exported_dcs.lock().await;
        if !force && exported.contains(&dc_id) {
            return Ok(());
        }
        let tl::enums::auth::ExportedAuthorization::Authorization(authorization) =
            self.invoke(&tl::functions::auth::ExportAuthorization { dc_id }).await?;
        self.0
            .client
            .invoke_in_dc(
                dc_id,
                &tl::functions::auth::ImportAuthorization {
                    id: authorization.id,
                    bytes: authorization.bytes,
                },
            )
            .await?;
        exported.insert(dc_id);
        Ok(())
    }

    /// Telethon `is_user_authorized()`: `updates.getState` succeeds only with a signed-in key. It also tells
    /// Telegram to start pushing updates to this connection.
    pub async fn is_user_authorized(&self) -> Result<bool, MtprotoError> {
        match self.invoke(&tl::functions::updates::GetState {}).await {
            Ok(_) => Ok(true),
            Err(MtprotoError::Invocation(InvocationError::Rpc(error))) if error.code == 401 => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Telethon `get_me()`: `None` when the key is not signed in.
    pub async fn get_me(&self) -> Result<Option<tl::types::User>, MtprotoError> {
        let users = match self
            .invoke(&tl::functions::users::GetUsers {
                id: vec![tl::enums::InputUser::UserSelf],
            })
            .await
        {
            Ok(users) => users,
            Err(MtprotoError::Invocation(InvocationError::Rpc(error))) if error.code == 401 => return Ok(None),
            Err(error) => return Err(error),
        };
        self.cache_entities(&[], &users);
        Ok(users.into_iter().find_map(|user| match user {
            tl::enums::User::User(user) => Some(user),
            tl::enums::User::Empty(_) => None,
        }))
    }

    /// Remember the input peers of every chat and user a response carried (Telethon's entity cache).
    pub fn cache_entities(&self, chats: &[tl::enums::Chat], users: &[tl::enums::User]) {
        let mut entities = self.0.entities.lock();
        for chat in chats {
            if let Some((id, peer)) = input_peer_of_chat(chat) {
                entities.insert(id, peer);
            }
        }
        for user in users {
            if let Some((id, peer)) = input_peer_of_user(user) {
                entities.insert(id, peer);
            }
        }
    }

    /// Telethon `get_input_entity(peer_id)` from the in-memory cache only (`None` instead of `ValueError`).
    pub fn get_input_entity(&self, peer_id: i64) -> Option<tl::enums::InputPeer> {
        self.0.entities.lock().get(&peer_id).cloned()
    }

    /// Notify `notify` on every new message in one of the marked channel ids (`events.NewMessage(chats=...)`).
    pub fn add_channel_listener(&self, chats: HashSet<i64>, notify: Arc<Notify>) -> u64 {
        let id = self.0.signals.next_listener.fetch_add(1, Ordering::SeqCst);
        self.0.signals.listeners.lock().push((id, chats, notify));
        id
    }

    pub fn remove_channel_listener(&self, id: u64) {
        self.0
            .signals
            .listeners
            .lock()
            .retain(|(listener, _, _)| *listener != id);
    }

    /// Resolves after the next `updateLoginToken` (or immediately if one arrived since the last wait).
    pub async fn login_token_accepted(&self) {
        self.0.signals.login_token.notified().await;
    }
}

async fn read_updates(mut updates: mpsc::Receiver<UpdatesLike>, signals: Arc<UpdateSignals>) {
    while let Some(batch) = updates.recv().await {
        match batch {
            UpdatesLike::Updates(updates) => match updates {
                tl::enums::Updates::UpdateShort(short) => handle_update(&short.update, &signals),
                tl::enums::Updates::Combined(combined) => combined
                    .updates
                    .iter()
                    .for_each(|update| handle_update(update, &signals)),
                tl::enums::Updates::Updates(full) => {
                    full.updates.iter().for_each(|update| handle_update(update, &signals))
                }
                tl::enums::Updates::TooLong => signals.gap(),
                _ => {}
            },
            UpdatesLike::ConnectionClosed | UpdatesLike::MalformedUpdates => signals.gap(),
            _ => {}
        }
    }
}

fn handle_update(update: &tl::enums::Update, signals: &UpdateSignals) {
    match update {
        tl::enums::Update::LoginToken => signals.login_token.notify_one(),
        tl::enums::Update::NewChannelMessage(new) => {
            if let Some(peer) = message_peer(&new.message) {
                signals.new_channel_message(marked_peer_id(peer));
            }
        }
        tl::enums::Update::ChannelTooLong(too_long) => {
            signals.new_channel_message(marked_channel_id(too_long.channel_id))
        }
        _ => {}
    }
}

fn message_peer(message: &tl::enums::Message) -> Option<&tl::enums::Peer> {
    match message {
        tl::enums::Message::Message(message) => Some(&message.peer_id),
        tl::enums::Message::Service(message) => Some(&message.peer_id),
        tl::enums::Message::Empty(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marked_ids_follow_telethon() {
        assert_eq!(marked_channel_id(1234567890), -1001234567890);
        assert_eq!(marked_chat_id(42), -42);
        assert_eq!(marked_peer_id(&tl::types::PeerUser { user_id: 7 }.into()), 7);
        assert_eq!(
            marked_peer_id(&tl::types::PeerChannel { channel_id: 5 }.into()),
            -1000000000005
        );
        let peer: tl::enums::InputPeer = tl::types::InputPeerChannel {
            channel_id: 5,
            access_hash: 9,
        }
        .into();
        assert_eq!(marked_input_peer_id(&peer), Some(-1000000000005));
        assert!(matches!(input_channel(&peer), Some(tl::enums::InputChannel::Channel(c)) if c.access_hash == 9));
        assert_eq!(marked_input_peer_id(&tl::enums::InputPeer::PeerSelf), None);
    }

    #[test]
    fn listeners_are_woken_for_their_channels_only() {
        let signals = UpdateSignals::default();
        let notify = Arc::new(Notify::new());
        signals
            .listeners
            .lock()
            .push((1, HashSet::from([-1000000000005]), Arc::clone(&notify)));
        signals.new_channel_message(-1000000000006);
        signals.new_channel_message(-1000000000005);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let woke = runtime.block_on(async {
            tokio::time::timeout(Duration::from_millis(50), notify.notified())
                .await
                .is_ok()
        });
        assert!(woke);
    }

    #[tokio::test]
    async fn a_listener_never_takes_the_wake_up_of_another() {
        let signals = UpdateSignals::default();
        let notifies = [Arc::new(Notify::new()), Arc::new(Notify::new())];
        for (id, notify) in notifies.iter().enumerate() {
            let chats = HashSet::from([-1_000_000_000_005 - id as i64]);
            signals.listeners.lock().push((id as u64, chats, Arc::clone(notify)));
        }
        let woke = |index: usize| {
            let notify = Arc::clone(&notifies[index]);
            async move {
                tokio::time::timeout(Duration::from_millis(20), notify.notified())
                    .await
                    .is_ok()
            }
        };
        signals.new_channel_message(-1_000_000_000_006);
        assert!(!woke(0).await);
        assert!(woke(1).await);
        signals.gap();
        assert!(woke(0).await && woke(1).await);
    }
}
