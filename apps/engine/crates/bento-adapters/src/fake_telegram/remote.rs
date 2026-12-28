//! The fake Telegram cloud over HTTP (debug only, `api/android-endpoints.md` §9).
//!
//! `bento-sidecar fake-telegram-serve --dir <dir> --port <p>` serves one fake-cloud directory; processes configured
//! with `BENTO_FAKE_TELEGRAM_URL` use `RemoteFakeTelegramCloud` instead of opening the directory, so an emulator
//! (`http://10.0.2.2:<p>`) and host processes act as devices of one account. The protocol is a small JSON RPC over
//! `FakeTelegramCloud`'s public methods plus a document download; values use a closed type registry (no pickle).
//! The wire format is the one earlier Bento versions spoke (exception class names, call binding). Never enabled in
//! production builds.
//!
//! The server is a minimal HTTP/1.1 implementation over tokio (one request per connection, `Connection: close`),
//! so `bento-adapters` does not need axum; `serve` is the function the CLI's `fake-telegram-serve` runs.

use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use bento_domain::account::TelegramAccount;
use bento_domain::errors::DomainError;
use bento_domain::file_io::IO_CHUNK_BYTES;
use bento_domain::telegram::{TelegramChatKind, TelegramMediaKind};

use super::chatstate::{isoformat, try_parse_date};
use super::cloud::{
    AddAccountOptions, Clock, CloudLock, ExportInviteOptions, FakeCloud, FakeTelegramCloud, PostMessageOptions,
    datetime_from_seconds, system_clock,
};
use super::model::{
    ChatRole, DocumentSource, DocumentUpload, FakeAdminRights, FakeAuthorization, FakeChat, FakeInvite,
    FakeInviteCheck, FakeInviteImporter, FakeLoginToken, FakeMedia, FakeMessage, FakeParticipant, FakePerson,
    domain_error, missing_remote, validation_failed,
};
use super::options::FakeTelegramOptions;

const LOG_TARGET: &str = "bento.fake_telegram.remote";

/// Every method a remote client may call (all of `FakeTelegramCloud`'s public data operations).
pub const REMOTE_METHODS: &[&str] = &[
    "authorizations",
    "authorization",
    "create_authorization",
    "remove_authorization",
    "touch_authorization",
    "issue_login_token",
    "login_token",
    "approve_login_token",
    "approve_pending_logins",
    "claim_login_token",
    "discard_login_token",
    "dialogs",
    "chat",
    "read_chat",
    "message",
    "last_message_id",
    "create_channel",
    "update_chat",
    "add_to_folder",
    "folders",
    "post_message",
    "edit_message",
    "delete_messages",
    "set_reaction",
    "pin_message",
    "people",
    "person",
    "account",
    "resolve_account",
    "account_for_phone",
    "add_account",
    "add_contact",
    "profile_photo",
    "participants",
    "invite_to_channel",
    "edit_admin",
    "edit_banned",
    "leave_channel",
    "delete_channel",
    "export_chat_invite",
    "revoke_chat_invite",
    "chat_invites",
    "check_chat_invite",
    "import_chat_invite",
    "invite_importers",
    "join_requests",
    "hide_join_request",
    "inject_fault",
    "clear_fault",
    "active_fault",
    "chat_signature",
    "ensure_ready",
];
pub const LEASE_SECONDS: f64 = 30.0;
pub const MAX_REQUEST_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;

// codec ----------------------------------------------------------------------------------------------------------

/// A value that crossed the wire in an unexpected shape.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct WireError(pub String);

fn wire_error(message: impl Into<String>) -> WireError {
    WireError(message.into())
}

/// A value of the closed type registry: `{"__enum"}`, `{"__bytes"}`, `{"__dt"}`, `{"__dc", "f"}`, `{"__dict"}`,
/// `{"__tuple"}` or plain JSON scalars.
pub trait Wire: Sized {
    fn encode(&self) -> Value;
    fn decode(value: &Value) -> Result<Self, WireError>;
}

/// `bytes` on the wire (`{"__bytes": base64}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireBytes(pub Vec<u8>);

impl Wire for WireBytes {
    fn encode(&self) -> Value {
        json!({"__bytes": base64::engine::general_purpose::STANDARD.encode(&self.0)})
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let text = value
            .get("__bytes")
            .and_then(Value::as_str)
            .ok_or_else(|| wire_error("expected bytes"))?;
        base64::engine::general_purpose::STANDARD
            .decode(text)
            .map(WireBytes)
            .map_err(|error| wire_error(error.to_string()))
    }
}

impl Wire for () {
    fn encode(&self) -> Value {
        Value::Null
    }
    fn decode(_: &Value) -> Result<Self, WireError> {
        Ok(())
    }
}

impl Wire for bool {
    fn encode(&self) -> Value {
        Value::Bool(*self)
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        match value {
            Value::Bool(flag) => Ok(*flag),
            Value::Number(number) => Ok(number.as_f64().is_some_and(|item| item != 0.0)),
            _ => Err(wire_error("expected a bool")),
        }
    }
}

impl Wire for i64 {
    fn encode(&self) -> Value {
        Value::from(*self)
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        match value {
            Value::Number(number) => number
                .as_i64()
                .or_else(|| number.as_f64().map(|item| item as i64))
                .ok_or_else(|| wire_error("expected an int")),
            Value::Bool(flag) => Ok(i64::from(*flag)),
            _ => Err(wire_error("expected an int")),
        }
    }
}

impl Wire for f64 {
    fn encode(&self) -> Value {
        Value::from(*self)
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        value.as_f64().ok_or_else(|| wire_error("expected a float"))
    }
}

impl Wire for String {
    fn encode(&self) -> Value {
        Value::from(self.clone())
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        match value {
            Value::String(text) => Ok(text.clone()),
            Value::Number(number) => Ok(number.to_string()),
            _ => Err(wire_error("expected a str")),
        }
    }
}

impl Wire for DateTime<Utc> {
    fn encode(&self) -> Value {
        json!({"__dt": isoformat(self)})
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let text = value
            .get("__dt")
            .and_then(Value::as_str)
            .or_else(|| value.as_str())
            .ok_or_else(|| wire_error("expected a datetime"))?;
        try_parse_date(text).ok_or_else(|| wire_error("malformed datetime"))
    }
}

impl<T: Wire> Wire for Option<T> {
    fn encode(&self) -> Value {
        self.as_ref().map(Wire::encode).unwrap_or(Value::Null)
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        if value.is_null() {
            Ok(None)
        } else {
            T::decode(value).map(Some)
        }
    }
}

fn tuple_items(value: &Value) -> Result<&Vec<Value>, WireError> {
    value
        .get("__tuple")
        .and_then(Value::as_array)
        .or_else(|| value.as_array())
        .ok_or_else(|| wire_error("expected a tuple"))
}

impl<T: Wire> Wire for Vec<T> {
    fn encode(&self) -> Value {
        json!({"__tuple": self.iter().map(Wire::encode).collect::<Vec<_>>()})
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        tuple_items(value)?.iter().map(T::decode).collect()
    }
}

impl<A: Wire, B: Wire> Wire for (A, B) {
    fn encode(&self) -> Value {
        json!({"__tuple": [self.0.encode(), self.1.encode()]})
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        match tuple_items(value)?.as_slice() {
            [first, second] => Ok((A::decode(first)?, B::decode(second)?)),
            _ => Err(wire_error("expected a pair")),
        }
    }
}

impl<A: Wire, B: Wire, C: Wire> Wire for (A, B, C) {
    fn encode(&self) -> Value {
        json!({"__tuple": [self.0.encode(), self.1.encode(), self.2.encode()]})
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        match tuple_items(value)?.as_slice() {
            [first, second, third] => Ok((A::decode(first)?, B::decode(second)?, C::decode(third)?)),
            _ => Err(wire_error("expected a triple")),
        }
    }
}

impl<T: Wire> Wire for BTreeMap<String, T> {
    fn encode(&self) -> Value {
        json!({"__dict": self.iter().map(|(key, item)| json!([key, item.encode()])).collect::<Vec<_>>()})
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let pairs = value
            .get("__dict")
            .and_then(Value::as_array)
            .ok_or_else(|| wire_error("expected a dict"))?;
        pairs
            .iter()
            .map(|pair| match pair.as_array().map(Vec::as_slice) {
                Some([key, item]) => Ok((String::decode(key)?, T::decode(item)?)),
                _ => Err(wire_error("malformed dict item")),
            })
            .collect()
    }
}

fn encode_enum(name: &str, value: &str) -> Value {
    json!({"__enum": name, "v": value})
}

fn enum_value<'a>(value: &'a Value) -> Result<&'a str, WireError> {
    value
        .get("v")
        .and_then(Value::as_str)
        .or_else(|| value.as_str())
        .ok_or_else(|| wire_error("expected an enum"))
}

impl Wire for TelegramChatKind {
    fn encode(&self) -> Value {
        encode_enum("TelegramChatKind", self.as_str())
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        enum_value(value)?
            .parse()
            .map_err(|_| wire_error("unknown TelegramChatKind"))
    }
}

impl Wire for TelegramMediaKind {
    fn encode(&self) -> Value {
        encode_enum("TelegramMediaKind", self.as_str())
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        enum_value(value)?
            .parse()
            .map_err(|_| wire_error("unknown TelegramMediaKind"))
    }
}

impl Wire for ChatRole {
    fn encode(&self) -> Value {
        encode_enum("ChatRole", self.as_str())
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        enum_value(value)?.parse().map_err(|_| wire_error("unknown ChatRole"))
    }
}

fn encoded_record(name: &str, fields: Vec<(&str, Value)>) -> Value {
    let fields: Map<String, Value> = fields.into_iter().map(|(key, value)| (key.to_owned(), value)).collect();
    json!({"__dc": name, "f": fields})
}

fn fields_of<'a>(value: &'a Value, name: &str) -> Result<&'a Map<String, Value>, WireError> {
    if value.get("__dc").and_then(Value::as_str) != Some(name) {
        return Err(wire_error(format!("expected {name}")));
    }
    value
        .get("f")
        .and_then(Value::as_object)
        .ok_or_else(|| wire_error(format!("malformed {name}")))
}

fn required<T: Wire>(fields: &Map<String, Value>, key: &str) -> Result<T, WireError> {
    T::decode(
        fields
            .get(key)
            .ok_or_else(|| wire_error(format!("missing field {key}")))?,
    )
}

fn optional<T: Wire>(fields: &Map<String, Value>, key: &str, default: T) -> Result<T, WireError> {
    match fields.get(key) {
        None => Ok(default),
        Some(value) => T::decode(value),
    }
}

impl Wire for FakeMedia {
    fn encode(&self) -> Value {
        encoded_record(
            "FakeMedia",
            vec![
                ("kind", self.kind.encode()),
                ("filename", self.filename.encode()),
                ("mime_type", self.mime_type.encode()),
                ("size_bytes", self.size_bytes.encode()),
            ],
        )
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let f = fields_of(value, "FakeMedia")?;
        Ok(Self {
            kind: required(f, "kind")?,
            filename: required(f, "filename")?,
            mime_type: required(f, "mime_type")?,
            size_bytes: required(f, "size_bytes")?,
        })
    }
}

impl Wire for FakeMessage {
    fn encode(&self) -> Value {
        encoded_record(
            "FakeMessage",
            vec![
                ("id", self.id.encode()),
                ("date", self.date.encode()),
                ("text", self.text.encode()),
                ("media", self.media.encode()),
                ("reactions", self.reactions.encode()),
                ("edit_date", self.edit_date.encode()),
                ("from_id", self.from_id.encode()),
                ("user_reactions", self.user_reactions.encode()),
            ],
        )
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let f = fields_of(value, "FakeMessage")?;
        Ok(Self {
            id: required(f, "id")?,
            date: required(f, "date")?,
            text: optional(f, "text", None)?,
            media: optional(f, "media", None)?,
            reactions: optional(f, "reactions", Vec::new())?,
            edit_date: optional(f, "edit_date", None)?,
            from_id: optional(f, "from_id", None)?,
            user_reactions: optional(f, "user_reactions", Vec::new())?,
        })
    }
}

impl Wire for FakeAdminRights {
    fn encode(&self) -> Value {
        encoded_record(
            "FakeAdminRights",
            super::model::ADMIN_RIGHT_NAMES
                .iter()
                .map(|name| (*name, Value::Bool(self.get(name))))
                .collect(),
        )
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let f = fields_of(value, "FakeAdminRights")?;
        let mut rights = FakeAdminRights::default();
        for name in super::model::ADMIN_RIGHT_NAMES {
            rights.set(name, optional(f, name, false)?);
        }
        Ok(rights)
    }
}

impl Wire for FakeChat {
    fn encode(&self) -> Value {
        encoded_record(
            "FakeChat",
            vec![
                ("id", self.id.encode()),
                ("kind", self.kind.encode()),
                ("title", self.title.encode()),
                ("about", self.about.encode()),
                ("creator", self.creator.encode()),
                ("pinned_message_id", self.pinned_message_id.encode()),
                ("muted", self.muted.encode()),
                ("archived", self.archived.encode()),
                ("last_message_id", self.last_message_id.encode()),
                ("last_message_at", self.last_message_at.encode()),
                ("broadcast", self.broadcast.encode()),
                ("role", self.role.encode()),
                ("admin_rights", self.admin_rights.encode()),
                ("participants_count", self.participants_count.encode()),
                ("pending_join_requests", self.pending_join_requests.encode()),
            ],
        )
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let f = fields_of(value, "FakeChat")?;
        Ok(Self {
            id: required(f, "id")?,
            kind: required(f, "kind")?,
            title: required(f, "title")?,
            about: optional(f, "about", String::new())?,
            creator: optional(f, "creator", false)?,
            pinned_message_id: optional(f, "pinned_message_id", None)?,
            muted: optional(f, "muted", false)?,
            archived: optional(f, "archived", false)?,
            last_message_id: optional(f, "last_message_id", 0)?,
            last_message_at: optional(f, "last_message_at", None)?,
            broadcast: optional(f, "broadcast", false)?,
            role: optional(f, "role", None)?,
            admin_rights: optional(f, "admin_rights", None)?,
            participants_count: optional(f, "participants_count", 0)?,
            pending_join_requests: optional(f, "pending_join_requests", 0)?,
        })
    }
}

impl Wire for FakeAuthorization {
    fn encode(&self) -> Value {
        encoded_record(
            "FakeAuthorization",
            vec![
                ("id", self.id.encode()),
                ("hash", self.hash.encode()),
                ("device_model", self.device_model.encode()),
                ("platform", self.platform.encode()),
                ("app_name", self.app_name.encode()),
                ("created_at", self.created_at.encode()),
                ("last_active_at", self.last_active_at.encode()),
                ("user_id", self.user_id.encode()),
            ],
        )
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let f = fields_of(value, "FakeAuthorization")?;
        Ok(Self {
            id: required(f, "id")?,
            hash: required(f, "hash")?,
            device_model: required(f, "device_model")?,
            platform: required(f, "platform")?,
            app_name: required(f, "app_name")?,
            created_at: required(f, "created_at")?,
            last_active_at: required(f, "last_active_at")?,
            user_id: optional(f, "user_id", super::people::DEFAULT_USER_ID)?,
        })
    }
}

impl Wire for FakeLoginToken {
    fn encode(&self) -> Value {
        encoded_record(
            "FakeLoginToken",
            vec![
                ("token", WireBytes(self.token.clone()).encode()),
                ("created_at", self.created_at.encode()),
                ("expires_at", self.expires_at.encode()),
                ("approved_authorization_id", self.approved_authorization_id.encode()),
            ],
        )
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let f = fields_of(value, "FakeLoginToken")?;
        Ok(Self {
            token: required::<WireBytes>(f, "token")?.0,
            created_at: required(f, "created_at")?,
            expires_at: required(f, "expires_at")?,
            approved_authorization_id: optional(f, "approved_authorization_id", None)?,
        })
    }
}

impl Wire for DocumentUpload {
    /// Path sources travel as bytes; an unreadable path encodes as empty bytes (use `encode_upload` to fail).
    fn encode(&self) -> Value {
        encode_upload(self).unwrap_or_else(|_| upload_value(self, Vec::new()))
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let f = fields_of(value, "DocumentUpload")?;
        Ok(Self {
            source: DocumentSource::Bytes(required::<WireBytes>(f, "source")?.0),
            filename: required(f, "filename")?,
            mime_type: optional(f, "mime_type", None)?,
            kind: optional(f, "kind", None)?,
        })
    }
}

fn upload_value(document: &DocumentUpload, data: Vec<u8>) -> Value {
    encoded_record(
        "DocumentUpload",
        vec![
            ("source", WireBytes(data).encode()),
            ("filename", document.filename.encode()),
            ("mime_type", document.mime_type.encode()),
            ("kind", document.kind.encode()),
        ],
    )
}

/// `encode(DocumentUpload)`: uploads travel as bytes.
pub fn encode_upload(document: &DocumentUpload) -> Result<Value, DomainError> {
    let data = match &document.source {
        DocumentSource::Bytes(data) => data.clone(),
        DocumentSource::Path(path) => std::fs::read(path).map_err(super::model::io_error)?,
    };
    Ok(upload_value(document, data))
}

impl Wire for TelegramAccount {
    fn encode(&self) -> Value {
        encoded_record(
            "TelegramAccount",
            vec![
                ("user_id", self.user_id.encode()),
                ("display_name", self.display_name.encode()),
                ("username", self.username.encode()),
                ("phone_masked", self.phone_masked.encode()),
                ("premium", self.premium.encode()),
            ],
        )
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let f = fields_of(value, "TelegramAccount")?;
        Ok(Self {
            user_id: required(f, "user_id")?,
            display_name: required(f, "display_name")?,
            username: optional(f, "username", None)?,
            phone_masked: optional(f, "phone_masked", None)?,
            premium: optional(f, "premium", false)?,
        })
    }
}

impl Wire for FakeTelegramOptions {
    fn encode(&self) -> Value {
        encoded_record(
            "FakeTelegramOptions",
            vec![
                ("manual_login", self.manual_login.encode()),
                ("two_factor", self.two_factor.encode()),
                ("session_too_new", self.session_too_new.encode()),
                ("device_model", self.device_model.encode()),
                ("platform", self.platform.encode()),
                ("app_name", self.app_name.encode()),
                ("auto_approve_seconds", self.auto_approve_seconds.encode()),
                ("qr_ttl_seconds", self.qr_ttl_seconds.encode()),
                ("poll_interval_seconds", self.poll_interval_seconds.encode()),
                ("account", self.account.encode()),
            ],
        )
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let f = fields_of(value, "FakeTelegramOptions")?;
        let defaults = FakeTelegramOptions::default();
        Ok(Self {
            manual_login: optional(f, "manual_login", defaults.manual_login)?,
            two_factor: optional(f, "two_factor", defaults.two_factor)?,
            session_too_new: optional(f, "session_too_new", defaults.session_too_new)?,
            device_model: optional(f, "device_model", defaults.device_model)?,
            platform: optional(f, "platform", defaults.platform)?,
            app_name: optional(f, "app_name", defaults.app_name)?,
            auto_approve_seconds: optional(f, "auto_approve_seconds", defaults.auto_approve_seconds)?,
            qr_ttl_seconds: optional(f, "qr_ttl_seconds", defaults.qr_ttl_seconds)?,
            poll_interval_seconds: optional(f, "poll_interval_seconds", defaults.poll_interval_seconds)?,
            account: optional(f, "account", defaults.account)?,
        })
    }
}

impl Wire for FakeParticipant {
    fn encode(&self) -> Value {
        encoded_record(
            "FakeParticipant",
            vec![
                ("user_id", self.user_id.encode()),
                ("role", self.role.encode()),
                ("date", self.date.encode()),
                ("admin_rights", self.admin_rights.encode()),
                ("inviter_id", self.inviter_id.encode()),
                ("promoted_by", self.promoted_by.encode()),
                ("contact", self.contact.encode()),
            ],
        )
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let f = fields_of(value, "FakeParticipant")?;
        Ok(Self {
            user_id: required(f, "user_id")?,
            role: required(f, "role")?,
            date: required(f, "date")?,
            admin_rights: optional(f, "admin_rights", None)?,
            inviter_id: optional(f, "inviter_id", None)?,
            promoted_by: optional(f, "promoted_by", None)?,
            contact: optional(f, "contact", false)?,
        })
    }
}

impl Wire for FakeInvite {
    fn encode(&self) -> Value {
        encoded_record(
            "FakeInvite",
            vec![
                ("hash", self.hash.encode()),
                ("chat_id", self.chat_id.encode()),
                ("admin_id", self.admin_id.encode()),
                ("date", self.date.encode()),
                ("title", self.title.encode()),
                ("request_needed", self.request_needed.encode()),
                ("expire_date", self.expire_date.encode()),
                ("usage_limit", self.usage_limit.encode()),
                ("usage", self.usage.encode()),
                ("requested", self.requested.encode()),
                ("revoked", self.revoked.encode()),
            ],
        )
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let f = fields_of(value, "FakeInvite")?;
        Ok(Self {
            hash: required(f, "hash")?,
            chat_id: required(f, "chat_id")?,
            admin_id: required(f, "admin_id")?,
            date: required(f, "date")?,
            title: optional(f, "title", None)?,
            request_needed: optional(f, "request_needed", false)?,
            expire_date: optional(f, "expire_date", None)?,
            usage_limit: optional(f, "usage_limit", None)?,
            usage: optional(f, "usage", 0)?,
            requested: optional(f, "requested", 0)?,
            revoked: optional(f, "revoked", false)?,
        })
    }
}

impl Wire for FakeInviteCheck {
    fn encode(&self) -> Value {
        encoded_record(
            "FakeInviteCheck",
            vec![
                ("already_member", self.already_member.encode()),
                ("title", self.title.encode()),
                ("about", self.about.encode()),
                ("broadcast", self.broadcast.encode()),
                ("request_needed", self.request_needed.encode()),
                ("participants_count", self.participants_count.encode()),
                ("chat_id", self.chat_id.encode()),
            ],
        )
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let f = fields_of(value, "FakeInviteCheck")?;
        Ok(Self {
            already_member: required(f, "already_member")?,
            title: required(f, "title")?,
            about: optional(f, "about", String::new())?,
            broadcast: optional(f, "broadcast", false)?,
            request_needed: optional(f, "request_needed", false)?,
            participants_count: optional(f, "participants_count", 0)?,
            chat_id: optional(f, "chat_id", None)?,
        })
    }
}

impl Wire for FakeInviteImporter {
    fn encode(&self) -> Value {
        encoded_record(
            "FakeInviteImporter",
            vec![
                ("user_id", self.user_id.encode()),
                ("date", self.date.encode()),
                ("requested", self.requested.encode()),
                ("invite_hash", self.invite_hash.encode()),
                ("approved_by", self.approved_by.encode()),
                ("contact", self.contact.encode()),
                ("about", self.about.encode()),
            ],
        )
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let f = fields_of(value, "FakeInviteImporter")?;
        Ok(Self {
            user_id: required(f, "user_id")?,
            date: required(f, "date")?,
            requested: required(f, "requested")?,
            invite_hash: optional(f, "invite_hash", None)?,
            approved_by: optional(f, "approved_by", None)?,
            contact: optional(f, "contact", false)?,
            about: optional(f, "about", None)?,
        })
    }
}

impl Wire for FakePerson {
    fn encode(&self) -> Value {
        encoded_record(
            "FakePerson",
            vec![
                ("user_id", self.user_id.encode()),
                ("short", self.short.encode()),
                ("name", self.name.encode()),
                ("username", self.username.encode()),
                ("phone", self.phone.encode()),
                ("contacts", self.contacts.encode()),
                ("photo", self.photo.encode()),
            ],
        )
    }
    fn decode(value: &Value) -> Result<Self, WireError> {
        let f = fields_of(value, "FakePerson")?;
        Ok(Self {
            user_id: required(f, "user_id")?,
            short: required(f, "short")?,
            name: required(f, "name")?,
            username: required(f, "username")?,
            phone: required(f, "phone")?,
            contacts: optional(f, "contacts", Vec::new())?,
            photo: optional(f, "photo", true)?,
        })
    }
}

/// The error class name a domain error code stands for on the wire (the client picks the subclass by it).
fn error_class(code: &str) -> &'static str {
    match code {
        "storage_unavailable" => "StorageUnavailableError",
        "validation_failed" => "ValidationFailedError",
        "telegram_flood_wait" => "TelegramFloodWaitError",
        "integrity_failed" => "IntegrityError",
        code if code.starts_with("telegram_") => "TelegramAccountError",
        _ => "DomainError",
    }
}

pub fn encode_error(error: &DomainError) -> Value {
    json!({
        "class": error_class(&error.code),
        "code": error.code,
        "message": error.message,
        "details": Value::Object(error.details.clone()),
    })
}

pub fn decode_error(payload: &Value) -> DomainError {
    let text = |key: &str| match payload.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    let details = payload
        .get("details")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    domain_error(&text("code"), &text("message"), details)
}

fn protocol_error(error: WireError) -> DomainError {
    domain_error(
        "fake_server_error",
        &format!("Malformed fake Telegram value: {error}"),
        Map::new(),
    )
}

// server ---------------------------------------------------------------------------------------------------------

/// Why a remote call failed on the server.
#[derive(Debug)]
pub enum CallError {
    Domain(DomainError),
    Forbidden(String),
    BadArguments(String),
}

impl From<DomainError> for CallError {
    fn from(error: DomainError) -> Self {
        Self::Domain(error)
    }
}

impl From<WireError> for CallError {
    fn from(error: WireError) -> Self {
        Self::BadArguments(error.0)
    }
}

/// Positional and keyword arguments bound by parameter name or position.
struct CallArgs {
    args: Vec<Value>,
    kwargs: Map<String, Value>,
}

impl CallArgs {
    fn raw(&self, position: Option<usize>, name: &str) -> Option<&Value> {
        position
            .and_then(|index| self.args.get(index))
            .or_else(|| self.kwargs.get(name))
    }

    fn req<T: Wire>(&self, position: Option<usize>, name: &str) -> Result<T, CallError> {
        let value = self
            .raw(position, name)
            .ok_or_else(|| CallError::BadArguments(format!("missing argument {name}")))?;
        Ok(T::decode(value)?)
    }

    fn or<T: Wire>(&self, position: Option<usize>, name: &str, default: T) -> Result<T, CallError> {
        match self.raw(position, name) {
            None => Ok(default),
            Some(value) => Ok(T::decode(value)?),
        }
    }

    fn actor(&self) -> Result<Option<i64>, CallError> {
        self.or(None, "actor", None)
    }
}

/// `resolve_account(ref)`: an id, a name or None.
fn reference_of(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(other) => Some(other.to_string()),
    }
}

fn dispatch(cloud: &dyn FakeCloud, method: &str, a: &CallArgs) -> Result<Value, CallError> {
    let value = match method {
        "authorizations" => cloud.authorizations(a.or(None, "user_id", None)?)?.encode(),
        "authorization" => cloud
            .authorization(&a.req::<String>(Some(0), "authorization_id")?)?
            .encode(),
        "create_authorization" => {
            let options: FakeTelegramOptions = a.req(Some(0), "options")?;
            cloud
                .create_authorization(&options, a.or(None, "user_id", None)?)?
                .encode()
        }
        "remove_authorization" => {
            let id: Option<String> = a.or(None, "authorization_id", None)?;
            cloud
                .remove_authorization(
                    id.as_deref(),
                    a.or(None, "authorization_hash", None)?,
                    a.or(None, "user_id", None)?,
                )?
                .encode()
        }
        "touch_authorization" => cloud
            .touch_authorization(&a.req::<String>(Some(0), "authorization_id")?)?
            .encode(),
        "issue_login_token" => cloud.issue_login_token(&a.req(Some(0), "options")?)?.encode(),
        "login_token" => cloud.login_token(&a.req::<WireBytes>(Some(0), "token")?.0)?.encode(),
        "approve_login_token" => {
            let token: WireBytes = a.req(Some(0), "token")?;
            cloud
                .approve_login_token(&token.0, &a.req::<String>(Some(1), "approver_id")?)?
                .encode()
        }
        "approve_pending_logins" => cloud.approve_pending_logins()?.encode(),
        "claim_login_token" => cloud
            .claim_login_token(&a.req::<WireBytes>(Some(0), "token")?.0)?
            .encode(),
        "discard_login_token" => cloud
            .discard_login_token(&a.req::<WireBytes>(Some(0), "token")?.0)?
            .encode(),
        "dialogs" => cloud.dialogs(a.actor()?)?.encode(),
        "chat" => cloud.chat(a.req(Some(0), "chat_id")?, a.actor()?)?.encode(),
        "read_chat" => cloud.read_chat(a.req(Some(0), "chat_id")?, a.actor()?)?.encode(),
        "message" => cloud
            .message(a.req(Some(0), "chat_id")?, a.req(Some(1), "message_id")?, a.actor()?)?
            .encode(),
        "last_message_id" => cloud.last_message_id(a.req(Some(0), "chat_id")?, a.actor()?)?.encode(),
        "create_channel" => {
            let title: String = a.req(Some(0), "title")?;
            let about: String = a.or(Some(1), "about", String::new())?;
            cloud
                .create_channel(&title, &about, a.or(None, "creator", true)?, a.actor()?)?
                .encode()
        }
        "update_chat" => cloud
            .update_chat(
                a.req(Some(0), "chat_id")?,
                a.or(None, "muted", None)?,
                a.or(None, "archived", None)?,
                a.actor()?,
            )?
            .encode(),
        "add_to_folder" => {
            let title: String = a.req(Some(0), "title")?;
            let chat_ids: Vec<i64> = a.req(Some(1), "chat_ids")?;
            cloud.add_to_folder(&title, &chat_ids, a.actor()?)?.encode()
        }
        "folders" => cloud.folders(a.actor()?)?.encode(),
        "post_message" => {
            let options = PostMessageOptions {
                text: a.or(None, "text", None)?,
                document: a.or(None, "document", None)?,
                pin: a.or(None, "pin", false)?,
                date: a.or(None, "date", None)?,
            };
            cloud
                .post_message(a.req(Some(0), "chat_id")?, &options, a.actor()?)?
                .encode()
        }
        "edit_message" => {
            let text: Option<String> = a.or(None, "text", None)?;
            let document: Option<DocumentUpload> = a.or(None, "document", None)?;
            cloud
                .edit_message(
                    a.req(Some(0), "chat_id")?,
                    a.req(Some(1), "message_id")?,
                    text.as_deref(),
                    document.as_ref(),
                    a.actor()?,
                )?
                .encode()
        }
        "delete_messages" => {
            let ids: Vec<i64> = a.req(Some(1), "message_ids")?;
            cloud
                .delete_messages(a.req(Some(0), "chat_id")?, &ids, a.actor()?)?
                .encode()
        }
        "set_reaction" => {
            let emoji: String = a.req(Some(2), "emoji")?;
            cloud
                .set_reaction(
                    a.req(Some(0), "chat_id")?,
                    a.req(Some(1), "message_id")?,
                    &emoji,
                    a.actor()?,
                )?
                .encode()
        }
        "pin_message" => cloud
            .pin_message(
                a.req(Some(0), "chat_id")?,
                a.or(Some(1), "message_id", None)?,
                a.actor()?,
            )?
            .encode(),
        "people" => cloud.people()?.encode(),
        "person" => cloud.person(a.req(Some(0), "user_id")?)?.encode(),
        "account" => cloud.account(a.or(Some(0), "user_id", None)?)?.encode(),
        "resolve_account" => cloud
            .resolve_account(reference_of(a.raw(Some(0), "ref")).as_deref())?
            .encode(),
        "account_for_phone" => cloud.account_for_phone(&a.req::<String>(Some(0), "phone")?)?.encode(),
        "add_account" => {
            let short: String = a.req(Some(0), "short")?;
            let options = AddAccountOptions {
                name: a.or(None, "name", None)?,
                username: a.or(None, "username", None)?,
                phone: a.or(None, "phone", None)?,
                contacts: a.or(None, "contacts", Vec::new())?,
                photo: a.or(None, "photo", true)?,
            };
            cloud.add_account(&short, &options)?.encode()
        }
        "add_contact" => cloud
            .add_contact(a.req(Some(0), "user_id")?, a.req(Some(1), "contact_id")?)?
            .encode(),
        "profile_photo" => cloud
            .profile_photo(a.or(Some(0), "user_id", None)?)?
            .map(WireBytes)
            .encode(),
        "participants" => cloud.participants(a.req(Some(0), "chat_id")?, a.actor()?)?.encode(),
        "invite_to_channel" => {
            let ids: Vec<i64> = a.req(Some(1), "user_ids")?;
            cloud
                .invite_to_channel(a.req(Some(0), "chat_id")?, &ids, a.actor()?)?
                .encode()
        }
        "edit_admin" => {
            let rights: Option<FakeAdminRights> = a.or(Some(2), "rights", None)?;
            cloud
                .edit_admin(
                    a.req(Some(0), "chat_id")?,
                    a.req(Some(1), "user_id")?,
                    rights.as_ref(),
                    a.actor()?,
                )?
                .encode()
        }
        "edit_banned" => cloud
            .edit_banned(
                a.req(Some(0), "chat_id")?,
                a.req(Some(1), "user_id")?,
                a.or(None, "view_messages", true)?,
                a.or(None, "until", None)?,
                a.actor()?,
            )?
            .encode(),
        "leave_channel" => cloud.leave_channel(a.req(Some(0), "chat_id")?, a.actor()?)?.encode(),
        "delete_channel" => cloud.delete_channel(a.req(Some(0), "chat_id")?, a.actor()?)?.encode(),
        "export_chat_invite" => {
            let options = ExportInviteOptions {
                request_needed: a.or(None, "request_needed", false)?,
                expire_date: a.or(None, "expire_date", None)?,
                usage_limit: a.or(None, "usage_limit", None)?,
                title: a.or(None, "title", None)?,
            };
            cloud
                .export_chat_invite(a.req(Some(0), "chat_id")?, &options, a.actor()?)?
                .encode()
        }
        "revoke_chat_invite" => {
            let invite_hash: String = a.req(Some(1), "invite_hash")?;
            cloud
                .revoke_chat_invite(a.req(Some(0), "chat_id")?, &invite_hash, a.actor()?)?
                .encode()
        }
        "chat_invites" => cloud
            .chat_invites(a.req(Some(0), "chat_id")?, a.or(None, "revoked", false)?, a.actor()?)?
            .encode(),
        "check_chat_invite" => cloud
            .check_chat_invite(&a.req::<String>(Some(0), "invite_hash")?, a.actor()?)?
            .encode(),
        "import_chat_invite" => cloud
            .import_chat_invite(&a.req::<String>(Some(0), "invite_hash")?, a.actor()?)?
            .encode(),
        "invite_importers" => {
            let invite_hash: Option<String> = a.or(None, "invite_hash", None)?;
            cloud
                .invite_importers(
                    a.req(Some(0), "chat_id")?,
                    a.or(None, "requested", false)?,
                    invite_hash.as_deref(),
                    a.actor()?,
                )?
                .encode()
        }
        "join_requests" => {
            let invite_hash: Option<String> = a.or(None, "invite_hash", None)?;
            cloud
                .join_requests(a.req(Some(0), "chat_id")?, invite_hash.as_deref(), a.actor()?)?
                .encode()
        }
        "hide_join_request" => cloud
            .hide_join_request(
                a.req(Some(0), "chat_id")?,
                a.req(Some(1), "user_id")?,
                a.req(None, "approved")?,
                a.actor()?,
            )?
            .encode(),
        "inject_fault" => cloud
            .inject_fault(&a.req::<String>(Some(0), "kind")?, a.req(None, "seconds")?)?
            .encode(),
        "clear_fault" => cloud.clear_fault()?.encode(),
        "active_fault" => cloud.active_fault()?.encode(),
        "chat_signature" => cloud.chat_signature(a.req(Some(0), "chat_id")?, a.actor()?)?.encode(),
        "ensure_ready" => cloud.ensure_ready()?.encode(),
        other => return Err(CallError::Forbidden(other.to_owned())),
    };
    Ok(value)
}

fn lock_state<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Serves one directory. Calls run under the directory's file lock, so local processes can share it too;
/// a client lease (`locked()` on the remote side) serializes multi-call sections across remote clients.
pub struct FakeTelegramServer {
    pub cloud: FakeTelegramCloud,
    lease: Mutex<Option<(String, Instant)>>,
    changed: Condvar,
}

impl FakeTelegramServer {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            cloud: FakeTelegramCloud::new(directory),
            lease: Mutex::new(None),
            changed: Condvar::new(),
        }
    }

    /// Blocking: waits for another client's lease.
    pub fn call(
        &self,
        method: &str,
        args: Vec<Value>,
        kwargs: Map<String, Value>,
        lease: Option<&str>,
    ) -> Result<Value, CallError> {
        if !REMOTE_METHODS.contains(&method) {
            return Err(CallError::Forbidden(method.to_owned()));
        }
        self.enter(lease);
        let _lock = self.cloud.locked()?;
        dispatch(&self.cloud as &dyn FakeCloud, method, &CallArgs { args, kwargs })
    }

    pub fn acquire(&self) -> String {
        let token = uuid::Uuid::new_v4().simple().to_string();
        let mut lease = lock_state(&self.lease);
        while lease.as_ref().is_some_and(|(_, until)| *until > Instant::now()) {
            lease = self
                .changed
                .wait_timeout(lease, Duration::from_millis(500))
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
        *lease = Some((token.clone(), Instant::now() + Duration::from_secs_f64(LEASE_SECONDS)));
        token
    }

    pub fn release(&self, token: &str) {
        let mut lease = lock_state(&self.lease);
        if lease.as_ref().is_some_and(|(owner, _)| owner == token) {
            *lease = None;
            self.changed.notify_all();
        }
    }

    pub fn document(&self, chat_id: i64, message_id: i64, actor: Option<i64>) -> Result<PathBuf, DomainError> {
        let _lock = self.cloud.locked()?;
        self.cloud.document_path(chat_id, message_id, actor)
    }

    fn enter(&self, lease: Option<&str>) {
        let mut current = lock_state(&self.lease);
        while current
            .as_ref()
            .is_some_and(|(owner, until)| Some(owner.as_str()) != lease && *until > Instant::now())
        {
            current = self
                .changed
                .wait_timeout(current, Duration::from_millis(500))
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
        if let Some((owner, until)) = current.as_mut()
            && Some(owner.as_str()) == lease
        {
            *until = Instant::now() + Duration::from_secs_f64(LEASE_SECONDS);
        }
    }
}

/// A bound `fake-telegram-serve` listener.
pub struct FakeTelegramHttpServer {
    listener: TcpListener,
    backend: Arc<FakeTelegramServer>,
}

impl FakeTelegramHttpServer {
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn port(&self) -> u16 {
        self.local_addr().map(|address| address.port()).unwrap_or(0)
    }

    pub fn backend(&self) -> Arc<FakeTelegramServer> {
        Arc::clone(&self.backend)
    }

    /// Accepts connections until the task is dropped or aborted.
    pub async fn serve_forever(self) -> std::io::Result<()> {
        loop {
            let (stream, _) = self.listener.accept().await?;
            let backend = Arc::clone(&self.backend);
            tokio::spawn(async move {
                if let Err(error) = handle_connection(stream, backend).await {
                    tracing::debug!(target: LOG_TARGET, "fake-telegram connection ended: {error}");
                }
            });
        }
    }
}

pub async fn make_http_server(
    directory: impl Into<PathBuf>,
    host: &str,
    port: u16,
) -> std::io::Result<FakeTelegramHttpServer> {
    let listener = TcpListener::bind((host, port)).await?;
    Ok(FakeTelegramHttpServer {
        listener,
        backend: Arc::new(FakeTelegramServer::new(directory)),
    })
}

/// `fake-telegram-serve`: bind (default host `127.0.0.1`, port 0 picks one), report the port, serve forever.
pub async fn serve(
    directory: impl Into<PathBuf>,
    host: &str,
    port: u16,
    on_ready: Option<Box<dyn FnOnce(u16) + Send>>,
) -> std::io::Result<()> {
    let server = make_http_server(directory, host, port).await?;
    if let Some(on_ready) = on_ready {
        on_ready(server.port());
    }
    server.serve_forever().await
}

struct Request {
    method: String,
    path: String,
    query: String,
    body: Vec<u8>,
}

enum Incoming {
    Request(Request),
    TooLarge,
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        403 => "Forbidden",
        404 => "Not Found",
        411 => "Length Required",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    }
}

async fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<Incoming>> {
    let mut buffer = Vec::with_capacity(4096);
    let header_end = loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "headers too large",
            ));
        }
        let mut chunk = [0_u8; 4096];
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Ok(None);
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut rest = buffer[header_end + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let target = parts.next().unwrap_or("/").to_owned();
    let mut headers: HashMap<String, String> = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path.to_owned(), query.to_owned()),
        None => (target.clone(), String::new()),
    };
    let chunked = headers
        .get("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
    let body = if chunked {
        match read_chunked(stream, rest).await? {
            Some(body) => body,
            None => return Ok(Some(Incoming::TooLarge)),
        }
    } else {
        let length: i64 = headers
            .get("content-length")
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        if length < 0 || length as u64 > MAX_REQUEST_BYTES {
            return Ok(Some(Incoming::TooLarge));
        }
        let length = length as usize;
        if rest.len() < length {
            let start = rest.len();
            rest.resize(length, 0);
            stream.read_exact(&mut rest[start..]).await?;
        }
        rest.truncate(length);
        rest
    };
    Ok(Some(Incoming::Request(Request {
        method,
        path,
        query,
        body,
    })))
}

async fn read_chunked(stream: &mut TcpStream, mut pending: Vec<u8>) -> std::io::Result<Option<Vec<u8>>> {
    let mut body = Vec::new();
    loop {
        let line_end = loop {
            if let Some(position) = pending.windows(2).position(|window| window == b"\r\n") {
                break position;
            }
            let mut chunk = [0_u8; 4096];
            let read = stream.read(&mut chunk).await?;
            if read == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            pending.extend_from_slice(&chunk[..read]);
        };
        let size_text = String::from_utf8_lossy(&pending[..line_end]).into_owned();
        let size = u64::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad chunk size"))?;
        pending.drain(..line_end + 2);
        if size == 0 {
            return Ok(Some(body));
        }
        if body.len() as u64 + size > MAX_REQUEST_BYTES {
            return Ok(None);
        }
        let needed = size as usize + 2;
        while pending.len() < needed {
            let mut chunk = [0_u8; 65536];
            let read = stream.read(&mut chunk).await?;
            if read == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            pending.extend_from_slice(&chunk[..read]);
        }
        body.extend_from_slice(&pending[..size as usize]);
        pending.drain(..needed);
    }
}

async fn send_json(stream: &mut TcpStream, status: u16, payload: &Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reason_phrase(status),
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&body).await?;
    stream.flush().await
}

fn error_payload(class: &str, code: &str, message: &str) -> Value {
    json!({"error": {"class": class, "code": code, "message": message}})
}

async fn handle_connection(mut stream: TcpStream, backend: Arc<FakeTelegramServer>) -> std::io::Result<()> {
    let request = match read_request(&mut stream).await? {
        None => return Ok(()),
        Some(Incoming::TooLarge) => {
            return send_json(
                &mut stream,
                413,
                &error_payload("ValidationFailedError", "too_large", "too large"),
            )
            .await;
        }
        Some(Incoming::Request(request)) => request,
    };
    tracing::debug!(target: LOG_TARGET, "fake-telegram {} {}", request.method, request.path);
    match request.method.as_str() {
        "POST" => handle_post(&mut stream, backend, request).await,
        "GET" => handle_get(&mut stream, backend, request).await,
        _ => {
            send_json(
                &mut stream,
                404,
                &error_payload("DomainError", "not_found", "not found"),
            )
            .await
        }
    }
}

async fn handle_post(
    stream: &mut TcpStream,
    backend: Arc<FakeTelegramServer>,
    request: Request,
) -> std::io::Result<()> {
    let payload: Value = if request.body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(&request.body) {
            Ok(payload) => payload,
            Err(_) => {
                return send_json(
                    stream,
                    500,
                    &error_payload("DomainError", "fake_server_error", "JSONDecodeError"),
                )
                .await;
            }
        }
    };
    let path = request.path;
    let outcome = tokio::task::spawn_blocking(move || -> Result<Value, CallError> {
        match path.as_str() {
            "/lease" => Ok(json!({"lease": backend.acquire()})),
            "/release" => {
                let token = match payload.get("lease") {
                    Some(Value::String(token)) => token.clone(),
                    Some(other) => other.to_string(),
                    None => "None".to_owned(),
                };
                backend.release(&token);
                Ok(json!({"ok": true}))
            }
            "/call" => {
                let method = match payload.get("method") {
                    Some(Value::String(method)) => method.clone(),
                    _ => return Err(CallError::BadArguments("missing method".to_owned())),
                };
                let args = payload
                    .get("args")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let kwargs = payload
                    .get("kwargs")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let lease = payload.get("lease").and_then(Value::as_str).map(str::to_owned);
                let result = backend.call(&method, args, kwargs, lease.as_deref())?;
                Ok(json!({"result": result}))
            }
            _ => Err(CallError::Forbidden(String::new())),
        }
    })
    .await;
    match outcome {
        Ok(Ok(body)) => send_json(stream, 200, &body).await,
        Ok(Err(CallError::Domain(error))) => send_json(stream, 200, &json!({"error": encode_error(&error)})).await,
        Ok(Err(CallError::Forbidden(method))) if method.is_empty() => {
            send_json(stream, 404, &error_payload("DomainError", "not_found", "not found")).await
        }
        Ok(Err(CallError::Forbidden(_))) => {
            send_json(
                stream,
                403,
                &error_payload("DomainError", "method_not_allowed", "forbidden"),
            )
            .await
        }
        Ok(Err(CallError::BadArguments(message))) => {
            tracing::error!(target: LOG_TARGET, "fake-telegram call failed: {message}");
            send_json(
                stream,
                500,
                &error_payload("DomainError", "fake_server_error", "TypeError"),
            )
            .await
        }
        Err(error) => {
            tracing::error!(target: LOG_TARGET, "fake-telegram call failed: {error}");
            send_json(
                stream,
                500,
                &error_payload("DomainError", "fake_server_error", "JoinError"),
            )
            .await
        }
    }
}

async fn handle_get(stream: &mut TcpStream, backend: Arc<FakeTelegramServer>, request: Request) -> std::io::Result<()> {
    if request.path == "/health" {
        return send_json(stream, 200, &json!({"ok": true})).await;
    }
    if request.path != "/document" {
        return send_json(stream, 404, &error_payload("DomainError", "not_found", "not found")).await;
    }
    let query: HashMap<String, String> = url::form_urlencoded::parse(request.query.as_bytes())
        .into_owned()
        .collect();
    let number = |key: &str| query.get(key).and_then(|value| value.trim().parse::<i64>().ok());
    let (Some(chat_id), Some(message_id)) = (number("chat_id"), number("message_id")) else {
        return send_json(
            stream,
            500,
            &error_payload("DomainError", "fake_server_error", "KeyError"),
        )
        .await;
    };
    let actor = number("actor");
    let resolved = tokio::task::spawn_blocking(move || backend.document(chat_id, message_id, actor)).await;
    let path = match resolved {
        Ok(Ok(path)) => path,
        Ok(Err(error)) => return send_json(stream, 200, &json!({"error": encode_error(&error)})).await,
        Err(_) => {
            return send_json(
                stream,
                500,
                &error_payload("DomainError", "fake_server_error", "JoinError"),
            )
            .await;
        }
    };
    let mut file = tokio::fs::File::open(&path).await?;
    let size = file.metadata().await?.len();
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await?;
    let mut chunk = vec![0_u8; IO_CHUNK_BYTES];
    loop {
        let read = file.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        stream.write_all(&chunk[..read]).await?;
    }
    stream.flush().await
}

// client ---------------------------------------------------------------------------------------------------------

/// Drop-in for `FakeTelegramCloud` backed by `fake-telegram-serve`. Documents are downloaded into `cache_dir` on
/// demand (`document_path` returns a local file, as the directory-backed cloud does).
///
/// Blocking like the directory cloud: it drives its own small tokio runtime, so call it from blocking threads
/// (`FakeTelegramSession::run`), never directly from async code.
pub struct RemoteFakeTelegramCloud {
    pub url: String,
    pub root: PathBuf,
    clock: Clock,
    timeout: Duration,
    client: reqwest::Client,
    runtime: Option<tokio::runtime::Runtime>,
    leases: Mutex<HashMap<ThreadId, String>>,
}

struct RemoteLease<'a> {
    cloud: &'a RemoteFakeTelegramCloud,
    lease: String,
}

impl Drop for RemoteLease<'_> {
    fn drop(&mut self) {
        lock_state(&self.cloud.leases).remove(&thread::current().id());
        let _ = self.cloud.post("/release", &json!({"lease": self.lease}));
    }
}

fn unreachable_remote() -> DomainError {
    missing_remote()
}

impl RemoteFakeTelegramCloud {
    pub fn new(url: &str, cache_dir: impl Into<PathBuf>) -> Result<Self, DomainError> {
        Self::with_options(url, cache_dir, system_clock(), 600.0)
    }

    pub fn with_options(
        url: &str,
        cache_dir: impl Into<PathBuf>,
        clock: Clock,
        timeout_seconds: f64,
    ) -> Result<Self, DomainError> {
        let timeout = Duration::from_secs_f64(timeout_seconds.max(0.001));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("bento-fake-telegram-client")
            .enable_all()
            .build()
            .map_err(super::model::io_error)?;
        let client = crate::http_client::client_builder()
            .timeout(timeout)
            .build()
            .map_err(|_| unreachable_remote())?;
        Ok(Self {
            url: url.trim_end_matches('/').to_owned(),
            root: cache_dir.into(),
            clock,
            timeout,
            client,
            runtime: Some(runtime),
            leases: Mutex::new(HashMap::new()),
        })
    }

    fn block_on<F: std::future::Future>(&self, future: F) -> Result<F::Output, DomainError> {
        let runtime = self.runtime.as_ref().ok_or_else(unreachable_remote)?;
        Ok(runtime.block_on(future))
    }

    fn current_lease(&self) -> Option<String> {
        lock_state(&self.leases).get(&thread::current().id()).cloned()
    }

    /// One POST of the protocol; an `error` member becomes the domain error it encodes.
    pub fn post(&self, path: &str, payload: &Value) -> Result<Map<String, Value>, DomainError> {
        let body = serde_json::to_vec(payload).map_err(|_| unreachable_remote())?;
        let url = format!("{}{}", self.url, path);
        let request = self
            .client
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .timeout(self.timeout)
            .body(body);
        let bytes = self.block_on(async move {
            let response = request.send().await?;
            response.bytes().await
        })?;
        let bytes = bytes.map_err(|_| unreachable_remote())?;
        let result: Value = if bytes.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&bytes).map_err(|_| unreachable_remote())?
        };
        let Value::Object(result) = result else {
            return Err(unreachable_remote());
        };
        if let Some(error) = result.get("error") {
            return Err(decode_error(error));
        }
        Ok(result)
    }

    fn invoke<T: Wire>(&self, method: &str, args: Vec<Value>, kwargs: Vec<(&str, Value)>) -> Result<T, DomainError> {
        let kwargs: Map<String, Value> = kwargs.into_iter().map(|(key, value)| (key.to_owned(), value)).collect();
        let payload = json!({
            "method": method,
            "args": args,
            "kwargs": kwargs,
            "lease": self.current_lease(),
        });
        let result = self.post("/call", &payload)?;
        T::decode(result.get("result").unwrap_or(&Value::Null)).map_err(protocol_error)
    }

    fn actor_kw(actor: Option<i64>) -> (&'static str, Value) {
        ("actor", actor.encode())
    }

    fn fetch_document(&self, url: String, staged: &Path) -> Result<(), DomainError> {
        let request = self.client.get(url).timeout(self.timeout);
        let staged = staged.to_path_buf();
        self.block_on(async move {
            let mut response = request.send().await.map_err(|_| unreachable_remote())?;
            let is_json = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with("application/json"));
            if is_json {
                let bytes = response.bytes().await.map_err(|_| unreachable_remote())?;
                let payload: Value = serde_json::from_slice(&bytes).map_err(|_| unreachable_remote())?;
                return Err(payload
                    .get("error")
                    .map(decode_error)
                    .unwrap_or_else(unreachable_remote));
            }
            let mut handle = std::fs::File::create(&staged).map_err(super::model::io_error)?;
            while let Some(chunk) = response.chunk().await.map_err(|_| unreachable_remote())? {
                handle.write_all(&chunk).map_err(super::model::io_error)?;
            }
            handle.flush().map_err(super::model::io_error)
        })?
    }
}

impl Drop for RemoteFakeTelegramCloud {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl FakeCloud for RemoteFakeTelegramCloud {
    fn now(&self) -> DateTime<Utc> {
        datetime_from_seconds((self.clock)())
    }

    fn locked(&self) -> Result<CloudLock<'_>, DomainError> {
        if self.current_lease().is_some() {
            return Ok(CloudLock::nested());
        }
        let response = self.post("/lease", &json!({}))?;
        let lease = response
            .get("lease")
            .and_then(Value::as_str)
            .ok_or_else(unreachable_remote)?
            .to_owned();
        lock_state(&self.leases).insert(thread::current().id(), lease.clone());
        Ok(CloudLock::new(RemoteLease { cloud: self, lease }))
    }

    fn ensure_ready(&self) -> Result<(), DomainError> {
        self.invoke("ensure_ready", vec![], vec![])
    }

    fn chat_log_path(&self, _chat_id: i64, _actor: Option<i64>) -> Result<PathBuf, DomainError> {
        Err(validation_failed(
            "Remote fake clouds expose chat_signature() instead of chat files",
            Map::new(),
        ))
    }

    fn chat_signature(&self, chat_id: i64, actor: Option<i64>) -> Result<Option<(i64, i64, i64)>, DomainError> {
        self.invoke("chat_signature", vec![chat_id.encode()], vec![Self::actor_kw(actor)])
    }

    fn document_path(&self, chat_id: i64, message_id: i64, actor: Option<i64>) -> Result<PathBuf, DomainError> {
        let owner = actor
            .map(|actor| actor.to_string())
            .unwrap_or_else(|| "default".to_owned());
        let target = self
            .root
            .join("documents")
            .join(owner)
            .join(chat_id.to_string())
            .join(message_id.to_string());
        let parent = target
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.root.clone());
        std::fs::create_dir_all(&parent).map_err(super::model::io_error)?;
        let staged = parent.join(format!(".{message_id}.{}.partial", uuid::Uuid::new_v4().simple()));
        let mut url = format!("{}/document?chat_id={chat_id}&message_id={message_id}", self.url);
        if let Some(actor) = actor {
            url.push_str(&format!("&actor={actor}"));
        }
        let result = self
            .fetch_document(url, &staged)
            .and_then(|()| std::fs::rename(&staged, &target).map_err(super::model::io_error));
        let _ = std::fs::remove_file(&staged);
        result.map(|()| target)
    }

    fn people(&self) -> Result<Vec<FakePerson>, DomainError> {
        self.invoke("people", vec![], vec![])
    }
    fn person(&self, user_id: i64) -> Result<FakePerson, DomainError> {
        self.invoke("person", vec![user_id.encode()], vec![])
    }
    fn account(&self, user_id: Option<i64>) -> Result<TelegramAccount, DomainError> {
        self.invoke("account", vec![user_id.encode()], vec![])
    }
    fn resolve_account(&self, reference: Option<&str>) -> Result<i64, DomainError> {
        self.invoke("resolve_account", vec![reference.map(str::to_owned).encode()], vec![])
    }
    fn account_for_phone(&self, phone: &str) -> Result<Option<i64>, DomainError> {
        self.invoke("account_for_phone", vec![phone.to_owned().encode()], vec![])
    }
    fn add_account(&self, short: &str, options: &AddAccountOptions) -> Result<FakePerson, DomainError> {
        self.invoke(
            "add_account",
            vec![short.to_owned().encode()],
            vec![
                ("name", options.name.encode()),
                ("username", options.username.encode()),
                ("phone", options.phone.encode()),
                ("contacts", options.contacts.encode()),
                ("photo", options.photo.encode()),
            ],
        )
    }
    fn add_contact(&self, user_id: i64, contact_id: i64) -> Result<(), DomainError> {
        self.invoke("add_contact", vec![user_id.encode(), contact_id.encode()], vec![])
    }
    fn profile_photo(&self, user_id: Option<i64>) -> Result<Option<Vec<u8>>, DomainError> {
        let photo: Option<WireBytes> = self.invoke("profile_photo", vec![user_id.encode()], vec![])?;
        Ok(photo.map(|photo| photo.0))
    }
    fn authorizations(&self, user_id: Option<i64>) -> Result<Vec<FakeAuthorization>, DomainError> {
        self.invoke("authorizations", vec![], vec![("user_id", user_id.encode())])
    }
    fn authorization(&self, authorization_id: &str) -> Result<Option<FakeAuthorization>, DomainError> {
        self.invoke("authorization", vec![authorization_id.to_owned().encode()], vec![])
    }
    fn create_authorization(
        &self,
        options: &FakeTelegramOptions,
        user_id: Option<i64>,
    ) -> Result<FakeAuthorization, DomainError> {
        self.invoke(
            "create_authorization",
            vec![options.encode()],
            vec![("user_id", user_id.encode())],
        )
    }
    fn remove_authorization(
        &self,
        authorization_id: Option<&str>,
        authorization_hash: Option<i64>,
        user_id: Option<i64>,
    ) -> Result<Option<FakeAuthorization>, DomainError> {
        self.invoke(
            "remove_authorization",
            vec![],
            vec![
                ("authorization_id", authorization_id.map(str::to_owned).encode()),
                ("authorization_hash", authorization_hash.encode()),
                ("user_id", user_id.encode()),
            ],
        )
    }
    fn touch_authorization(&self, authorization_id: &str) -> Result<(), DomainError> {
        self.invoke(
            "touch_authorization",
            vec![authorization_id.to_owned().encode()],
            vec![],
        )
    }
    fn issue_login_token(&self, options: &FakeTelegramOptions) -> Result<FakeLoginToken, DomainError> {
        self.invoke("issue_login_token", vec![options.encode()], vec![])
    }
    fn login_token(&self, token: &[u8]) -> Result<Option<FakeLoginToken>, DomainError> {
        self.invoke("login_token", vec![WireBytes(token.to_vec()).encode()], vec![])
    }
    fn approve_login_token(&self, token: &[u8], approver_id: &str) -> Result<FakeAuthorization, DomainError> {
        self.invoke(
            "approve_login_token",
            vec![WireBytes(token.to_vec()).encode(), approver_id.to_owned().encode()],
            vec![],
        )
    }
    fn approve_pending_logins(&self) -> Result<i64, DomainError> {
        self.invoke("approve_pending_logins", vec![], vec![])
    }
    fn claim_login_token(&self, token: &[u8]) -> Result<Option<String>, DomainError> {
        self.invoke("claim_login_token", vec![WireBytes(token.to_vec()).encode()], vec![])
    }
    fn discard_login_token(&self, token: &[u8]) -> Result<(), DomainError> {
        self.invoke("discard_login_token", vec![WireBytes(token.to_vec()).encode()], vec![])
    }
    fn dialogs(&self, actor: Option<i64>) -> Result<Vec<FakeChat>, DomainError> {
        self.invoke("dialogs", vec![], vec![Self::actor_kw(actor)])
    }
    fn chat(&self, chat_id: i64, actor: Option<i64>) -> Result<FakeChat, DomainError> {
        self.invoke("chat", vec![chat_id.encode()], vec![Self::actor_kw(actor)])
    }
    fn read_chat(&self, chat_id: i64, actor: Option<i64>) -> Result<(FakeChat, Vec<FakeMessage>), DomainError> {
        self.invoke("read_chat", vec![chat_id.encode()], vec![Self::actor_kw(actor)])
    }
    fn message(&self, chat_id: i64, message_id: i64, actor: Option<i64>) -> Result<Option<FakeMessage>, DomainError> {
        self.invoke(
            "message",
            vec![chat_id.encode(), message_id.encode()],
            vec![Self::actor_kw(actor)],
        )
    }
    fn last_message_id(&self, chat_id: i64, actor: Option<i64>) -> Result<i64, DomainError> {
        self.invoke("last_message_id", vec![chat_id.encode()], vec![Self::actor_kw(actor)])
    }
    fn create_channel(
        &self,
        title: &str,
        about: &str,
        creator: bool,
        actor: Option<i64>,
    ) -> Result<FakeChat, DomainError> {
        self.invoke(
            "create_channel",
            vec![title.to_owned().encode(), about.to_owned().encode()],
            vec![("creator", creator.encode()), Self::actor_kw(actor)],
        )
    }
    fn update_chat(
        &self,
        chat_id: i64,
        muted: Option<bool>,
        archived: Option<bool>,
        actor: Option<i64>,
    ) -> Result<FakeChat, DomainError> {
        self.invoke(
            "update_chat",
            vec![chat_id.encode()],
            vec![
                ("muted", muted.encode()),
                ("archived", archived.encode()),
                Self::actor_kw(actor),
            ],
        )
    }
    fn add_to_folder(&self, title: &str, chat_ids: &[i64], actor: Option<i64>) -> Result<(), DomainError> {
        self.invoke(
            "add_to_folder",
            vec![title.to_owned().encode(), chat_ids.to_vec().encode()],
            vec![Self::actor_kw(actor)],
        )
    }
    fn folders(&self, actor: Option<i64>) -> Result<BTreeMap<String, Vec<i64>>, DomainError> {
        self.invoke("folders", vec![], vec![Self::actor_kw(actor)])
    }
    fn post_message(
        &self,
        chat_id: i64,
        options: &PostMessageOptions,
        actor: Option<i64>,
    ) -> Result<FakeMessage, DomainError> {
        let document = match &options.document {
            Some(document) => encode_upload(document)?,
            None => Value::Null,
        };
        self.invoke(
            "post_message",
            vec![chat_id.encode()],
            vec![
                ("text", options.text.encode()),
                ("document", document),
                ("pin", options.pin.encode()),
                ("date", options.date.encode()),
                Self::actor_kw(actor),
            ],
        )
    }
    fn edit_message(
        &self,
        chat_id: i64,
        message_id: i64,
        text: Option<&str>,
        document: Option<&DocumentUpload>,
        actor: Option<i64>,
    ) -> Result<FakeMessage, DomainError> {
        let document = match document {
            Some(document) => encode_upload(document)?,
            None => Value::Null,
        };
        self.invoke(
            "edit_message",
            vec![chat_id.encode(), message_id.encode()],
            vec![
                ("text", text.map(str::to_owned).encode()),
                ("document", document),
                Self::actor_kw(actor),
            ],
        )
    }
    fn delete_messages(&self, chat_id: i64, message_ids: &[i64], actor: Option<i64>) -> Result<i64, DomainError> {
        self.invoke(
            "delete_messages",
            vec![chat_id.encode(), message_ids.to_vec().encode()],
            vec![Self::actor_kw(actor)],
        )
    }
    fn pin_message(&self, chat_id: i64, message_id: Option<i64>, actor: Option<i64>) -> Result<(), DomainError> {
        self.invoke(
            "pin_message",
            vec![chat_id.encode(), message_id.encode()],
            vec![Self::actor_kw(actor)],
        )
    }
    fn set_reaction(&self, chat_id: i64, message_id: i64, emoji: &str, actor: Option<i64>) -> Result<(), DomainError> {
        self.invoke(
            "set_reaction",
            vec![chat_id.encode(), message_id.encode(), emoji.to_owned().encode()],
            vec![Self::actor_kw(actor)],
        )
    }
    fn participants(&self, chat_id: i64, actor: Option<i64>) -> Result<Vec<FakeParticipant>, DomainError> {
        self.invoke("participants", vec![chat_id.encode()], vec![Self::actor_kw(actor)])
    }
    fn invite_to_channel(&self, chat_id: i64, user_ids: &[i64], actor: Option<i64>) -> Result<FakeChat, DomainError> {
        self.invoke(
            "invite_to_channel",
            vec![chat_id.encode(), user_ids.to_vec().encode()],
            vec![Self::actor_kw(actor)],
        )
    }
    fn edit_admin(
        &self,
        chat_id: i64,
        user_id: i64,
        rights: Option<&FakeAdminRights>,
        actor: Option<i64>,
    ) -> Result<FakeParticipant, DomainError> {
        self.invoke(
            "edit_admin",
            vec![chat_id.encode(), user_id.encode(), rights.copied().encode()],
            vec![Self::actor_kw(actor)],
        )
    }
    fn edit_banned(
        &self,
        chat_id: i64,
        user_id: i64,
        view_messages: bool,
        until: Option<DateTime<Utc>>,
        actor: Option<i64>,
    ) -> Result<(), DomainError> {
        self.invoke(
            "edit_banned",
            vec![chat_id.encode(), user_id.encode()],
            vec![
                ("view_messages", view_messages.encode()),
                ("until", until.encode()),
                Self::actor_kw(actor),
            ],
        )
    }
    fn leave_channel(&self, chat_id: i64, actor: Option<i64>) -> Result<(), DomainError> {
        self.invoke("leave_channel", vec![chat_id.encode()], vec![Self::actor_kw(actor)])
    }
    fn delete_channel(&self, chat_id: i64, actor: Option<i64>) -> Result<(), DomainError> {
        self.invoke("delete_channel", vec![chat_id.encode()], vec![Self::actor_kw(actor)])
    }
    fn export_chat_invite(
        &self,
        chat_id: i64,
        options: &ExportInviteOptions,
        actor: Option<i64>,
    ) -> Result<FakeInvite, DomainError> {
        self.invoke(
            "export_chat_invite",
            vec![chat_id.encode()],
            vec![
                ("request_needed", options.request_needed.encode()),
                ("expire_date", options.expire_date.encode()),
                ("usage_limit", options.usage_limit.encode()),
                ("title", options.title.encode()),
                Self::actor_kw(actor),
            ],
        )
    }
    fn revoke_chat_invite(
        &self,
        chat_id: i64,
        invite_hash: &str,
        actor: Option<i64>,
    ) -> Result<FakeInvite, DomainError> {
        self.invoke(
            "revoke_chat_invite",
            vec![chat_id.encode(), invite_hash.to_owned().encode()],
            vec![Self::actor_kw(actor)],
        )
    }
    fn chat_invites(&self, chat_id: i64, revoked: bool, actor: Option<i64>) -> Result<Vec<FakeInvite>, DomainError> {
        self.invoke(
            "chat_invites",
            vec![chat_id.encode()],
            vec![("revoked", revoked.encode()), Self::actor_kw(actor)],
        )
    }
    fn check_chat_invite(&self, invite_hash: &str, actor: Option<i64>) -> Result<FakeInviteCheck, DomainError> {
        self.invoke(
            "check_chat_invite",
            vec![invite_hash.to_owned().encode()],
            vec![Self::actor_kw(actor)],
        )
    }
    fn import_chat_invite(&self, invite_hash: &str, actor: Option<i64>) -> Result<FakeChat, DomainError> {
        self.invoke(
            "import_chat_invite",
            vec![invite_hash.to_owned().encode()],
            vec![Self::actor_kw(actor)],
        )
    }
    fn invite_importers(
        &self,
        chat_id: i64,
        requested: bool,
        invite_hash: Option<&str>,
        actor: Option<i64>,
    ) -> Result<Vec<FakeInviteImporter>, DomainError> {
        self.invoke(
            "invite_importers",
            vec![chat_id.encode()],
            vec![
                ("requested", requested.encode()),
                ("invite_hash", invite_hash.map(str::to_owned).encode()),
                Self::actor_kw(actor),
            ],
        )
    }
    fn join_requests(
        &self,
        chat_id: i64,
        invite_hash: Option<&str>,
        actor: Option<i64>,
    ) -> Result<Vec<FakeInviteImporter>, DomainError> {
        self.invoke(
            "join_requests",
            vec![chat_id.encode()],
            vec![
                ("invite_hash", invite_hash.map(str::to_owned).encode()),
                Self::actor_kw(actor),
            ],
        )
    }
    fn hide_join_request(
        &self,
        chat_id: i64,
        user_id: i64,
        approved: bool,
        actor: Option<i64>,
    ) -> Result<(), DomainError> {
        self.invoke(
            "hide_join_request",
            vec![chat_id.encode(), user_id.encode()],
            vec![("approved", approved.encode()), Self::actor_kw(actor)],
        )
    }
    fn inject_fault(&self, kind: &str, seconds: f64) -> Result<(), DomainError> {
        self.invoke(
            "inject_fault",
            vec![kind.to_owned().encode()],
            vec![("seconds", seconds.encode())],
        )
    }
    fn clear_fault(&self) -> Result<(), DomainError> {
        self.invoke("clear_fault", vec![], vec![])
    }
    fn active_fault(&self) -> Result<Option<(String, f64)>, DomainError> {
        self.invoke("active_fault", vec![], vec![])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_telegram::cloud::tests::{BETO, CARLOS};
    use crate::fake_telegram::model::INVITE_REQUEST_SENT;
    use crate::fake_telegram::people::DEFAULT_USER_ID;

    #[test]
    fn codec_round_trips_cloud_values() {
        let date = DateTime::<Utc>::from_timestamp_micros(1_790_000_000_250_000).unwrap();
        let message = FakeMessage {
            id: 3,
            date,
            text: Some("hola".to_owned()),
            media: Some(FakeMedia {
                kind: TelegramMediaKind::Photo,
                filename: "a.jpg".to_owned(),
                mime_type: "image/jpeg".to_owned(),
                size_bytes: 12,
            }),
            reactions: vec!["👍".to_owned()],
            edit_date: None,
            from_id: Some(DEFAULT_USER_ID),
            user_reactions: vec![(DEFAULT_USER_ID, "👍".to_owned())],
        };
        assert_eq!(FakeMessage::decode(&message.encode()).unwrap(), message);
        let encoded = message.encode();
        assert_eq!(encoded["__dc"], "FakeMessage");
        assert_eq!(encoded["f"]["date"]["__dt"], "2026-09-21T14:13:20.250000+00:00");
        assert_eq!(
            encoded["f"]["media"]["f"]["kind"],
            json!({"__enum": "TelegramMediaKind", "v": "photo"})
        );
        assert_eq!(
            encoded["f"]["user_reactions"]["__tuple"][0]["__tuple"][0],
            DEFAULT_USER_ID
        );
        let token = FakeLoginToken {
            token: vec![1, 2, 255],
            created_at: date,
            expires_at: date,
            approved_authorization_id: None,
        };
        assert_eq!(FakeLoginToken::decode(&token.encode()).unwrap(), token);
        assert_eq!(token.encode()["f"]["token"]["__bytes"], "AQL/");
        let rights = FakeAdminRights {
            post: true,
            invite: true,
            ..FakeAdminRights::default()
        };
        assert_eq!(FakeAdminRights::decode(&rights.encode()).unwrap(), rights);
        let options = FakeTelegramOptions {
            account: "beto".to_owned(),
            ..FakeTelegramOptions::default()
        };
        assert_eq!(FakeTelegramOptions::decode(&options.encode()).unwrap(), options);
        let mut folders = BTreeMap::new();
        folders.insert("Bento".to_owned(), vec![-1_i64, -2]);
        assert_eq!(
            BTreeMap::<String, Vec<i64>>::decode(&folders.encode()).unwrap(),
            folders
        );
        assert_eq!(
            <Option<(String, f64)>>::decode(&Some(("network".to_owned(), 1.5)).encode())
                .unwrap()
                .unwrap()
                .1,
            1.5
        );
        let upload = DocumentUpload::from_bytes(b"abc".to_vec(), "a.txt").with_kind(TelegramMediaKind::Document);
        assert_eq!(DocumentUpload::decode(&upload.encode()).unwrap(), upload);
        // A value encoded by an earlier version with missing defaulted fields decodes.
        let legacy = json!({"__dc": "FakeChat", "f": {"id": -5, "kind": {"__enum": "TelegramChatKind", "v": "channel"},
                             "title": "Bento"}});
        assert_eq!(FakeChat::decode(&legacy).unwrap().kind, TelegramChatKind::Channel);
        let error = decode_error(&encode_error(&crate::fake_telegram::model::telegram_error(
            INVITE_REQUEST_SENT,
        )));
        assert_eq!(error.details["reason"], INVITE_REQUEST_SENT);
        assert_eq!(encode_error(&error)["class"], "StorageUnavailableError");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remote_cloud_matches_the_directory_cloud() {
        let served = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let server = make_http_server(served.path(), "127.0.0.1", 0).await.unwrap();
        let url = format!("http://127.0.0.1:{}", server.port());
        let task = tokio::spawn(server.serve_forever());
        let served_dir = served.path().to_path_buf();
        let cache_dir = cache.path().to_path_buf();
        tokio::task::spawn_blocking(move || {
            let remote = RemoteFakeTelegramCloud::new(&url, &cache_dir).unwrap();
            let local = FakeTelegramCloud::new(&served_dir);
            assert_eq!(remote.resolve_account(Some("carlos")).unwrap(), CARLOS);
            assert_eq!(remote.people().unwrap(), local.people().unwrap());
            assert_eq!(remote.dialogs(None).unwrap(), local.dialogs(None).unwrap());
            let chat = remote.create_channel("Bento · Sync", "about", true, None).unwrap();
            let posted = remote
                .post_message(
                    chat.id,
                    &PostMessageOptions {
                        document: Some(DocumentUpload::from_bytes(b"cifrado".to_vec(), "a.bsync")),
                        ..PostMessageOptions::default()
                    },
                    None,
                )
                .unwrap();
            assert_eq!(
                remote.read_chat(chat.id, None).unwrap(),
                local.read_chat(chat.id, None).unwrap()
            );
            let path = remote.document_path(chat.id, posted.id, None).unwrap();
            assert!(path.starts_with(&cache_dir));
            assert_eq!(std::fs::read(&path).unwrap(), b"cifrado");
            let error = remote.document_path(chat.id, 99, None).unwrap_err();
            assert_eq!(error.code, "storage_unavailable");
            let error = remote.read_chat(chat.id, Some(CARLOS)).unwrap_err();
            assert_eq!(error.details["reason"], "CHANNEL_PRIVATE");
            {
                let _outer = remote.locked().unwrap();
                let _inner = remote.locked().unwrap();
                remote.add_to_folder("Bento", &[chat.id], None).unwrap();
            }
            assert_eq!(remote.folders(None).unwrap()["Bento"], vec![chat.id]);
            let invite = remote
                .export_chat_invite(
                    chat.id,
                    &ExportInviteOptions {
                        request_needed: true,
                        ..Default::default()
                    },
                    None,
                )
                .unwrap();
            let error = remote.import_chat_invite(&invite.hash, Some(BETO)).unwrap_err();
            assert_eq!(error.details["reason"], INVITE_REQUEST_SENT);
            assert_eq!(remote.join_requests(chat.id, None, None).unwrap()[0].user_id, BETO);
            remote.hide_join_request(chat.id, BETO, true, None).unwrap();
            let promoted = remote
                .edit_admin(
                    chat.id,
                    BETO,
                    Some(&FakeAdminRights {
                        post: true,
                        ..FakeAdminRights::default()
                    }),
                    None,
                )
                .unwrap();
            assert_eq!(promoted.role, ChatRole::Admin);
            let by_beto = remote
                .post_message(
                    chat.id,
                    &PostMessageOptions {
                        text: Some("hola".to_owned()),
                        ..Default::default()
                    },
                    Some(BETO),
                )
                .unwrap();
            assert_eq!(remote.message(chat.id, by_beto.id, None).unwrap(), Some(by_beto));
            assert!(remote.chat_signature(chat.id, None).unwrap().is_some());
            remote.inject_fault("network", 5.0).unwrap();
            assert_eq!(remote.active_fault().unwrap().unwrap().0, "network");
            remote.clear_fault().unwrap();
            let token = remote.issue_login_token(&FakeTelegramOptions::default()).unwrap();
            assert_eq!(remote.login_token(&token.token).unwrap().unwrap().token, token.token);
            remote.discard_login_token(&token.token).unwrap();
            assert_eq!(remote.login_token(&token.token).unwrap(), None);
            // Raw protocol as an earlier client sends it.
            let raw = remote
                .post(
                    "/call",
                    &json!({"method": "dialogs", "args": [], "kwargs": {"actor": DEFAULT_USER_ID}, "lease": null}),
                )
                .unwrap();
            assert_eq!(raw["result"]["__tuple"][0]["__dc"], "FakeChat");
            let forbidden = remote
                .post("/call", &json!({"method": "_write_cloud", "args": [], "kwargs": {}}))
                .unwrap_err();
            assert_eq!(forbidden.code, "method_not_allowed");
        })
        .await
        .unwrap();
        task.abort();
    }
}
