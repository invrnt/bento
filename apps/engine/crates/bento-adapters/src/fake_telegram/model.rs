//! Port of `bento/adapters/fake_telegram/model.py`.
//!
//! Values the fake Telegram cloud returns, and the errors it raises (shaped like the MTProto adapter's).

use std::path::PathBuf;
use std::str::FromStr;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::storage::StorageBackend;
use bento_domain::telegram::{TelegramChatKind, TelegramMediaKind};

/// A member's role in a chat. Groups use `subscriber` for plain members.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    Creator,
    Admin,
    Subscriber,
}

impl ChatRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Creator => "creator",
            Self::Admin => "admin",
            Self::Subscriber => "subscriber",
        }
    }
}

impl FromStr for ChatRole {
    type Err = DomainError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "creator" => Ok(Self::Creator),
            "admin" => Ok(Self::Admin),
            "subscriber" => Ok(Self::Subscriber),
            other => Err(validation_failed(
                "Unknown chat role",
                details(&[("role", Value::from(other))]),
            )),
        }
    }
}

/// Field names of `FakeAdminRights`, in declaration order.
pub const ADMIN_RIGHT_NAMES: [&str; 8] = [
    "post",
    "edit",
    "delete",
    "pin",
    "invite",
    "ban",
    "change_info",
    "add_admins",
];

/// `ChatAdminRights` reduced to what broadcast channels use (`post` = `post_messages`, and so on).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct FakeAdminRights {
    pub post: bool,
    pub edit: bool,
    pub delete: bool,
    pub pin: bool,
    pub invite: bool,
    pub ban: bool,
    pub change_info: bool,
    pub add_admins: bool,
}

impl FakeAdminRights {
    pub fn full() -> Self {
        Self {
            post: true,
            edit: true,
            delete: true,
            pin: true,
            invite: true,
            ban: true,
            change_info: true,
            add_admins: true,
        }
    }

    /// Unknown keys are ignored; values are read as truthy.
    pub fn from_json(payload: Option<&Value>) -> Self {
        let mut rights = Self::default();
        if let Some(Value::Object(map)) = payload {
            for (key, value) in map {
                rights.set(key, truthy(value));
            }
        }
        rights
    }

    pub fn to_json(&self) -> Map<String, Value> {
        ADMIN_RIGHT_NAMES
            .iter()
            .map(|name| ((*name).to_owned(), Value::Bool(self.get(name))))
            .collect()
    }

    /// `getattr(rights, name)`; unknown names are false.
    pub fn get(&self, name: &str) -> bool {
        match name {
            "post" => self.post,
            "edit" => self.edit,
            "delete" => self.delete,
            "pin" => self.pin,
            "invite" => self.invite,
            "ban" => self.ban,
            "change_info" => self.change_info,
            "add_admins" => self.add_admins,
            _ => false,
        }
    }

    pub fn set(&mut self, name: &str, value: bool) {
        match name {
            "post" => self.post = value,
            "edit" => self.edit = value,
            "delete" => self.delete = value,
            "pin" => self.pin = value,
            "invite" => self.invite = value,
            "ban" => self.ban = value,
            "change_info" => self.change_info = value,
            "add_admins" => self.add_admins = value,
            _ => {}
        }
    }

    pub fn any(&self) -> bool {
        ADMIN_RIGHT_NAMES.iter().any(|name| self.get(name))
    }

    /// Every right granted by `other` is also granted here.
    pub fn covers(&self, other: &FakeAdminRights) -> bool {
        ADMIN_RIGHT_NAMES.iter().all(|name| !other.get(name) || self.get(name))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FakeMedia {
    pub kind: TelegramMediaKind,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FakeMessage {
    pub id: i64,
    pub date: DateTime<Utc>,
    pub text: Option<String>,
    pub media: Option<FakeMedia>,
    pub reactions: Vec<String>,
    pub edit_date: Option<DateTime<Utc>>,
    pub from_id: Option<i64>,
    /// `(user_id, emoji)` per reacting account; `reactions` lists the same emojis in that order.
    pub user_reactions: Vec<(i64, String)>,
}

/// A chat as one account (the viewer) sees it: `creator`, `role`, mute/archive state are the viewer's.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeChat {
    pub id: i64,
    pub kind: TelegramChatKind,
    pub title: String,
    pub about: String,
    pub creator: bool,
    pub pinned_message_id: Option<i64>,
    pub muted: bool,
    pub archived: bool,
    pub last_message_id: i64,
    pub last_message_at: Option<DateTime<Utc>>,
    pub broadcast: bool,
    pub role: Option<ChatRole>,
    pub admin_rights: Option<FakeAdminRights>,
    pub participants_count: i64,
    /// Join requests waiting for approval, reported only to viewers who may approve them
    /// (`UpdatePendingJoinRequests`).
    pub pending_join_requests: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FakeAuthorization {
    pub id: String,
    pub hash: i64,
    pub device_model: String,
    pub platform: String,
    pub app_name: String,
    pub created_at: DateTime<Utc>,
    pub last_active_at: DateTime<Utc>,
    pub user_id: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FakeLoginToken {
    pub token: Vec<u8>,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub approved_authorization_id: Option<String>,
}

impl FakeLoginToken {
    pub fn url(&self) -> String {
        format!("tg://login?token={}", encode_token(&self.token))
    }
}

/// Where the bytes of a `DocumentUpload` come from.
#[derive(Debug, Clone, PartialEq)]
pub enum DocumentSource {
    Bytes(Vec<u8>),
    Path(PathBuf),
}

/// Bytes or a file to attach; staged outside the lock before the message is created.
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentUpload {
    pub source: DocumentSource,
    pub filename: String,
    pub mime_type: Option<String>,
    pub kind: Option<TelegramMediaKind>,
}

impl DocumentUpload {
    pub fn from_bytes(data: impl Into<Vec<u8>>, filename: impl Into<String>) -> Self {
        Self {
            source: DocumentSource::Bytes(data.into()),
            filename: filename.into(),
            mime_type: None,
            kind: None,
        }
    }

    pub fn from_path(path: impl Into<PathBuf>, filename: impl Into<String>) -> Self {
        Self {
            source: DocumentSource::Path(path.into()),
            filename: filename.into(),
            mime_type: None,
            kind: None,
        }
    }

    pub fn with_mime_type(mut self, mime_type: impl Into<String>) -> Self {
        self.mime_type = Some(mime_type.into());
        self
    }

    pub fn with_kind(mut self, kind: TelegramMediaKind) -> Self {
        self.kind = Some(kind);
        self
    }
}

/// `channels.getParticipants` row. `contact`: the participant is in the viewer's contacts.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeParticipant {
    pub user_id: i64,
    pub role: ChatRole,
    pub date: DateTime<Utc>,
    pub admin_rights: Option<FakeAdminRights>,
    pub inviter_id: Option<i64>,
    pub promoted_by: Option<i64>,
    pub contact: bool,
}

/// `ChatInviteExported`. `requested`: pending join requests made through this link.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeInvite {
    pub hash: String,
    pub chat_id: i64,
    pub admin_id: i64,
    pub date: DateTime<Utc>,
    pub title: Option<String>,
    pub request_needed: bool,
    pub expire_date: Option<DateTime<Utc>>,
    pub usage_limit: Option<i64>,
    pub usage: i64,
    pub requested: i64,
    pub revoked: bool,
}

impl FakeInvite {
    pub fn link(&self) -> String {
        format!("https://t.me/+{}", self.hash)
    }
}

/// `messages.checkChatInvite`: `ChatInviteAlready` (`already_member`, with `chat_id`) or `ChatInvite`.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeInviteCheck {
    pub already_member: bool,
    pub title: String,
    pub about: String,
    pub broadcast: bool,
    pub request_needed: bool,
    pub participants_count: i64,
    pub chat_id: Option<i64>,
}

/// `ChatInviteImporter`: a join request (`requested`) or an account that joined through a link.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeInviteImporter {
    pub user_id: i64,
    pub date: DateTime<Utc>,
    pub requested: bool,
    pub invite_hash: Option<String>,
    pub approved_by: Option<i64>,
    pub contact: bool,
    pub about: Option<String>,
}

/// A seeded or added account of the fake cloud (`short` picks it in `BENTO_FAKE_TELEGRAM_ACCOUNT`).
#[derive(Debug, Clone, PartialEq)]
pub struct FakePerson {
    pub user_id: i64,
    pub short: String,
    pub name: String,
    pub username: String,
    pub phone: String,
    pub contacts: Vec<i64>,
    pub photo: bool,
}

pub fn encode_token(token: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(token)
}

/// Inverse of `encode_token` (tolerates padding).
pub fn decode_token(value: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(value.trim_end_matches('='))
        .ok()
}

/// `StorageUnavailableError("telegram")`.
pub fn missing_remote() -> DomainError {
    domain_error(
        "storage_unavailable",
        "Storage backend is unavailable",
        details(&[("backend", Value::from(StorageBackend::Telegram.as_str()))]),
    )
}

/// What `map_telethon_error` makes of an `RPCError`: `storage_unavailable` with the RPC name as `reason`.
pub fn telegram_error(reason: &str) -> DomainError {
    let mut error = missing_remote();
    error.details.insert("reason".to_owned(), Value::from(reason));
    error
}

pub(crate) fn domain_error(code: &str, message: &str, details: Map<String, Value>) -> DomainError {
    DomainError {
        code: code.to_owned(),
        message: message.to_owned(),
        details,
    }
}

/// `ValidationFailedError(message, details)`.
pub(crate) fn validation_failed(message: &str, details: Map<String, Value>) -> DomainError {
    domain_error("validation_failed", message, details)
}

/// `TelegramAccountError(code, message, details)`.
pub(crate) fn account_error(code: &str, message: &str, details: Map<String, Value>) -> DomainError {
    domain_error(code, message, details)
}

/// `TelegramFloodWaitError(retry_after_seconds)`.
pub(crate) fn flood_wait(retry_after_seconds: i64) -> DomainError {
    domain_error(
        "telegram_flood_wait",
        "Telegram asked to wait before retrying",
        details(&[("retry_after_seconds", Value::from(retry_after_seconds))]),
    )
}

/// `IntegrityError(what)`.
pub(crate) fn integrity_error(what: &str) -> DomainError {
    domain_error(
        "integrity_failed",
        "Encrypted data failed authentication",
        details(&[("what", Value::from(what))]),
    )
}

pub(crate) fn details(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), value.clone()))
        .collect()
}

/// An IO failure of the fake cloud's files: a missing file is a missing remote object, as in the Python adapter.
pub(crate) fn io_error(error: std::io::Error) -> DomainError {
    if error.kind() != std::io::ErrorKind::NotFound {
        tracing::debug!(target: "bento.telegram.fake", "fake cloud file operation failed: {error}");
    }
    missing_remote()
}

/// Python truthiness of a JSON value.
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|item| item != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

pub const CHAT_ADMIN_REQUIRED: &str = "CHAT_ADMIN_REQUIRED";
pub const CHAT_WRITE_FORBIDDEN: &str = "CHAT_WRITE_FORBIDDEN";
pub const CHANNEL_PRIVATE: &str = "CHANNEL_PRIVATE";
pub const MESSAGE_AUTHOR_REQUIRED: &str = "MESSAGE_AUTHOR_REQUIRED";
pub const MESSAGE_DELETE_FORBIDDEN: &str = "MESSAGE_DELETE_FORBIDDEN";
pub const USER_NOT_PARTICIPANT: &str = "USER_NOT_PARTICIPANT";
pub const USER_ALREADY_PARTICIPANT: &str = "USER_ALREADY_PARTICIPANT";
pub const USER_CREATOR: &str = "USER_CREATOR";
pub const USER_ADMIN_INVALID: &str = "USER_ADMIN_INVALID";
pub const RIGHT_FORBIDDEN: &str = "RIGHT_FORBIDDEN";
pub const INVITE_REQUEST_SENT: &str = "INVITE_REQUEST_SENT";
pub const INVITE_HASH_EXPIRED: &str = "INVITE_HASH_EXPIRED";
pub const INVITE_HASH_INVALID: &str = "INVITE_HASH_INVALID";
pub const HIDE_REQUESTER_MISSING: &str = "HIDE_REQUESTER_MISSING";
pub const CHAT_TYPE_INVALID: &str = "CHAT_TYPE_INVALID";
pub const USER_ID_INVALID: &str = "USER_ID_INVALID";
pub const USER_KICKED: &str = "USER_KICKED";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_rights_round_trip_and_cover() {
        let full = FakeAdminRights::full();
        let post = FakeAdminRights {
            post: true,
            ..FakeAdminRights::default()
        };
        assert!(full.covers(&post));
        assert!(!post.covers(&full));
        assert!(post.any());
        assert!(!FakeAdminRights::default().any());
        let json = Value::Object(post.to_json());
        assert_eq!(FakeAdminRights::from_json(Some(&json)), post);
        let mut extra = post.to_json();
        extra.insert("unknown".to_owned(), Value::Bool(true));
        assert_eq!(FakeAdminRights::from_json(Some(&Value::Object(extra))), post);
        assert_eq!(FakeAdminRights::from_json(None), FakeAdminRights::default());
    }

    #[test]
    fn tokens_are_unpadded_base64url_and_links_are_derived() {
        let token = vec![0xfb_u8, 0xff, 0x01];
        let encoded = encode_token(&token);
        assert_eq!(encoded, "-_8B");
        assert_eq!(decode_token(&encoded), Some(token));
        let error = telegram_error(CHANNEL_PRIVATE);
        assert_eq!(error.code, "storage_unavailable");
        assert_eq!(error.details.get("reason"), Some(&Value::from(CHANNEL_PRIVATE)));
        assert_eq!(error.details.get("backend"), Some(&Value::from("telegram")));
    }
}
