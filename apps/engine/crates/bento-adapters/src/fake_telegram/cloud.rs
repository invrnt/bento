//! Filesystem-backed simulation of Telegram with several accounts, shared by every Bento instance using the
//! directory (the layout and JSON stay those earlier Bento versions wrote).
//!
//! Layout: `cloud.json` (accounts with their contacts and chat folders, authorizations, login tokens, the
//! invite-link index, id counters) and `chats/<dir>/chat.json` (metadata, members, invite links, join requests and
//! the message log) with documents in `chats/<dir>/docs/<message_id>.bin`. Groups and channels (negative ids) are
//! one directory each; private chats (positive ids: Saved Messages and one-to-one chats) are per account, because
//! their id is the peer's user id: the default account keeps `chats/<id>`, any other account uses
//! `chats/u<user_id>_<id>`.
//!
//! Every operation acts as one account, the `actor` argument (None: the default account, "Ana Demo"), and is
//! checked like Telegram checks it (membership, admin rights). Rejections return `storage_unavailable` with the RPC
//! error name as `details.reason`, which is what the MTProto adapter makes of the same Telegram errors.
//! Every mutation holds the exclusive `.lock`; every file is replaced atomically, so readers never lock.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, ThreadId};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value};

use bento_domain::account::TelegramAccount;
use bento_domain::errors::DomainError;
use bento_domain::telegram::{TelegramChatKind, TelegramMediaKind};

use super::chatstate::{self, Payload, array, array_mut, isoformat, json_int, json_opt_str, object_mut, parse_date};
use super::media;
use super::model::{
    CHAT_ADMIN_REQUIRED, ChatRole, DocumentSource, DocumentUpload, FakeAdminRights, FakeAuthorization, FakeChat,
    FakeInvite, FakeInviteCheck, FakeInviteImporter, FakeLoginToken, FakeMessage, FakeParticipant, FakePerson,
    MESSAGE_AUTHOR_REQUIRED, MESSAGE_DELETE_FORBIDDEN, account_error, decode_token, details, encode_token, io_error,
    missing_remote, telegram_error, validation_failed,
};
use super::options::FakeTelegramOptions;
use super::people::{self, DEFAULT_USER_ID, FAKE_USER, phone_authorization_id, seed_date};
use super::store::{self, FileLock, TempFile};

pub use super::people::PHONE_AUTHORIZATION_ID;

pub const MAX_TEXT_CHARS: usize = 4096;
pub const MAX_CAPTION_CHARS: usize = 1024;
pub const MAX_DOCUMENT_BYTES: u64 = 2000 * 1024 * 1024;
const CHANNEL_ID_BASE: i64 = 1_001_000_000_000;
const LOGIN_TOKEN_GRACE_MINUTES: i64 = 5;
pub const FAULT_KINDS: [&str; 2] = ["flood_wait", "network"];
const PALETTE: [media::Rgb; 5] = [
    (244, 162, 97),
    (231, 111, 81),
    (42, 157, 143),
    (38, 70, 83),
    (233, 196, 106),
];
const AVATAR_COLORS: [media::Rgb; 4] = [(42, 157, 143), (233, 196, 106), (244, 162, 97), (231, 111, 81)];
const CARLOS: i64 = 777000002;
const BETO: i64 = 777000003;
const FAMILY_GROUP_ID: i64 = -400000001;

/// Seconds since the Unix epoch, like `time.time`.
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

pub fn system_clock() -> Clock {
    Arc::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs_f64())
            .unwrap_or(0.0)
    })
}

/// `datetime.fromtimestamp(seconds, UTC)`.
pub fn datetime_from_seconds(seconds: f64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp_micros((seconds * 1_000_000.0).round() as i64)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

/// `timedelta(seconds=value)`.
pub fn seconds(value: f64) -> Duration {
    Duration::microseconds((value * 1_000_000.0).round() as i64)
}

pub fn media_kind_for(mime_type: &str) -> TelegramMediaKind {
    match mime_type.split('/').next().unwrap_or("") {
        "image" => TelegramMediaKind::Photo,
        "video" => TelegramMediaKind::Video,
        "audio" => TelegramMediaKind::Audio,
        _ => TelegramMediaKind::Document,
    }
}

/// Anything held for the duration of a `locked()` section.
pub trait Held {}
impl<T: ?Sized> Held for T {}

/// An exclusive section of the fake cloud: the directory's file lock, or a remote lease. Released when dropped.
pub struct CloudLock<'a> {
    _hold: Option<Box<dyn Held + 'a>>,
}

impl<'a> CloudLock<'a> {
    pub fn new<T: 'a>(hold: T) -> Self {
        Self {
            _hold: Some(Box::new(hold)),
        }
    }

    /// A section that holds nothing (already inside an outer section).
    pub fn nested() -> Self {
        Self { _hold: None }
    }
}

/// Keyword arguments of `post_message`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PostMessageOptions {
    pub text: Option<String>,
    pub document: Option<DocumentUpload>,
    pub pin: bool,
    pub date: Option<DateTime<Utc>>,
}

/// Keyword arguments of `add_account`.
#[derive(Debug, Clone, PartialEq)]
pub struct AddAccountOptions {
    pub name: Option<String>,
    pub username: Option<String>,
    pub phone: Option<String>,
    pub contacts: Vec<i64>,
    pub photo: bool,
}

impl Default for AddAccountOptions {
    fn default() -> Self {
        Self {
            name: None,
            username: None,
            phone: None,
            contacts: Vec::new(),
            photo: true,
        }
    }
}

/// Keyword arguments of `export_chat_invite`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExportInviteOptions {
    pub request_needed: bool,
    pub expire_date: Option<DateTime<Utc>>,
    pub usage_limit: Option<i64>,
    pub title: Option<String>,
}

/// The fake cloud's public operations, served by the directory (`FakeTelegramCloud`) or over HTTP
/// (`RemoteFakeTelegramCloud`). Everything is blocking: async callers go through `FakeTelegramSession::run`.
pub trait FakeCloud: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
    /// The default account (kept for single-account callers).
    fn user(&self) -> TelegramAccount {
        FAKE_USER.clone()
    }
    /// Exclusive across processes and threads; re-entrant within a thread.
    fn locked(&self) -> Result<CloudLock<'_>, DomainError>;
    fn ensure_ready(&self) -> Result<(), DomainError>;
    fn chat_log_path(&self, chat_id: i64, actor: Option<i64>) -> Result<PathBuf, DomainError>;
    fn chat_signature(&self, chat_id: i64, actor: Option<i64>) -> Result<Option<(i64, i64, i64)>, DomainError>;
    /// A local file holding the message's document.
    fn document_path(&self, chat_id: i64, message_id: i64, actor: Option<i64>) -> Result<PathBuf, DomainError>;

    // Accounts
    fn people(&self) -> Result<Vec<FakePerson>, DomainError>;
    fn person(&self, user_id: i64) -> Result<FakePerson, DomainError>;
    fn account(&self, user_id: Option<i64>) -> Result<TelegramAccount, DomainError>;
    fn resolve_account(&self, reference: Option<&str>) -> Result<i64, DomainError>;
    fn account_for_phone(&self, phone: &str) -> Result<Option<i64>, DomainError>;
    fn add_account(&self, short: &str, options: &AddAccountOptions) -> Result<FakePerson, DomainError>;
    fn add_contact(&self, user_id: i64, contact_id: i64) -> Result<(), DomainError>;
    fn profile_photo(&self, user_id: Option<i64>) -> Result<Option<Vec<u8>>, DomainError>;

    // Authorizations
    fn authorizations(&self, user_id: Option<i64>) -> Result<Vec<FakeAuthorization>, DomainError>;
    fn authorization(&self, authorization_id: &str) -> Result<Option<FakeAuthorization>, DomainError>;
    fn create_authorization(
        &self,
        options: &FakeTelegramOptions,
        user_id: Option<i64>,
    ) -> Result<FakeAuthorization, DomainError>;
    fn remove_authorization(
        &self,
        authorization_id: Option<&str>,
        authorization_hash: Option<i64>,
        user_id: Option<i64>,
    ) -> Result<Option<FakeAuthorization>, DomainError>;
    fn touch_authorization(&self, authorization_id: &str) -> Result<(), DomainError>;
    fn issue_login_token(&self, options: &FakeTelegramOptions) -> Result<FakeLoginToken, DomainError>;
    fn login_token(&self, token: &[u8]) -> Result<Option<FakeLoginToken>, DomainError>;
    fn approve_login_token(&self, token: &[u8], approver_id: &str) -> Result<FakeAuthorization, DomainError>;
    fn approve_pending_logins(&self) -> Result<i64, DomainError>;
    fn claim_login_token(&self, token: &[u8]) -> Result<Option<String>, DomainError>;
    fn discard_login_token(&self, token: &[u8]) -> Result<(), DomainError>;

    // Chats and channels
    fn dialogs(&self, actor: Option<i64>) -> Result<Vec<FakeChat>, DomainError>;
    fn chat(&self, chat_id: i64, actor: Option<i64>) -> Result<FakeChat, DomainError>;
    fn read_chat(&self, chat_id: i64, actor: Option<i64>) -> Result<(FakeChat, Vec<FakeMessage>), DomainError>;
    fn message(&self, chat_id: i64, message_id: i64, actor: Option<i64>) -> Result<Option<FakeMessage>, DomainError>;
    fn last_message_id(&self, chat_id: i64, actor: Option<i64>) -> Result<i64, DomainError>;
    fn create_channel(
        &self,
        title: &str,
        about: &str,
        creator: bool,
        actor: Option<i64>,
    ) -> Result<FakeChat, DomainError>;
    fn update_chat(
        &self,
        chat_id: i64,
        muted: Option<bool>,
        archived: Option<bool>,
        actor: Option<i64>,
    ) -> Result<FakeChat, DomainError>;
    fn add_to_folder(&self, title: &str, chat_ids: &[i64], actor: Option<i64>) -> Result<(), DomainError>;
    fn folders(&self, actor: Option<i64>) -> Result<BTreeMap<String, Vec<i64>>, DomainError>;
    fn post_message(
        &self,
        chat_id: i64,
        options: &PostMessageOptions,
        actor: Option<i64>,
    ) -> Result<FakeMessage, DomainError>;
    fn edit_message(
        &self,
        chat_id: i64,
        message_id: i64,
        text: Option<&str>,
        document: Option<&DocumentUpload>,
        actor: Option<i64>,
    ) -> Result<FakeMessage, DomainError>;
    fn delete_messages(&self, chat_id: i64, message_ids: &[i64], actor: Option<i64>) -> Result<i64, DomainError>;
    fn pin_message(&self, chat_id: i64, message_id: Option<i64>, actor: Option<i64>) -> Result<(), DomainError>;
    fn set_reaction(&self, chat_id: i64, message_id: i64, emoji: &str, actor: Option<i64>) -> Result<(), DomainError>;

    // Membership
    fn participants(&self, chat_id: i64, actor: Option<i64>) -> Result<Vec<FakeParticipant>, DomainError>;
    fn invite_to_channel(&self, chat_id: i64, user_ids: &[i64], actor: Option<i64>) -> Result<FakeChat, DomainError>;
    fn edit_admin(
        &self,
        chat_id: i64,
        user_id: i64,
        rights: Option<&FakeAdminRights>,
        actor: Option<i64>,
    ) -> Result<FakeParticipant, DomainError>;
    fn edit_banned(
        &self,
        chat_id: i64,
        user_id: i64,
        view_messages: bool,
        until: Option<DateTime<Utc>>,
        actor: Option<i64>,
    ) -> Result<(), DomainError>;
    fn leave_channel(&self, chat_id: i64, actor: Option<i64>) -> Result<(), DomainError>;
    fn delete_channel(&self, chat_id: i64, actor: Option<i64>) -> Result<(), DomainError>;
    fn export_chat_invite(
        &self,
        chat_id: i64,
        options: &ExportInviteOptions,
        actor: Option<i64>,
    ) -> Result<FakeInvite, DomainError>;
    fn revoke_chat_invite(
        &self,
        chat_id: i64,
        invite_hash: &str,
        actor: Option<i64>,
    ) -> Result<FakeInvite, DomainError>;
    fn chat_invites(&self, chat_id: i64, revoked: bool, actor: Option<i64>) -> Result<Vec<FakeInvite>, DomainError>;
    fn check_chat_invite(&self, invite_hash: &str, actor: Option<i64>) -> Result<FakeInviteCheck, DomainError>;
    fn import_chat_invite(&self, invite_hash: &str, actor: Option<i64>) -> Result<FakeChat, DomainError>;
    fn invite_importers(
        &self,
        chat_id: i64,
        requested: bool,
        invite_hash: Option<&str>,
        actor: Option<i64>,
    ) -> Result<Vec<FakeInviteImporter>, DomainError>;
    fn join_requests(
        &self,
        chat_id: i64,
        invite_hash: Option<&str>,
        actor: Option<i64>,
    ) -> Result<Vec<FakeInviteImporter>, DomainError> {
        self.invite_importers(chat_id, true, invite_hash, actor)
    }
    fn hide_join_request(
        &self,
        chat_id: i64,
        user_id: i64,
        approved: bool,
        actor: Option<i64>,
    ) -> Result<(), DomainError>;

    // Fault injection (tests and manual UI checks)
    fn inject_fault(&self, kind: &str, seconds: f64) -> Result<(), DomainError>;
    fn clear_fault(&self) -> Result<(), DomainError>;
    fn active_fault(&self) -> Result<Option<(String, f64)>, DomainError>;
}

pub struct FakeTelegramCloud {
    pub root: PathBuf,
    clock: Clock,
    lock: FileLock,
    ready: AtomicBool,
    seeding: Mutex<Option<ThreadId>>,
}

impl std::fmt::Debug for FakeTelegramCloud {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FakeTelegramCloud")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl FakeTelegramCloud {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self::with_clock(root, system_clock())
    }

    pub fn with_clock(root: impl Into<PathBuf>, clock: Clock) -> Self {
        let root = root.into();
        Self {
            lock: FileLock::new(root.join(".lock")),
            root,
            clock,
            ready: AtomicBool::new(false),
            seeding: Mutex::new(None),
        }
    }

    // Infrastructure

    pub fn now(&self) -> DateTime<Utc> {
        datetime_from_seconds((self.clock)())
    }

    pub(crate) fn clock_seconds(&self) -> f64 {
        (self.clock)()
    }

    pub fn locked(&self) -> Result<CloudLock<'_>, DomainError> {
        self.ensure_ready()?;
        Ok(CloudLock::new(self.lock.hold().map_err(io_error)?))
    }

    fn is_seeding(&self) -> bool {
        *self.seeding.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) == Some(thread::current().id())
    }

    fn set_seeding(&self, active: bool) {
        *self.seeding.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
            if active { Some(thread::current().id()) } else { None };
    }

    /// Seed a new directory, or persist the upgrade of one written by the single-account simulator.
    pub fn ensure_ready(&self) -> Result<(), DomainError> {
        if self.ready.load(Ordering::Acquire) || self.is_seeding() {
            return Ok(());
        }
        {
            let _hold = self.lock.hold().map_err(io_error)?;
            let state = store::read_json(&self.cloud_path()).map_err(io_error)?;
            self.set_seeding(true);
            let result = match state {
                None => self.seed(),
                Some(mut state) => {
                    if people::upgrade_state(&mut state) {
                        people::SEEDED_PEOPLE
                            .iter()
                            .try_for_each(|person| self.ensure_saved_chat(person.user_id, None))
                            .and_then(|()| self.write_cloud(&state))
                    } else {
                        Ok(())
                    }
                }
            };
            self.set_seeding(false);
            result?;
        }
        self.ready.store(true, Ordering::Release);
        Ok(())
    }

    pub fn chat_log_path(&self, chat_id: i64, actor: Option<i64>) -> PathBuf {
        self.chat_dir(chat_id, actor_of(actor)).join("chat.json")
    }

    /// Changes whenever the chat changes, join requests included (cheap activity check; works remotely too).
    pub fn chat_signature(&self, chat_id: i64, actor: Option<i64>) -> Result<Option<(i64, i64, i64)>, DomainError> {
        store::stat_signature(&self.chat_log_path(chat_id, actor)).map_err(io_error)
    }

    pub fn document_path(&self, chat_id: i64, message_id: i64, actor: Option<i64>) -> Result<PathBuf, DomainError> {
        let viewer = actor_of(actor);
        let message = self.message(chat_id, message_id, Some(viewer))?;
        if !message.is_some_and(|item| item.media.is_some()) {
            return Err(missing_remote());
        }
        let path = self.document_file(chat_id, message_id, viewer);
        if !path.is_file() {
            return Err(missing_remote());
        }
        Ok(path)
    }

    // Accounts

    pub fn user(&self) -> TelegramAccount {
        FAKE_USER.clone()
    }

    pub fn people(&self) -> Result<Vec<FakePerson>, DomainError> {
        let state = self.read_cloud()?;
        Ok(accounts(&state)
            .map(|accounts| {
                accounts
                    .iter()
                    .filter_map(|(key, value)| {
                        value
                            .as_object()
                            .map(|record| people::person_from_json(key.parse().unwrap_or(0), record))
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    pub fn person(&self, user_id: i64) -> Result<FakePerson, DomainError> {
        let state = self.read_cloud()?;
        match accounts(&state)
            .and_then(|accounts| accounts.get(&user_id.to_string()))
            .and_then(Value::as_object)
        {
            Some(record) => Ok(people::person_from_json(user_id, record)),
            None => Err(unknown_account(&user_id.to_string())),
        }
    }

    pub fn account(&self, user_id: Option<i64>) -> Result<TelegramAccount, DomainError> {
        Ok(people::account_of(&self.person(actor_of(user_id))?))
    }

    /// A user id from an id, a short name (`ana`, `carlos`, `beto`, `dani`) or a username; empty: default.
    pub fn resolve_account(&self, reference: Option<&str>) -> Result<i64, DomainError> {
        let text = reference.unwrap_or("").trim();
        if text.is_empty() {
            return Ok(DEFAULT_USER_ID);
        }
        let state = self.read_cloud()?;
        let Some(records) = accounts(&state) else {
            return Err(unknown_account(text));
        };
        let unsigned = text.trim_start_matches('-');
        if !unsigned.is_empty() && unsigned.chars().all(|item| item.is_ascii_digit()) && records.contains_key(text) {
            return text.parse().map_err(|_| unknown_account(text));
        }
        let needle = people::normalize_short(text);
        let needle = needle.trim_start_matches('@');
        for (key, record) in records {
            let short = people::normalize_short(&chatstate::json_str(record.get("short")));
            let username = people::normalize_short(&chatstate::json_str(record.get("username")));
            if needle == short || needle == username {
                return key.parse().map_err(|_| unknown_account(text));
            }
        }
        Err(unknown_account(text))
    }

    pub fn account_for_phone(&self, phone: &str) -> Result<Option<i64>, DomainError> {
        let digits = people::digits_of(phone);
        if digits.is_empty() {
            return Ok(None);
        }
        let state = self.read_cloud()?;
        for (key, record) in accounts(&state).into_iter().flatten() {
            if people::digits_of(&chatstate::json_str(record.get("phone"))) == digits {
                return Ok(key.parse().ok());
            }
        }
        Ok(None)
    }

    /// Another person (idempotent by `short`): a Saved Messages chat and a phone that approves its QR logins.
    pub fn add_account(&self, short: &str, options: &AddAccountOptions) -> Result<FakePerson, DomainError> {
        let key = people::normalize_short(short);
        let stripped: String = key.chars().filter(|item| *item != '-' && *item != '_').collect();
        if stripped.is_empty() || !stripped.chars().all(char::is_alphanumeric) {
            return Err(validation_failed(
                "Fake account names are short words",
                details(&[("account", Value::from(short))]),
            ));
        }
        let _lock = self.locked()?;
        let mut state = self.read_cloud()?;
        for (user_id, record) in accounts(&state).into_iter().flatten() {
            if let Some(record) = record.as_object()
                && people::normalize_short(&chatstate::json_str(record.get("short"))) == key
            {
                return Ok(people::person_from_json(user_id.parse().unwrap_or(0), record));
            }
        }
        let user_id = people::next_user_id(&mut state);
        let person = FakePerson {
            user_id,
            short: key.clone(),
            name: options
                .name
                .clone()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| capitalize(&key)),
            username: options
                .username
                .clone()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| key.clone()),
            phone: options
                .phone
                .clone()
                .filter(|phone| !phone.is_empty())
                .unwrap_or_else(|| format!("+57301{:07}", user_id.rem_euclid(10_000_000))),
            contacts: options.contacts.clone(),
            photo: options.photo,
        };
        object_mut(&mut state, "accounts").insert(user_id.to_string(), Value::Object(people::person_json(&person)));
        array_mut(&mut state, "authorizations").push(Value::Object(people::phone_authorization(user_id)));
        self.ensure_saved_chat(user_id, Some(&person.name))?;
        self.write_cloud(&state)?;
        Ok(person)
    }

    /// `contact_id` becomes one of `user_id`'s contacts (one way, like Telegram).
    pub fn add_contact(&self, user_id: i64, contact_id: i64) -> Result<(), DomainError> {
        let _lock = self.locked()?;
        let mut state = self.read_cloud()?;
        self.person(contact_id)?;
        let record = match object_mut(&mut state, "accounts").get_mut(&user_id.to_string()) {
            Some(Value::Object(record)) => record,
            _ => return Err(unknown_account(&user_id.to_string())),
        };
        let contacts = array_mut(record, "contacts");
        if !contacts.iter().any(|item| json_int(item) == contact_id) {
            contacts.push(Value::from(contact_id));
            self.write_cloud(&state)?;
        }
        Ok(())
    }

    /// A small JPEG for accounts with a photo, None otherwise.
    pub fn profile_photo(&self, user_id: Option<i64>) -> Result<Option<Vec<u8>>, DomainError> {
        let person = self.person(actor_of(user_id))?;
        if !person.photo {
            return Ok(None);
        }
        let shift = (person.user_id - DEFAULT_USER_ID).rem_euclid(AVATAR_COLORS.len() as i64) as usize;
        let mut colors = AVATAR_COLORS[shift..].to_vec();
        colors.extend_from_slice(&AVATAR_COLORS[..shift]);
        media::jpeg_bytes(96, 96, &colors)
            .map(Some)
            .map_err(|message| validation_failed(&message, Map::new()))
    }

    // Authorizations

    /// The sessions of one account (default: the default account).
    pub fn authorizations(&self, user_id: Option<i64>) -> Result<Vec<FakeAuthorization>, DomainError> {
        let owner = actor_of(user_id);
        let state = self.read_cloud()?;
        Ok(array(&state, "authorizations")
            .iter()
            .filter_map(Value::as_object)
            .filter(|item| record_user(item) == owner)
            .map(authorization_from_json)
            .collect())
    }

    pub fn authorization(&self, authorization_id: &str) -> Result<Option<FakeAuthorization>, DomainError> {
        let state = self.read_cloud()?;
        Ok(array(&state, "authorizations")
            .iter()
            .filter_map(Value::as_object)
            .find(|item| item.get("id").and_then(Value::as_str) == Some(authorization_id))
            .map(authorization_from_json))
    }

    /// A new session of `user_id`, or of the account `options.account` names.
    pub fn create_authorization(
        &self,
        options: &FakeTelegramOptions,
        user_id: Option<i64>,
    ) -> Result<FakeAuthorization, DomainError> {
        let owner = match user_id {
            Some(user_id) => user_id,
            None => self.resolve_account(Some(&options.account))?,
        };
        let _lock = self.locked()?;
        let mut state = self.read_cloud()?;
        self.person(owner)?;
        let record = self.new_authorization(&mut state, options, owner);
        self.write_cloud(&state)?;
        Ok(authorization_from_json(&record))
    }

    /// By id, or by hash; with `user_id` only that account's sessions match.
    pub fn remove_authorization(
        &self,
        authorization_id: Option<&str>,
        authorization_hash: Option<i64>,
        user_id: Option<i64>,
    ) -> Result<Option<FakeAuthorization>, DomainError> {
        let _lock = self.locked()?;
        let mut state = self.read_cloud()?;
        let records = array_mut(&mut state, "authorizations");
        let position = records.iter().position(|item| {
            let Some(item) = item.as_object() else { return false };
            if user_id.is_some_and(|owner| record_user(item) != owner) {
                return false;
            }
            let id_matches = authorization_id.is_some() && item.get("id").and_then(Value::as_str) == authorization_id;
            let hash_matches =
                authorization_hash.is_some_and(|hash| hash != 0 && item.get("hash").map(json_int) == Some(hash));
            id_matches || hash_matches
        });
        let Some(index) = position else { return Ok(None) };
        let removed = records.remove(index);
        self.write_cloud(&state)?;
        Ok(removed.as_object().map(authorization_from_json))
    }

    pub fn touch_authorization(&self, authorization_id: &str) -> Result<(), DomainError> {
        let _lock = self.locked()?;
        let mut state = self.read_cloud()?;
        let now = isoformat(&self.now());
        let mut touched = false;
        for item in array_mut(&mut state, "authorizations").iter_mut() {
            if let Value::Object(record) = item
                && record.get("id").and_then(Value::as_str) == Some(authorization_id)
            {
                record.insert("last_active_at".to_owned(), Value::from(now.clone()));
                touched = true;
                break;
            }
        }
        if touched {
            self.write_cloud(&state)?;
        }
        Ok(())
    }

    /// A QR token; the phone of `options.account` is the one that approves it automatically.
    pub fn issue_login_token(&self, options: &FakeTelegramOptions) -> Result<FakeLoginToken, DomainError> {
        let _lock = self.locked()?;
        let mut state = self.read_cloud()?;
        let requested = self.resolve_account(Some(&options.account))?;
        let now = self.now();
        let tokens = object_mut(&mut state, "login_tokens");
        let grace = Duration::minutes(LOGIN_TOKEN_GRACE_MINUTES);
        let stale: Vec<String> = tokens
            .iter()
            .filter(|(_, item)| chatstate::date_of(item.get("expires_at")) + grace < now)
            .map(|(key, _)| key.clone())
            .collect();
        for key in stale {
            tokens.remove(&key);
        }
        let mut token = vec![0_u8; 32];
        rand::fill(&mut token[..]);
        let mut record = Map::new();
        record.insert("created_at".to_owned(), Value::from(isoformat(&now)));
        record.insert(
            "expires_at".to_owned(),
            Value::from(isoformat(&(now + seconds(options.qr_ttl_seconds)))),
        );
        record.insert("approved_authorization_id".to_owned(), Value::Null);
        record.insert("device_model".to_owned(), Value::from(options.device_model.clone()));
        record.insert("platform".to_owned(), Value::from(options.platform.clone()));
        record.insert("app_name".to_owned(), Value::from(options.app_name.clone()));
        record.insert("user_id".to_owned(), Value::from(requested));
        let issued = login_token_from_json(&token, &record);
        tokens.insert(encode_token(&token), Value::Object(record));
        self.write_cloud(&state)?;
        Ok(issued)
    }

    pub fn login_token(&self, token: &[u8]) -> Result<Option<FakeLoginToken>, DomainError> {
        let state = self.read_cloud()?;
        Ok(chatstate::object(&state, "login_tokens")
            .and_then(|tokens| tokens.get(&encode_token(token)))
            .and_then(Value::as_object)
            .map(|record| login_token_from_json(token, record)))
    }

    /// `auth.acceptLoginToken`: the new authorization belongs to the approving session's account.
    pub fn approve_login_token(&self, token: &[u8], approver_id: &str) -> Result<FakeAuthorization, DomainError> {
        let _lock = self.locked()?;
        let mut state = self.read_cloud()?;
        let key = encode_token(token);
        let record = chatstate::object(&state, "login_tokens")
            .and_then(|tokens| tokens.get(&key))
            .cloned();
        let Some(approver) = approver_account(&state, approver_id) else {
            return Err(account_error(
                "telegram_not_authorized",
                "This device is not signed in to Telegram",
                Map::new(),
            ));
        };
        let Some(Value::Object(record)) = record else {
            return Err(login_token_error("invalid"));
        };
        if json_opt_str(record.get("approved_authorization_id")).is_some() {
            return Err(login_token_error("already_accepted"));
        }
        if chatstate::date_of(record.get("expires_at")) <= self.now() {
            return Err(login_token_error("expired"));
        }
        let options = FakeTelegramOptions {
            device_model: chatstate::json_str(record.get("device_model")),
            platform: chatstate::json_str(record.get("platform")),
            app_name: chatstate::json_str(record.get("app_name")),
            ..FakeTelegramOptions::default()
        };
        let authorization = self.new_authorization(&mut state, &options, approver);
        if let Some(Value::Object(stored)) = object_mut(&mut state, "login_tokens").get_mut(&key) {
            stored.insert(
                "approved_authorization_id".to_owned(),
                authorization.get("id").cloned().unwrap_or(Value::Null),
            );
        }
        self.write_cloud(&state)?;
        Ok(authorization_from_json(&authorization))
    }

    /// What each account's phone does when scanning every QR currently shown for it (dev route).
    pub fn approve_pending_logins(&self) -> Result<i64, DomainError> {
        let _lock = self.locked()?;
        let now = self.now();
        let state = self.read_cloud()?;
        let pending: Vec<(String, i64)> = chatstate::object(&state, "login_tokens")
            .into_iter()
            .flatten()
            .filter_map(|(token, record)| record.as_object().map(|record| (token, record)))
            .filter(|(_, record)| {
                json_opt_str(record.get("approved_authorization_id")).is_none()
                    && chatstate::date_of(record.get("expires_at")) > now
            })
            .map(|(token, record)| {
                (
                    token.clone(),
                    chatstate::json_opt_int(record.get("user_id")).unwrap_or(DEFAULT_USER_ID),
                )
            })
            .collect();
        for (token, user_id) in &pending {
            let raw = decode_token(token).ok_or_else(|| login_token_error("invalid"))?;
            self.approve_login_token(&raw, &phone_authorization_id(*user_id))?;
        }
        Ok(pending.len() as i64)
    }

    /// Consume an approved token and return the authorization it created.
    pub fn claim_login_token(&self, token: &[u8]) -> Result<Option<String>, DomainError> {
        let _lock = self.locked()?;
        let mut state = self.read_cloud()?;
        let key = encode_token(token);
        let tokens = object_mut(&mut state, "login_tokens");
        let approved = tokens
            .get(&key)
            .and_then(|record| json_opt_str(record.get("approved_authorization_id")));
        let Some(approved) = approved else { return Ok(None) };
        tokens.remove(&key);
        self.write_cloud(&state)?;
        Ok(Some(approved))
    }

    pub fn discard_login_token(&self, token: &[u8]) -> Result<(), DomainError> {
        let _lock = self.locked()?;
        let mut state = self.read_cloud()?;
        if object_mut(&mut state, "login_tokens")
            .remove(&encode_token(token))
            .is_some()
        {
            self.write_cloud(&state)?;
        }
        Ok(())
    }

    // Chats and channels

    /// The chats `actor` is in: its own private chats, and groups and channels it is a member of.
    pub fn dialogs(&self, actor: Option<i64>) -> Result<Vec<FakeChat>, DomainError> {
        let viewer = actor_of(actor);
        self.ensure_ready()?;
        let chats_dir = self.root.join("chats");
        let mut names: Vec<String> = match fs::read_dir(&chats_dir) {
            Ok(entries) => entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect(),
            Err(_) => Vec::new(),
        };
        names.sort();
        let mut result = Vec::new();
        for name in names {
            if !name.starts_with('-') && !own_private_dir(&name, viewer) {
                continue;
            }
            let Some(payload) = load(&chats_dir.join(&name).join("chat.json"))? else {
                continue;
            };
            if chatstate::is_deleted(&payload) || chatstate::member(&payload, viewer).is_none() {
                continue;
            }
            result.push(chatstate::chat_view(&payload, viewer));
        }
        Ok(result)
    }

    pub fn chat(&self, chat_id: i64, actor: Option<i64>) -> Result<FakeChat, DomainError> {
        Ok(self.read_chat(chat_id, actor)?.0)
    }

    /// One consistent snapshot of a chat and its messages in ascending id order.
    pub fn read_chat(&self, chat_id: i64, actor: Option<i64>) -> Result<(FakeChat, Vec<FakeMessage>), DomainError> {
        let viewer = actor_of(actor);
        let payload = self.visible_payload(chat_id, viewer)?;
        let messages = array(&payload, "messages")
            .iter()
            .filter_map(Value::as_object)
            .map(chatstate::message_view)
            .collect();
        Ok((chatstate::chat_view(&payload, viewer), messages))
    }

    pub fn message(
        &self,
        chat_id: i64,
        message_id: i64,
        actor: Option<i64>,
    ) -> Result<Option<FakeMessage>, DomainError> {
        Ok(self
            .read_chat(chat_id, actor)?
            .1
            .into_iter()
            .find(|item| item.id == message_id))
    }

    pub fn last_message_id(&self, chat_id: i64, actor: Option<i64>) -> Result<i64, DomainError> {
        Ok(self.chat(chat_id, actor)?.last_message_id)
    }

    /// A broadcast channel `actor` creates; with `creator=false` someone else's channel `actor` follows.
    pub fn create_channel(
        &self,
        title: &str,
        about: &str,
        creator: bool,
        actor: Option<i64>,
    ) -> Result<FakeChat, DomainError> {
        let viewer = actor_of(actor);
        let _lock = self.locked()?;
        let mut state = self.read_cloud()?;
        let sequence = state.get("next_channel_seq").map(json_int).unwrap_or(1);
        state.insert("next_channel_seq".to_owned(), Value::from(sequence + 1));
        let chat_id = -(CHANNEL_ID_BASE + sequence);
        let owner = if creator { viewer } else { people::EXTERNAL_CREATOR_ID };
        let others: Vec<(i64, ChatRole)> = if creator {
            Vec::new()
        } else {
            vec![(viewer, ChatRole::Subscriber)]
        };
        self.write_chat(&chatstate::new_chat(
            chat_id,
            TelegramChatKind::Channel,
            title,
            about,
            owner,
            &others,
            Some(self.now()),
        ))?;
        self.write_cloud(&state)?;
        self.chat(chat_id, Some(viewer))
    }

    /// Mute or archive the chat for `actor` only.
    pub fn update_chat(
        &self,
        chat_id: i64,
        muted: Option<bool>,
        archived: Option<bool>,
        actor: Option<i64>,
    ) -> Result<FakeChat, DomainError> {
        let viewer = actor_of(actor);
        let _lock = self.locked()?;
        let mut payload = self.visible_payload(chat_id, viewer)?;
        let views = object_mut(&mut payload, "views");
        let view = views.entry(viewer.to_string()).or_insert_with(|| {
            let mut fresh = Map::new();
            fresh.insert("muted".to_owned(), Value::Bool(false));
            fresh.insert("archived".to_owned(), Value::Bool(false));
            Value::Object(fresh)
        });
        if let Value::Object(view) = view {
            if let Some(muted) = muted {
                view.insert("muted".to_owned(), Value::Bool(muted));
            }
            if let Some(archived) = archived {
                view.insert("archived".to_owned(), Value::Bool(archived));
            }
        }
        self.write_chat(&payload)?;
        Ok(chatstate::chat_view(&payload, viewer))
    }

    pub fn add_to_folder(&self, title: &str, chat_ids: &[i64], actor: Option<i64>) -> Result<(), DomainError> {
        let viewer = actor_of(actor);
        let _lock = self.locked()?;
        let mut state = self.read_cloud()?;
        let record = account_record(&mut state, viewer)?;
        let members = array_mut(object_mut(record, "folders"), title);
        for chat_id in chat_ids {
            if !members.iter().any(|item| json_int(item) == *chat_id) {
                members.push(Value::from(*chat_id));
            }
        }
        self.write_cloud(&state)
    }

    pub fn folders(&self, actor: Option<i64>) -> Result<BTreeMap<String, Vec<i64>>, DomainError> {
        let mut state = self.read_cloud()?;
        let record = account_record(&mut state, actor_of(actor))?;
        Ok(object_mut(record, "folders")
            .iter()
            .map(|(title, ids)| {
                (
                    title.clone(),
                    ids.as_array()
                        .map(|ids| ids.iter().map(json_int).collect())
                        .unwrap_or_default(),
                )
            })
            .collect())
    }

    /// Broadcast channels accept posts from the creator and admins with `post`; pinning also needs `edit`.
    pub fn post_message(
        &self,
        chat_id: i64,
        options: &PostMessageOptions,
        actor: Option<i64>,
    ) -> Result<FakeMessage, DomainError> {
        let viewer = actor_of(actor);
        let pin = options.pin;
        let check = move |payload: &Payload| -> Result<(), DomainError> {
            chatstate::require_post(payload, viewer)?;
            if pin && !chatstate::can_pin(payload, viewer) {
                return Err(telegram_error(CHAT_ADMIN_REQUIRED));
            }
            Ok(())
        };
        self.insert_message(
            chat_id,
            viewer,
            viewer,
            options.text.as_deref(),
            options.document.as_ref(),
            pin,
            options.date,
            Some(&check),
        )
    }

    /// Replace a message's text and/or document: its author, or a channel admin with `edit`.
    ///
    /// Bento never edits Sync messages; tests use this to play a removed device that still has a session.
    pub fn edit_message(
        &self,
        chat_id: i64,
        message_id: i64,
        text: Option<&str>,
        document: Option<&DocumentUpload>,
        actor: Option<i64>,
    ) -> Result<FakeMessage, DomainError> {
        let viewer = actor_of(actor);
        check_length(text, document.is_some())?;
        let staged = match document {
            Some(document) => Some(self.stage(document)?),
            None => None,
        };
        let _lock = self.locked()?;
        let mut payload = self.visible_payload(chat_id, viewer)?;
        let snapshot = payload.clone();
        let messages = array_mut(&mut payload, "messages");
        let Some(Value::Object(record)) = messages
            .iter_mut()
            .find(|item| item.get("id").map(json_int) == Some(message_id))
        else {
            return Err(missing_remote());
        };
        if !chatstate::can_edit_message(&snapshot, viewer, record) {
            return Err(telegram_error(MESSAGE_AUTHOR_REQUIRED));
        }
        if let Some(text) = text {
            record.insert("text".to_owned(), Value::from(text));
        }
        if let (Some(document), Some(staged)) = (document, &staged) {
            record.insert("media".to_owned(), media_record(document, staged.path())?);
            store::replace(staged.path(), &self.document_file(chat_id, message_id, viewer)).map_err(io_error)?;
        }
        record.insert("edit_date".to_owned(), Value::from(isoformat(&self.now())));
        let edited = chatstate::message_view(record);
        self.write_chat(&payload)?;
        Ok(edited)
    }

    /// All or nothing: one message `actor` may not delete fails the call with `MESSAGE_DELETE_FORBIDDEN`.
    pub fn delete_messages(&self, chat_id: i64, message_ids: &[i64], actor: Option<i64>) -> Result<i64, DomainError> {
        let viewer = actor_of(actor);
        let removed: Vec<i64> = {
            let _lock = self.locked()?;
            let mut payload = self.visible_payload(chat_id, viewer)?;
            let targeted = |item: &Value| item.get("id").map(json_int).is_some_and(|id| message_ids.contains(&id));
            let removed: Vec<Map<String, Value>> = array(&payload, "messages")
                .iter()
                .filter(|item| targeted(item))
                .filter_map(|item| item.as_object().cloned())
                .collect();
            if removed.is_empty() {
                return Ok(0);
            }
            if !removed
                .iter()
                .all(|item| chatstate::can_delete_message(&payload, viewer, item))
            {
                return Err(telegram_error(MESSAGE_DELETE_FORBIDDEN));
            }
            array_mut(&mut payload, "messages").retain(|item| !targeted(item));
            if chatstate::json_opt_int(payload.get("pinned_message_id")).is_some_and(|id| message_ids.contains(&id)) {
                payload.insert("pinned_message_id".to_owned(), Value::Null);
            }
            self.write_chat(&payload)?;
            removed
                .iter()
                .map(|item| item.get("id").map(json_int).unwrap_or(0))
                .collect()
        };
        for message_id in &removed {
            let _ = fs::remove_file(self.document_file(chat_id, *message_id, viewer));
        }
        Ok(removed.len() as i64)
    }

    /// Pin (or with None unpin); broadcast channels need the creator or `edit`.
    pub fn pin_message(&self, chat_id: i64, message_id: Option<i64>, actor: Option<i64>) -> Result<(), DomainError> {
        let viewer = actor_of(actor);
        let _lock = self.locked()?;
        let mut payload = self.visible_payload(chat_id, viewer)?;
        if !chatstate::can_pin(&payload, viewer) {
            return Err(telegram_error(CHAT_ADMIN_REQUIRED));
        }
        if let Some(message_id) = message_id
            && !array(&payload, "messages")
                .iter()
                .any(|item| item.get("id").map(json_int) == Some(message_id))
        {
            return Err(missing_remote());
        }
        payload.insert(
            "pinned_message_id".to_owned(),
            message_id.map(Value::from).unwrap_or(Value::Null),
        );
        self.write_chat(&payload)
    }

    /// `actor`'s reaction (one per account; an empty emoji removes it). Subscribers may react.
    pub fn set_reaction(
        &self,
        chat_id: i64,
        message_id: i64,
        emoji: &str,
        actor: Option<i64>,
    ) -> Result<(), DomainError> {
        let viewer = actor_of(actor);
        let _lock = self.locked()?;
        let mut payload = self.visible_payload(chat_id, viewer)?;
        let mut found = false;
        for item in array_mut(&mut payload, "messages").iter_mut() {
            if let Value::Object(record) = item
                && record.get("id").map(json_int) == Some(message_id)
            {
                let reactions = object_mut(record, "reactions");
                reactions.remove(&viewer.to_string());
                if !emoji.is_empty() {
                    reactions.insert(viewer.to_string(), Value::from(emoji));
                }
                found = true;
                break;
            }
        }
        if !found {
            return Err(missing_remote());
        }
        self.write_chat(&payload)
    }

    // Fault injection (tests and manual UI checks)

    /// Make every authorized call of every instance fail for `seconds`.
    ///
    /// `flood_wait` raises `telegram_flood_wait` with the remaining seconds; `network` raises
    /// `telegram_network`, like an unreachable Telegram.
    pub fn inject_fault(&self, kind: &str, seconds: f64) -> Result<(), DomainError> {
        if !FAULT_KINDS.contains(&kind) {
            return Err(validation_failed(
                "Unknown fault kind",
                details(&[("kind", Value::from(kind))]),
            ));
        }
        self.ensure_ready()?;
        let mut payload = Map::new();
        payload.insert("kind".to_owned(), Value::from(kind));
        payload.insert("until".to_owned(), Value::from(self.clock_seconds() + seconds.max(0.0)));
        store::write_json(&self.faults_path(), &payload).map_err(io_error)
    }

    pub fn clear_fault(&self) -> Result<(), DomainError> {
        match fs::remove_file(self.faults_path()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error(error)),
        }
    }

    /// `(kind, remaining_seconds)` while an injected fault lasts.
    pub fn active_fault(&self) -> Result<Option<(String, f64)>, DomainError> {
        let Some(payload) = store::read_json(&self.faults_path()).map_err(io_error)? else {
            return Ok(None);
        };
        let until = payload.get("until").and_then(Value::as_f64).unwrap_or(0.0);
        let remaining = until - self.clock_seconds();
        let kind = chatstate::json_str(payload.get("kind"));
        Ok(if remaining > 0.0 && FAULT_KINDS.contains(&kind.as_str()) {
            Some((kind, remaining))
        } else {
            None
        })
    }

    // Internals

    fn cloud_path(&self) -> PathBuf {
        self.root.join("cloud.json")
    }

    fn faults_path(&self) -> PathBuf {
        self.root.join("faults.json")
    }

    pub(crate) fn chat_dir(&self, chat_id: i64, viewer: i64) -> PathBuf {
        if chat_id < 0 || viewer == DEFAULT_USER_ID {
            self.root.join("chats").join(chat_id.to_string())
        } else {
            self.root.join("chats").join(format!("u{viewer}_{chat_id}"))
        }
    }

    fn document_file(&self, chat_id: i64, message_id: i64, viewer: i64) -> PathBuf {
        self.chat_dir(chat_id, viewer)
            .join("docs")
            .join(format!("{message_id}.bin"))
    }

    pub(crate) fn read_cloud(&self) -> Result<Map<String, Value>, DomainError> {
        self.ensure_ready()?;
        let mut state = store::read_json(&self.cloud_path())
            .map_err(io_error)?
            .ok_or_else(missing_remote)?;
        people::upgrade_state(&mut state);
        Ok(state)
    }

    pub(crate) fn write_cloud(&self, state: &Map<String, Value>) -> Result<(), DomainError> {
        store::write_json(&self.cloud_path(), state).map_err(io_error)
    }

    pub(crate) fn read_chat_payload(&self, chat_id: i64, viewer: i64) -> Result<Option<Payload>, DomainError> {
        self.ensure_ready()?;
        load(&self.chat_dir(chat_id, viewer).join("chat.json"))
    }

    pub(crate) fn visible_payload(&self, chat_id: i64, viewer: i64) -> Result<Payload, DomainError> {
        chatstate::require_visible(self.read_chat_payload(chat_id, viewer)?, viewer)
    }

    pub(crate) fn write_chat(&self, payload: &Payload) -> Result<(), DomainError> {
        let owner = chatstate::json_opt_int(payload.get("owner_id"))
            .filter(|owner| *owner != 0)
            .unwrap_or(DEFAULT_USER_ID);
        let chat_id = payload.get("id").map(json_int).unwrap_or(0);
        store::write_json(&self.chat_dir(chat_id, owner).join("chat.json"), payload).map_err(io_error)
    }

    pub(crate) fn remove_documents(&self, chat_id: i64) {
        let _ = fs::remove_dir_all(self.chat_dir(chat_id, DEFAULT_USER_ID).join("docs"));
    }

    fn stage(&self, document: &DocumentUpload) -> Result<TempFile, DomainError> {
        let staged = TempFile(store::temp_path(&self.root.join("staging"), ".upload").map_err(io_error)?);
        match &document.source {
            DocumentSource::Bytes(data) => fs::write(staged.path(), data).map_err(io_error)?,
            DocumentSource::Path(source) => store::copy_file(source, staged.path()).map_err(io_error)?,
        }
        let size = fs::metadata(staged.path()).map_err(io_error)?.len();
        if size > MAX_DOCUMENT_BYTES {
            return Err(validation_failed(
                "Telegram documents are limited to 2000 MiB",
                Map::new(),
            ));
        }
        Ok(staged)
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_message(
        &self,
        chat_id: i64,
        viewer: i64,
        from_id: i64,
        text: Option<&str>,
        document: Option<&DocumentUpload>,
        pin: bool,
        date: Option<DateTime<Utc>>,
        check: Option<&dyn Fn(&Payload) -> Result<(), DomainError>>,
    ) -> Result<FakeMessage, DomainError> {
        check_length(text, document.is_some())?;
        if text.is_none() && document.is_none() {
            return Err(validation_failed(
                "Telegram messages need text or a document",
                Map::new(),
            ));
        }
        let staged = match document {
            Some(document) => Some(self.stage(document)?),
            None => None,
        };
        let _lock = self.locked()?;
        let mut payload = match check {
            Some(check) => {
                let payload = self.visible_payload(chat_id, viewer)?;
                check(&payload)?;
                payload
            }
            None => self
                .read_chat_payload(chat_id, viewer)?
                .filter(|payload| !payload.is_empty())
                .ok_or_else(missing_remote)?,
        };
        let message_id = payload.get("next_message_id").map(json_int).unwrap_or(1);
        payload.insert("next_message_id".to_owned(), Value::from(message_id + 1));
        let mut record = Map::new();
        record.insert("id".to_owned(), Value::from(message_id));
        record.insert(
            "date".to_owned(),
            Value::from(isoformat(&date.unwrap_or_else(|| self.now()))),
        );
        record.insert("text".to_owned(), text.map(Value::from).unwrap_or(Value::Null));
        record.insert("media".to_owned(), Value::Null);
        record.insert("from_id".to_owned(), Value::from(from_id));
        record.insert("reactions".to_owned(), Value::Object(Map::new()));
        if let (Some(document), Some(staged)) = (document, &staged) {
            record.insert("media".to_owned(), media_record(document, staged.path())?);
            store::replace(staged.path(), &self.document_file(chat_id, message_id, viewer)).map_err(io_error)?;
        }
        let message = chatstate::message_view(&record);
        array_mut(&mut payload, "messages").push(Value::Object(record));
        if pin {
            payload.insert("pinned_message_id".to_owned(), Value::from(message_id));
        }
        self.write_chat(&payload)?;
        Ok(message)
    }

    fn new_authorization(
        &self,
        state: &mut Map<String, Value>,
        options: &FakeTelegramOptions,
        user_id: i64,
    ) -> Map<String, Value> {
        let now = isoformat(&self.now());
        let mut id_bytes = [0_u8; 12];
        rand::fill(&mut id_bytes[..]);
        let hash = (rand::random::<u64>() >> 2) as i64 + 1;
        let mut record = Map::new();
        record.insert("id".to_owned(), Value::from(format!("auth_{}", hex::encode(id_bytes))));
        record.insert("hash".to_owned(), Value::from(hash));
        record.insert("device_model".to_owned(), Value::from(options.device_model.clone()));
        record.insert("platform".to_owned(), Value::from(options.platform.clone()));
        record.insert("app_name".to_owned(), Value::from(options.app_name.clone()));
        record.insert("created_at".to_owned(), Value::from(now.clone()));
        record.insert("last_active_at".to_owned(), Value::from(now));
        record.insert("user_id".to_owned(), Value::from(user_id));
        array_mut(state, "authorizations").push(Value::Object(record.clone()));
        record
    }

    fn private_chat(owner: i64, peer: i64, kind: TelegramChatKind, title: &str) -> Payload {
        let mut payload = chatstate::new_chat(peer, kind, title, "", owner, &[], Some(seed_date()));
        if owner != DEFAULT_USER_ID {
            payload.insert("owner_id".to_owned(), Value::from(owner));
        }
        payload
    }

    /// Every account has Saved Messages (seeded or upgraded clouds, and added accounts).
    fn ensure_saved_chat(&self, user_id: i64, name: Option<&str>) -> Result<(), DomainError> {
        if self.chat_dir(user_id, user_id).join("chat.json").is_file() {
            return Ok(());
        }
        self.write_chat(&Self::private_chat(
            user_id,
            user_id,
            TelegramChatKind::Saved,
            "Saved Messages",
        ))?;
        if user_id != DEFAULT_USER_ID {
            let greeting = format!(
                "Notas de {}",
                name.map(str::to_owned).unwrap_or_else(|| seed_name(user_id))
            );
            self.insert_message(
                user_id,
                user_id,
                user_id,
                Some(&greeting),
                None,
                false,
                Some(seed_date()),
                None,
            )?;
        }
        Ok(())
    }

    /// Seeded chats first, `cloud.json` last: its presence marks a complete directory.
    fn seed(&self) -> Result<(), DomainError> {
        let ana = DEFAULT_USER_ID;
        let jpeg = |width, height, colors: &[media::Rgb]| {
            media::jpeg_bytes(width, height, colors).map_err(|message| validation_failed(&message, Map::new()))
        };
        let mut reversed = PALETTE.to_vec();
        reversed.reverse();
        type Seed = (Payload, i64, Vec<(i64, Option<&'static str>, Option<DocumentUpload>)>);
        let seeds: Vec<Seed> = vec![
            (
                Self::private_chat(ana, ana, TelegramChatKind::Saved, "Saved Messages"),
                ana,
                vec![
                    (ana, Some("Lista de compras: pan, café, fruta"), None),
                    (
                        ana,
                        None,
                        Some(DocumentUpload::from_bytes(
                            media::pdf_bytes("Recibo de cafe - 12.500 COP"),
                            "recibo-cafe.pdf",
                        )),
                    ),
                    (
                        ana,
                        None,
                        Some(DocumentUpload::from_bytes(jpeg(96, 64, &PALETTE)?, "atardecer.jpg")),
                    ),
                ],
            ),
            (
                Self::private_chat(ana, CARLOS, TelegramChatKind::User, "Carlos Ruiz"),
                ana,
                vec![
                    (CARLOS, Some("¡Mira las fotos del viaje!"), None),
                    (
                        CARLOS,
                        None,
                        Some(DocumentUpload::from_bytes(
                            media::png_bytes(80, 48, &reversed),
                            "playa.png",
                        )),
                    ),
                    (
                        CARLOS,
                        Some("El video del paseo"),
                        Some(DocumentUpload::from_bytes(media::mp4_bytes(), "paseo.mp4")),
                    ),
                ],
            ),
            (
                chatstate::new_chat(
                    FAMILY_GROUP_ID,
                    TelegramChatKind::Group,
                    "Familia",
                    "",
                    CARLOS,
                    &[(ana, ChatRole::Subscriber), (BETO, ChatRole::Subscriber)],
                    Some(seed_date()),
                ),
                ana,
                vec![
                    (
                        CARLOS,
                        None,
                        Some(DocumentUpload::from_bytes(
                            jpeg(64, 64, &PALETTE[1..])?,
                            "cumpleanos.jpg",
                        )),
                    ),
                    (
                        BETO,
                        None,
                        Some(DocumentUpload::from_bytes(
                            b"Turnos de la semana\n".to_vec(),
                            "notas.txt",
                        )),
                    ),
                ],
            ),
            (
                Self::private_chat(CARLOS, ana, TelegramChatKind::User, "Ana Demo"),
                CARLOS,
                vec![(CARLOS, Some("¿Me pasas las fotos del paseo?"), None)],
            ),
        ];
        for (day, (payload, viewer, messages)) in seeds.into_iter().enumerate() {
            self.write_chat(&payload)?;
            let chat_id = payload.get("id").map(json_int).unwrap_or(0);
            for (hour, (sender, text, document)) in messages.into_iter().enumerate() {
                let when = seed_date() + Duration::days(day as i64) + Duration::hours(hour as i64);
                self.insert_message(
                    chat_id,
                    viewer,
                    sender,
                    text,
                    document.as_ref(),
                    false,
                    Some(when),
                    None,
                )?;
            }
        }
        for person in people::SEEDED_PEOPLE.iter() {
            self.ensure_saved_chat(person.user_id, None)?;
        }
        store::write_json(&self.cloud_path(), &people::new_state()).map_err(io_error)
    }
}

impl FakeCloud for FakeTelegramCloud {
    fn now(&self) -> DateTime<Utc> {
        FakeTelegramCloud::now(self)
    }
    fn locked(&self) -> Result<CloudLock<'_>, DomainError> {
        FakeTelegramCloud::locked(self)
    }
    fn ensure_ready(&self) -> Result<(), DomainError> {
        FakeTelegramCloud::ensure_ready(self)
    }
    fn chat_log_path(&self, chat_id: i64, actor: Option<i64>) -> Result<PathBuf, DomainError> {
        Ok(FakeTelegramCloud::chat_log_path(self, chat_id, actor))
    }
    fn chat_signature(&self, chat_id: i64, actor: Option<i64>) -> Result<Option<(i64, i64, i64)>, DomainError> {
        FakeTelegramCloud::chat_signature(self, chat_id, actor)
    }
    fn document_path(&self, chat_id: i64, message_id: i64, actor: Option<i64>) -> Result<PathBuf, DomainError> {
        FakeTelegramCloud::document_path(self, chat_id, message_id, actor)
    }
    fn people(&self) -> Result<Vec<FakePerson>, DomainError> {
        FakeTelegramCloud::people(self)
    }
    fn person(&self, user_id: i64) -> Result<FakePerson, DomainError> {
        FakeTelegramCloud::person(self, user_id)
    }
    fn account(&self, user_id: Option<i64>) -> Result<TelegramAccount, DomainError> {
        FakeTelegramCloud::account(self, user_id)
    }
    fn resolve_account(&self, reference: Option<&str>) -> Result<i64, DomainError> {
        FakeTelegramCloud::resolve_account(self, reference)
    }
    fn account_for_phone(&self, phone: &str) -> Result<Option<i64>, DomainError> {
        FakeTelegramCloud::account_for_phone(self, phone)
    }
    fn add_account(&self, short: &str, options: &AddAccountOptions) -> Result<FakePerson, DomainError> {
        FakeTelegramCloud::add_account(self, short, options)
    }
    fn add_contact(&self, user_id: i64, contact_id: i64) -> Result<(), DomainError> {
        FakeTelegramCloud::add_contact(self, user_id, contact_id)
    }
    fn profile_photo(&self, user_id: Option<i64>) -> Result<Option<Vec<u8>>, DomainError> {
        FakeTelegramCloud::profile_photo(self, user_id)
    }
    fn authorizations(&self, user_id: Option<i64>) -> Result<Vec<FakeAuthorization>, DomainError> {
        FakeTelegramCloud::authorizations(self, user_id)
    }
    fn authorization(&self, authorization_id: &str) -> Result<Option<FakeAuthorization>, DomainError> {
        FakeTelegramCloud::authorization(self, authorization_id)
    }
    fn create_authorization(
        &self,
        options: &FakeTelegramOptions,
        user_id: Option<i64>,
    ) -> Result<FakeAuthorization, DomainError> {
        FakeTelegramCloud::create_authorization(self, options, user_id)
    }
    fn remove_authorization(
        &self,
        authorization_id: Option<&str>,
        authorization_hash: Option<i64>,
        user_id: Option<i64>,
    ) -> Result<Option<FakeAuthorization>, DomainError> {
        FakeTelegramCloud::remove_authorization(self, authorization_id, authorization_hash, user_id)
    }
    fn touch_authorization(&self, authorization_id: &str) -> Result<(), DomainError> {
        FakeTelegramCloud::touch_authorization(self, authorization_id)
    }
    fn issue_login_token(&self, options: &FakeTelegramOptions) -> Result<FakeLoginToken, DomainError> {
        FakeTelegramCloud::issue_login_token(self, options)
    }
    fn login_token(&self, token: &[u8]) -> Result<Option<FakeLoginToken>, DomainError> {
        FakeTelegramCloud::login_token(self, token)
    }
    fn approve_login_token(&self, token: &[u8], approver_id: &str) -> Result<FakeAuthorization, DomainError> {
        FakeTelegramCloud::approve_login_token(self, token, approver_id)
    }
    fn approve_pending_logins(&self) -> Result<i64, DomainError> {
        FakeTelegramCloud::approve_pending_logins(self)
    }
    fn claim_login_token(&self, token: &[u8]) -> Result<Option<String>, DomainError> {
        FakeTelegramCloud::claim_login_token(self, token)
    }
    fn discard_login_token(&self, token: &[u8]) -> Result<(), DomainError> {
        FakeTelegramCloud::discard_login_token(self, token)
    }
    fn dialogs(&self, actor: Option<i64>) -> Result<Vec<FakeChat>, DomainError> {
        FakeTelegramCloud::dialogs(self, actor)
    }
    fn chat(&self, chat_id: i64, actor: Option<i64>) -> Result<FakeChat, DomainError> {
        FakeTelegramCloud::chat(self, chat_id, actor)
    }
    fn read_chat(&self, chat_id: i64, actor: Option<i64>) -> Result<(FakeChat, Vec<FakeMessage>), DomainError> {
        FakeTelegramCloud::read_chat(self, chat_id, actor)
    }
    fn message(&self, chat_id: i64, message_id: i64, actor: Option<i64>) -> Result<Option<FakeMessage>, DomainError> {
        FakeTelegramCloud::message(self, chat_id, message_id, actor)
    }
    fn last_message_id(&self, chat_id: i64, actor: Option<i64>) -> Result<i64, DomainError> {
        FakeTelegramCloud::last_message_id(self, chat_id, actor)
    }
    fn create_channel(
        &self,
        title: &str,
        about: &str,
        creator: bool,
        actor: Option<i64>,
    ) -> Result<FakeChat, DomainError> {
        FakeTelegramCloud::create_channel(self, title, about, creator, actor)
    }
    fn update_chat(
        &self,
        chat_id: i64,
        muted: Option<bool>,
        archived: Option<bool>,
        actor: Option<i64>,
    ) -> Result<FakeChat, DomainError> {
        FakeTelegramCloud::update_chat(self, chat_id, muted, archived, actor)
    }
    fn add_to_folder(&self, title: &str, chat_ids: &[i64], actor: Option<i64>) -> Result<(), DomainError> {
        FakeTelegramCloud::add_to_folder(self, title, chat_ids, actor)
    }
    fn folders(&self, actor: Option<i64>) -> Result<BTreeMap<String, Vec<i64>>, DomainError> {
        FakeTelegramCloud::folders(self, actor)
    }
    fn post_message(
        &self,
        chat_id: i64,
        options: &PostMessageOptions,
        actor: Option<i64>,
    ) -> Result<FakeMessage, DomainError> {
        FakeTelegramCloud::post_message(self, chat_id, options, actor)
    }
    fn edit_message(
        &self,
        chat_id: i64,
        message_id: i64,
        text: Option<&str>,
        document: Option<&DocumentUpload>,
        actor: Option<i64>,
    ) -> Result<FakeMessage, DomainError> {
        FakeTelegramCloud::edit_message(self, chat_id, message_id, text, document, actor)
    }
    fn delete_messages(&self, chat_id: i64, message_ids: &[i64], actor: Option<i64>) -> Result<i64, DomainError> {
        FakeTelegramCloud::delete_messages(self, chat_id, message_ids, actor)
    }
    fn pin_message(&self, chat_id: i64, message_id: Option<i64>, actor: Option<i64>) -> Result<(), DomainError> {
        FakeTelegramCloud::pin_message(self, chat_id, message_id, actor)
    }
    fn set_reaction(&self, chat_id: i64, message_id: i64, emoji: &str, actor: Option<i64>) -> Result<(), DomainError> {
        FakeTelegramCloud::set_reaction(self, chat_id, message_id, emoji, actor)
    }
    fn participants(&self, chat_id: i64, actor: Option<i64>) -> Result<Vec<FakeParticipant>, DomainError> {
        FakeTelegramCloud::participants(self, chat_id, actor)
    }
    fn invite_to_channel(&self, chat_id: i64, user_ids: &[i64], actor: Option<i64>) -> Result<FakeChat, DomainError> {
        FakeTelegramCloud::invite_to_channel(self, chat_id, user_ids, actor)
    }
    fn edit_admin(
        &self,
        chat_id: i64,
        user_id: i64,
        rights: Option<&FakeAdminRights>,
        actor: Option<i64>,
    ) -> Result<FakeParticipant, DomainError> {
        FakeTelegramCloud::edit_admin(self, chat_id, user_id, rights, actor)
    }
    fn edit_banned(
        &self,
        chat_id: i64,
        user_id: i64,
        view_messages: bool,
        until: Option<DateTime<Utc>>,
        actor: Option<i64>,
    ) -> Result<(), DomainError> {
        FakeTelegramCloud::edit_banned(self, chat_id, user_id, view_messages, until, actor)
    }
    fn leave_channel(&self, chat_id: i64, actor: Option<i64>) -> Result<(), DomainError> {
        FakeTelegramCloud::leave_channel(self, chat_id, actor)
    }
    fn delete_channel(&self, chat_id: i64, actor: Option<i64>) -> Result<(), DomainError> {
        FakeTelegramCloud::delete_channel(self, chat_id, actor)
    }
    fn export_chat_invite(
        &self,
        chat_id: i64,
        options: &ExportInviteOptions,
        actor: Option<i64>,
    ) -> Result<FakeInvite, DomainError> {
        FakeTelegramCloud::export_chat_invite(self, chat_id, options, actor)
    }
    fn revoke_chat_invite(
        &self,
        chat_id: i64,
        invite_hash: &str,
        actor: Option<i64>,
    ) -> Result<FakeInvite, DomainError> {
        FakeTelegramCloud::revoke_chat_invite(self, chat_id, invite_hash, actor)
    }
    fn chat_invites(&self, chat_id: i64, revoked: bool, actor: Option<i64>) -> Result<Vec<FakeInvite>, DomainError> {
        FakeTelegramCloud::chat_invites(self, chat_id, revoked, actor)
    }
    fn check_chat_invite(&self, invite_hash: &str, actor: Option<i64>) -> Result<FakeInviteCheck, DomainError> {
        FakeTelegramCloud::check_chat_invite(self, invite_hash, actor)
    }
    fn import_chat_invite(&self, invite_hash: &str, actor: Option<i64>) -> Result<FakeChat, DomainError> {
        FakeTelegramCloud::import_chat_invite(self, invite_hash, actor)
    }
    fn invite_importers(
        &self,
        chat_id: i64,
        requested: bool,
        invite_hash: Option<&str>,
        actor: Option<i64>,
    ) -> Result<Vec<FakeInviteImporter>, DomainError> {
        FakeTelegramCloud::invite_importers(self, chat_id, requested, invite_hash, actor)
    }
    fn hide_join_request(
        &self,
        chat_id: i64,
        user_id: i64,
        approved: bool,
        actor: Option<i64>,
    ) -> Result<(), DomainError> {
        FakeTelegramCloud::hide_join_request(self, chat_id, user_id, approved, actor)
    }
    fn inject_fault(&self, kind: &str, seconds: f64) -> Result<(), DomainError> {
        FakeTelegramCloud::inject_fault(self, kind, seconds)
    }
    fn clear_fault(&self) -> Result<(), DomainError> {
        FakeTelegramCloud::clear_fault(self)
    }
    fn active_fault(&self) -> Result<Option<(String, f64)>, DomainError> {
        FakeTelegramCloud::active_fault(self)
    }
}

/// `actor or DEFAULT_USER_ID`.
pub(crate) fn actor_of(actor: Option<i64>) -> i64 {
    actor.unwrap_or(DEFAULT_USER_ID)
}

pub(crate) fn accounts(state: &Map<String, Value>) -> Option<&Map<String, Value>> {
    chatstate::object(state, "accounts")
}

pub(crate) fn unknown_account(account: &str) -> DomainError {
    validation_failed(
        "Unknown fake Telegram account",
        details(&[("account", Value::from(account))]),
    )
}

fn account_record(state: &mut Map<String, Value>, user_id: i64) -> Result<&mut Map<String, Value>, DomainError> {
    match object_mut(state, "accounts").get_mut(&user_id.to_string()) {
        Some(Value::Object(record)) => {
            object_mut(record, "folders");
            Ok(record)
        }
        _ => Err(unknown_account(&user_id.to_string())),
    }
}

fn record_user(record: &Map<String, Value>) -> i64 {
    chatstate::json_opt_int(record.get("user_id")).unwrap_or(DEFAULT_USER_ID)
}

fn check_length(text: Option<&str>, with_document: bool) -> Result<(), DomainError> {
    let limit = if with_document {
        MAX_CAPTION_CHARS
    } else {
        MAX_TEXT_CHARS
    };
    match text {
        Some(text) if text.chars().count() > limit => Err(validation_failed(
            "Telegram message is too long",
            details(&[("length", Value::from(text.chars().count() as i64))]),
        )),
        _ => Ok(()),
    }
}

fn capitalize(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect(),
        None => String::new(),
    }
}

fn seed_name(user_id: i64) -> String {
    people::SEEDED_PEOPLE
        .iter()
        .find(|person| person.user_id == user_id)
        .map(|person| person.name.clone())
        .unwrap_or_else(|| user_id.to_string())
}

fn load(path: &Path) -> Result<Option<Payload>, DomainError> {
    Ok(store::read_json(path).map_err(io_error)?.map(chatstate::upgrade_chat))
}

/// Private chats of the default account are `chats/<id>`; other accounts' are `chats/u<user_id>_<id>`.
fn own_private_dir(name: &str, viewer: i64) -> bool {
    if viewer == DEFAULT_USER_ID {
        return !name.starts_with('u');
    }
    name.starts_with(&format!("u{viewer}_"))
}

fn media_record(document: &DocumentUpload, staged: &Path) -> Result<Value, DomainError> {
    let mime_type = document
        .mime_type
        .clone()
        .unwrap_or_else(|| guess_mime(&document.filename));
    let kind = document.kind.unwrap_or_else(|| media_kind_for(&mime_type));
    let size = fs::metadata(staged).map_err(io_error)?.len();
    let mut record = Map::new();
    record.insert("kind".to_owned(), Value::from(kind.as_str()));
    record.insert("filename".to_owned(), Value::from(document.filename.clone()));
    record.insert("mime_type".to_owned(), Value::from(mime_type));
    record.insert("size_bytes".to_owned(), Value::from(size as i64));
    Ok(Value::Object(record))
}

/// The account of an approving session. Simulated phones can always scan QR codes, even after their session
/// was terminated from Bento.
fn approver_account(state: &Map<String, Value>, approver_id: &str) -> Option<i64> {
    for key in accounts(state).into_iter().flat_map(|records| records.keys()) {
        if let Ok(user_id) = key.parse::<i64>()
            && approver_id == phone_authorization_id(user_id)
        {
            return Some(user_id);
        }
    }
    array(state, "authorizations")
        .iter()
        .filter_map(Value::as_object)
        .find(|item| item.get("id").and_then(Value::as_str) == Some(approver_id))
        .map(record_user)
}

fn authorization_from_json(payload: &Map<String, Value>) -> FakeAuthorization {
    FakeAuthorization {
        id: chatstate::json_str(payload.get("id")),
        hash: payload.get("hash").map(json_int).unwrap_or(0),
        device_model: chatstate::json_str(payload.get("device_model")),
        platform: chatstate::json_str(payload.get("platform")),
        app_name: chatstate::json_str(payload.get("app_name")),
        created_at: chatstate::date_of(payload.get("created_at")),
        last_active_at: chatstate::date_of(payload.get("last_active_at")),
        user_id: record_user(payload),
    }
}

fn login_token_from_json(token: &[u8], payload: &Map<String, Value>) -> FakeLoginToken {
    FakeLoginToken {
        token: token.to_vec(),
        created_at: chatstate::date_of(payload.get("created_at")),
        expires_at: chatstate::date_of(payload.get("expires_at")),
        approved_authorization_id: json_opt_str(payload.get("approved_authorization_id")),
    }
}

fn login_token_error(reason: &str) -> DomainError {
    account_error(
        "telegram_login_expired",
        "The Telegram login token is no longer valid",
        details(&[("reason", Value::from(reason))]),
    )
}

fn guess_mime(filename: &str) -> String {
    mime_guess::from_path(filename)
        .first_raw()
        .unwrap_or("application/octet-stream")
        .to_owned()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    pub const ANA: i64 = 777000001;
    pub const CARLOS: i64 = 777000002;
    pub const BETO: i64 = 777000003;
    pub const DANI: i64 = 777000004;
    pub const START: f64 = 1_790_000_000.0;

    /// A clock tests move by hand (`ManualClock`).
    #[derive(Clone)]
    pub struct ManualClock(Arc<AtomicU64>);

    impl ManualClock {
        pub fn new(start: f64) -> Self {
            Self(Arc::new(AtomicU64::new(start.to_bits())))
        }
        pub fn current(&self) -> f64 {
            f64::from_bits(self.0.load(Ordering::SeqCst))
        }
        pub fn advance(&self, seconds: f64) {
            self.0.store((self.current() + seconds).to_bits(), Ordering::SeqCst);
        }
        pub fn clock(&self) -> Clock {
            let inner = self.clone();
            Arc::new(move || inner.current())
        }
    }

    pub fn reason(error: &DomainError) -> Option<&str> {
        error.details.get("reason").and_then(Value::as_str)
    }

    pub fn text(value: &str) -> PostMessageOptions {
        PostMessageOptions {
            text: Some(value.to_owned()),
            ..PostMessageOptions::default()
        }
    }

    pub fn note(name: &str) -> PostMessageOptions {
        PostMessageOptions {
            document: Some(DocumentUpload::from_bytes(b"contenido cifrado".to_vec(), name)),
            ..PostMessageOptions::default()
        }
    }

    pub fn cloud_at(directory: &Path) -> (FakeTelegramCloud, ManualClock) {
        let clock = ManualClock::new(START);
        (FakeTelegramCloud::with_clock(directory, clock.clock()), clock)
    }

    #[test]
    fn a_new_directory_is_seeded_with_people_chats_and_documents() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        let people = cloud.people().unwrap();
        assert_eq!(people.len(), 4);
        let dialogs = cloud.dialogs(None).unwrap();
        let titles: Vec<&str> = dialogs.iter().map(|chat| chat.title.as_str()).collect();
        assert!(titles.contains(&"Saved Messages"));
        assert!(titles.contains(&"Carlos Ruiz"));
        assert!(titles.contains(&"Familia"));
        let (saved, messages) = cloud.read_chat(ANA, None).unwrap();
        assert_eq!(saved.kind, TelegramChatKind::Saved);
        assert_eq!(messages.len(), 3);
        let pdf = messages[1].media.as_ref().unwrap();
        assert_eq!(pdf.mime_type, "application/pdf");
        assert_eq!(pdf.kind, TelegramMediaKind::Document);
        assert_eq!(messages[2].media.as_ref().unwrap().kind, TelegramMediaKind::Photo);
        let path = cloud.document_path(ANA, messages[2].id, None).unwrap();
        assert!(fs::read(path).unwrap().starts_with(&[0xFF, 0xD8]));
        // Carlos sees his own chat with Ana, stored per account.
        let (carlos_view, carlos_messages) = cloud.read_chat(ANA, Some(CARLOS)).unwrap();
        assert_eq!(carlos_view.title, "Ana Demo");
        assert_eq!(
            carlos_messages[0].text.as_deref(),
            Some("¿Me pasas las fotos del paseo?")
        );
        assert!(
            directory
                .path()
                .join("chats")
                .join(format!("u{CARLOS}_{ANA}"))
                .join("chat.json")
                .is_file()
        );
        let (_, dani_notes) = cloud.read_chat(DANI, Some(DANI)).unwrap();
        assert_eq!(dani_notes[0].text.as_deref(), Some("Notas de Dani Torres"));
    }

    #[test]
    fn resolve_account_by_short_name_username_or_id() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        assert_eq!(cloud.resolve_account(None).unwrap(), ANA);
        assert_eq!(cloud.resolve_account(Some("  ")).unwrap(), ANA);
        assert_eq!(cloud.resolve_account(Some("Carlos")).unwrap(), CARLOS);
        assert_eq!(cloud.resolve_account(Some("@betogomez")).unwrap(), BETO);
        assert_eq!(cloud.resolve_account(Some("777000004")).unwrap(), DANI);
        assert_eq!(
            cloud.resolve_account(Some("nadie")).unwrap_err().code,
            "validation_failed"
        );
        assert_eq!(cloud.account_for_phone("+57 300 000 0002").unwrap(), Some(CARLOS));
        assert_eq!(cloud.account_for_phone("+1 555").unwrap(), None);
    }

    #[test]
    fn add_account_is_idempotent_and_has_saved_messages() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        let eva = cloud.add_account("Eva", &AddAccountOptions::default()).unwrap();
        assert_eq!(eva.user_id, 777000101);
        assert_eq!(eva.name, "Eva");
        assert_eq!(eva.phone, "+573017000101");
        assert_eq!(cloud.add_account("eva", &AddAccountOptions::default()).unwrap(), eva);
        assert!(cloud.add_account("no válido!", &AddAccountOptions::default()).is_err());
        let (_, notes) = cloud.read_chat(eva.user_id, Some(eva.user_id)).unwrap();
        assert_eq!(notes[0].text.as_deref(), Some("Notas de Eva"));
        assert!(
            cloud
                .authorization(&phone_authorization_id(eva.user_id))
                .unwrap()
                .is_some()
        );
        cloud.add_contact(eva.user_id, ANA).unwrap();
        cloud.add_contact(eva.user_id, ANA).unwrap();
        assert_eq!(cloud.person(eva.user_id).unwrap().contacts, vec![ANA]);
        assert!(!cloud.person(ANA).unwrap().contacts.contains(&eva.user_id));
    }

    #[test]
    fn profile_photos_exist_except_for_accounts_without_photo() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        assert!(cloud.profile_photo(None).unwrap().unwrap().starts_with(&[0xFF, 0xD8]));
        assert_eq!(cloud.profile_photo(Some(DANI)).unwrap(), None);
    }

    #[test]
    fn login_tokens_are_approved_claimed_and_expire() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, clock) = cloud_at(directory.path());
        let options = FakeTelegramOptions {
            account: "carlos".to_owned(),
            ..FakeTelegramOptions::default()
        };
        let token = cloud.issue_login_token(&options).unwrap();
        assert!(token.url().starts_with("tg://login?token="));
        assert_eq!(cloud.claim_login_token(&token.token).unwrap(), None);
        assert_eq!(cloud.approve_pending_logins().unwrap(), 1);
        let authorization_id = cloud.claim_login_token(&token.token).unwrap().unwrap();
        assert_eq!(cloud.authorization(&authorization_id).unwrap().unwrap().user_id, CARLOS);
        assert_eq!(cloud.login_token(&token.token).unwrap(), None);
        let expired = cloud.issue_login_token(&FakeTelegramOptions::default()).unwrap();
        clock.advance(31.0);
        let error = cloud
            .approve_login_token(&expired.token, PHONE_AUTHORIZATION_ID)
            .unwrap_err();
        assert_eq!(error.code, "telegram_login_expired");
        assert_eq!(error.details.get("reason"), Some(&Value::from("expired")));
        let error = cloud.approve_login_token(&expired.token, "auth_unknown").unwrap_err();
        assert_eq!(error.code, "telegram_not_authorized");
        assert_eq!(cloud.approve_pending_logins().unwrap(), 0);
    }

    #[test]
    fn authorizations_are_per_account_and_removed_by_id_or_hash() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        let options = FakeTelegramOptions {
            device_model: "laptop".to_owned(),
            ..FakeTelegramOptions::default()
        };
        let ana = cloud.create_authorization(&options, None).unwrap();
        let beto = cloud.create_authorization(&options, Some(BETO)).unwrap();
        assert_eq!(cloud.authorizations(None).unwrap().len(), 2);
        assert!(
            cloud
                .authorizations(Some(BETO))
                .unwrap()
                .iter()
                .any(|item| item.id == beto.id)
        );
        assert_eq!(
            cloud.remove_authorization(None, Some(beto.hash), Some(ANA)).unwrap(),
            None
        );
        assert_eq!(
            cloud
                .remove_authorization(None, Some(beto.hash), Some(BETO))
                .unwrap()
                .unwrap()
                .id,
            beto.id
        );
        assert_eq!(
            cloud
                .remove_authorization(Some(&ana.id), None, None)
                .unwrap()
                .unwrap()
                .id,
            ana.id
        );
        assert_eq!(cloud.remove_authorization(None, Some(0), None).unwrap(), None);
    }

    #[test]
    fn messages_are_posted_edited_pinned_and_deleted() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        let chat = cloud.create_channel("Bento · Sync", "about", true, None).unwrap();
        assert_eq!(chat.id, -1_001_000_000_001);
        assert!(chat.creator && chat.broadcast);
        let first = cloud.post_message(chat.id, &text("hola"), None).unwrap();
        let pinned = cloud
            .post_message(
                chat.id,
                &PostMessageOptions {
                    pin: true,
                    ..text("cabecera")
                },
                None,
            )
            .unwrap();
        let document = cloud.post_message(chat.id, &note("a.bin"), None).unwrap();
        assert_eq!((first.id, pinned.id, document.id), (1, 2, 3));
        assert_eq!(cloud.chat(chat.id, None).unwrap().pinned_message_id, Some(2));
        let edited = cloud
            .edit_message(chat.id, first.id, Some("editado"), None, None)
            .unwrap();
        assert!(edited.edit_date.is_some());
        let long = "x".repeat(MAX_TEXT_CHARS + 1);
        assert_eq!(
            cloud.post_message(chat.id, &text(&long), None).unwrap_err().code,
            "validation_failed"
        );
        assert_eq!(
            cloud
                .post_message(chat.id, &PostMessageOptions::default(), None)
                .unwrap_err()
                .code,
            "validation_failed"
        );
        let path = cloud.document_path(chat.id, document.id, None).unwrap();
        assert_eq!(
            cloud
                .delete_messages(chat.id, &[pinned.id, document.id, 99], None)
                .unwrap(),
            2
        );
        assert!(!path.exists());
        assert_eq!(cloud.chat(chat.id, None).unwrap().pinned_message_id, None);
        assert_eq!(cloud.delete_messages(chat.id, &[99], None).unwrap(), 0);
        assert_eq!(cloud.last_message_id(chat.id, None).unwrap(), 3);
        assert_eq!(
            cloud.document_path(chat.id, first.id, None).unwrap_err().code,
            "storage_unavailable"
        );
        cloud.pin_message(chat.id, Some(first.id), None).unwrap();
        assert!(cloud.pin_message(chat.id, Some(42), None).is_err());
        cloud.pin_message(chat.id, None, None).unwrap();
        assert_eq!(cloud.chat(chat.id, None).unwrap().pinned_message_id, None);
    }

    #[test]
    fn folders_collect_chats_once_per_account() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        cloud.add_to_folder("Bento", &[-1, -2], None).unwrap();
        cloud.add_to_folder("Bento", &[-2, -3], None).unwrap();
        assert_eq!(cloud.folders(None).unwrap().get("Bento"), Some(&vec![-1, -2, -3]));
        assert!(cloud.folders(Some(CARLOS)).unwrap().is_empty());
    }

    #[test]
    fn faults_last_until_they_expire_or_are_cleared() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, clock) = cloud_at(directory.path());
        assert!(cloud.inject_fault("meteor", 1.0).is_err());
        cloud.inject_fault("flood_wait", 5.0).unwrap();
        let (kind, remaining) = cloud.active_fault().unwrap().unwrap();
        assert_eq!(kind, "flood_wait");
        assert!((remaining - 5.0).abs() < 1e-6);
        clock.advance(6.0);
        assert_eq!(cloud.active_fault().unwrap(), None);
        cloud.inject_fault("network", 5.0).unwrap();
        cloud.clear_fault().unwrap();
        cloud.clear_fault().unwrap();
        assert_eq!(cloud.active_fault().unwrap(), None);
    }

    #[test]
    fn legacy_cloud_is_upgraded_and_persisted() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("cloud.json"),
            r#"{"user_id": 777000001, "folders": {"Bento": [-1001000000001]}, "authorizations": [],
               "login_tokens": {}, "next_channel_seq": 2}"#,
        )
        .unwrap();
        let chat_dir = directory.path().join("chats").join("-1001000000001");
        fs::create_dir_all(&chat_dir).unwrap();
        fs::write(
            chat_dir.join("chat.json"),
            r#"{"id": -1001000000001, "kind": "channel", "title": "Bento · Sync", "about": "", "creator": true,
               "pinned_message_id": null, "next_message_id": 2,
               "messages": [{"id": 1, "date": "2026-02-01T00:00:00+00:00", "text": "hola", "media": null,
                             "reactions": []}]}"#,
        )
        .unwrap();
        let (cloud, _) = cloud_at(directory.path());
        let chat = cloud.chat(-1_001_000_000_001, None).unwrap();
        assert!(chat.creator);
        let persisted = store::read_json(&directory.path().join("cloud.json")).unwrap().unwrap();
        assert_eq!(persisted["version"], Value::from(2));
        assert_eq!(
            cloud.folders(None).unwrap().get("Bento"),
            Some(&vec![-1_001_000_000_001])
        );
        assert!(cloud.read_chat(BETO, Some(BETO)).is_ok());
        assert_eq!(
            cloud.create_channel("Nuevo", "", true, None).unwrap().id,
            -1_001_000_000_002
        );
    }

    #[test]
    fn concurrent_writers_get_unique_increasing_message_ids() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_path_buf();
        let chat_id = FakeTelegramCloud::new(&root)
            .create_channel("Bento · Sync", "", true, None)
            .unwrap()
            .id;
        let handles: Vec<_> = (0..4)
            .map(|worker| {
                let root = root.clone();
                std::thread::spawn(move || {
                    let cloud = FakeTelegramCloud::new(&root);
                    (0..10)
                        .map(|index| {
                            cloud
                                .post_message(chat_id, &text(&format!("{worker}-{index}")), None)
                                .unwrap()
                                .id
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut ids: Vec<i64> = handles.into_iter().flat_map(|handle| handle.join().unwrap()).collect();
        ids.sort_unstable();
        assert_eq!(ids, (1..=40).collect::<Vec<_>>());
    }
}
