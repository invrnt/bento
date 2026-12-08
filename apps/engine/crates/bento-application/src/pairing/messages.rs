//! Port of `bento/application/pairing/messages.py`.
//!
//! Relay application messages: what each SPAKE2 side may send, and their strict parsers.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use bento_domain::devices::DevicePlatform;
use bento_domain::errors::DomainError;
use bento_domain::pairing::PairingRole;
use bento_domain::security::DeviceIdentity;
use bento_domain::sync_codec::b64url_encode;
use bento_domain::vault::VaultLayout;

use super::codec::{
    DEVICE_ID, MAX_CHANNEL_ID, MAX_LOGIN_TOKEN_BYTES, MAX_SEALED_KEYRING_BYTES, REASON, VAULT_ID, b64url_decode_value,
    decode_public_key_value, is_printable, normalize_device_name_value, pairing_error, parse_platform_value,
    validation_failed,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageType {
    JoinRequest,
    LoginToken,
    TelegramReady,
    Done,
    NeedLoginToken,
    TelegramLoginFailed,
    VaultGrant,
    Rejected,
}

impl MessageType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::JoinRequest => "join_request",
            Self::LoginToken => "login_token",
            Self::TelegramReady => "telegram_ready",
            Self::Done => "done",
            Self::NeedLoginToken => "need_login_token",
            Self::TelegramLoginFailed => "telegram_login_failed",
            Self::VaultGrant => "vault_grant",
            Self::Rejected => "rejected",
        }
    }

    /// Which SPAKE2 side may send this message.
    fn sent_by(&self, role: PairingRole) -> bool {
        let guest = matches!(
            self,
            Self::JoinRequest | Self::LoginToken | Self::TelegramReady | Self::Done
        );
        match role {
            PairingRole::Guest => guest,
            PairingRole::Host => !guest,
        }
    }
}

impl fmt::Display for MessageType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MessageType {
    type Err = DomainError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Ok(match value {
            "join_request" => Self::JoinRequest,
            "login_token" => Self::LoginToken,
            "telegram_ready" => Self::TelegramReady,
            "done" => Self::Done,
            "need_login_token" => Self::NeedLoginToken,
            "telegram_login_failed" => Self::TelegramLoginFailed,
            "vault_grant" => Self::VaultGrant,
            "rejected" => Self::Rejected,
            _ => return Err(pairing_error("pairing_protocol")),
        })
    }
}

#[derive(Clone, PartialEq)]
pub struct JoinRequest {
    pub device_id: String,
    pub device_name: String,
    pub platform: DevicePlatform,
    pub public_key: Vec<u8>,
    pub app_version: String,
    pub telegram_authorized: bool,
    pub login_token: Option<Vec<u8>>,
}

impl fmt::Debug for JoinRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JoinRequest")
            .field("device_id", &self.device_id)
            .field("device_name", &self.device_name)
            .field("platform", &self.platform)
            .field("app_version", &self.app_version)
            .field("telegram_authorized", &self.telegram_authorized)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq)]
pub struct VaultGrant {
    pub layout: VaultLayout,
    pub sealed_keyring: Vec<u8>,
}

impl fmt::Debug for VaultGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VaultGrant")
            .field("layout", &self.layout)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq)]
pub struct PeerMessage {
    pub r#type: MessageType,
    pub join: Option<JoinRequest>,
    pub login_token: Option<Vec<u8>>,
    pub grant: Option<VaultGrant>,
    pub reason: Option<String>,
}

impl PeerMessage {
    pub fn new(message_type: MessageType) -> Self {
        Self {
            r#type: message_type,
            join: None,
            login_token: None,
            grant: None,
            reason: None,
        }
    }
}

impl fmt::Debug for PeerMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PeerMessage")
            .field("type", &self.r#type)
            .field("join", &self.join)
            .field("grant", &self.grant)
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}

fn valid_reason(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(reason)) if REASON.is_match(reason) => Some(reason.clone()),
        _ => None,
    }
}

/// Validate a decrypted application message from `sender`. Raises `PairingError('pairing_protocol')`.
pub fn parse_peer_message(payload: &Map<String, Value>, sender: PairingRole) -> Result<PeerMessage, DomainError> {
    let message_type = match payload.get("type") {
        Some(Value::String(text)) => MessageType::from_str(text)?,
        _ => return Err(pairing_error("pairing_protocol")),
    };
    if !message_type.sent_by(sender) {
        return Err(pairing_error("pairing_protocol"));
    }
    let parsed: Result<PeerMessage, DomainError> = (|| {
        let mut message = PeerMessage::new(message_type);
        match message_type {
            MessageType::JoinRequest => message.join = Some(parse_join_request(payload)?),
            MessageType::LoginToken => message.login_token = Some(login_token(payload.get("login_token_b64"))?),
            MessageType::VaultGrant => message.grant = Some(parse_grant(payload)?),
            MessageType::TelegramLoginFailed => {
                message.reason = Some(valid_reason(payload.get("reason")).unwrap_or_else(|| "unknown".to_owned()));
            }
            MessageType::Rejected => message.reason = valid_reason(payload.get("reason")),
            _ => {}
        }
        Ok(message)
    })();
    parsed.map_err(|_| pairing_error("pairing_protocol"))
}

pub fn join_request_message(
    identity: &DeviceIdentity,
    name: &str,
    platform: DevicePlatform,
    app_version: &str,
    login_token: Option<&[u8]>,
) -> Map<String, Value> {
    let mut telegram = Map::new();
    telegram.insert("authorized".to_owned(), Value::Bool(login_token.is_none()));
    if let Some(token) = login_token {
        telegram.insert("login_token_b64".to_owned(), Value::String(b64url_encode(token)));
    }
    let mut message = Map::new();
    message.insert("type".to_owned(), Value::from(MessageType::JoinRequest.as_str()));
    message.insert("device_id".to_owned(), Value::from(identity.device_id.clone()));
    message.insert("device_name".to_owned(), Value::from(name));
    message.insert("platform".to_owned(), Value::from(platform.as_str()));
    message.insert(
        "public_key".to_owned(),
        Value::from(b64url_encode(&identity.public_key)),
    );
    message.insert("app_version".to_owned(), Value::from(app_version));
    message.insert("telegram".to_owned(), Value::Object(telegram));
    message
}

pub fn vault_grant_message(layout: &VaultLayout, sealed_keyring: &[u8]) -> Map<String, Value> {
    let mut channels = Map::new();
    channels.insert("files".to_owned(), Value::from(layout.files_channel_id));
    channels.insert("sync".to_owned(), Value::from(layout.sync_channel_id));
    channels.insert("inbox".to_owned(), Value::from(layout.inbox_channel_id));
    let mut message = Map::new();
    message.insert("type".to_owned(), Value::from(MessageType::VaultGrant.as_str()));
    message.insert("vault_id".to_owned(), Value::from(layout.vault_id.clone()));
    message.insert("layout".to_owned(), Value::Object(channels));
    message.insert("sealed_keyring".to_owned(), Value::from(b64url_encode(sealed_keyring)));
    message
}

/// A message that carries only its type (`done`, `telegram_ready`, `need_login_token`, `rejected`).
pub(crate) fn simple_message(message_type: MessageType) -> Map<String, Value> {
    let mut message = Map::new();
    message.insert("type".to_owned(), Value::from(message_type.as_str()));
    message
}

/// A `rejected`/`telegram_login_failed` message with a reason.
pub(crate) fn reason_message(message_type: MessageType, reason: &str) -> Map<String, Value> {
    let mut message = simple_message(message_type);
    message.insert("reason".to_owned(), Value::from(reason));
    message
}

fn parse_join_request(payload: &Map<String, Value>) -> Result<JoinRequest, DomainError> {
    let device_id = match payload.get("device_id") {
        Some(Value::String(id)) if DEVICE_ID.is_match(id) => id.clone(),
        _ => return Err(validation_failed("invalid device id")),
    };
    let app_version = match payload.get("app_version") {
        None => String::new(),
        Some(Value::String(version)) if version.chars().count() <= 32 && is_printable(version) => version.clone(),
        _ => return Err(validation_failed("invalid app version")),
    };
    let telegram = match payload.get("telegram") {
        Some(Value::Object(telegram)) => telegram,
        _ => return Err(validation_failed("invalid telegram state")),
    };
    let authorized = match telegram.get("authorized") {
        Some(Value::Bool(authorized)) => *authorized,
        _ => return Err(validation_failed("invalid telegram state")),
    };
    let token = if authorized {
        None
    } else {
        Some(login_token(telegram.get("login_token_b64"))?)
    };
    Ok(JoinRequest {
        device_id,
        device_name: normalize_device_name_value(payload.get("device_name"))?,
        platform: parse_platform_value(payload.get("platform")),
        public_key: decode_public_key_value(payload.get("public_key"))?,
        app_version,
        telegram_authorized: authorized,
        login_token: token,
    })
}

fn login_token(value: Option<&Value>) -> Result<Vec<u8>, DomainError> {
    let token = b64url_decode_value(value, MAX_LOGIN_TOKEN_BYTES)?;
    if token.is_empty() {
        return Err(validation_failed("empty login token"));
    }
    Ok(token)
}

fn parse_grant(payload: &Map<String, Value>) -> Result<VaultGrant, DomainError> {
    let vault_id = match payload.get("vault_id") {
        Some(Value::String(id)) if VAULT_ID.is_match(id) => id.clone(),
        _ => return Err(validation_failed("invalid vault grant")),
    };
    let layout = match payload.get("layout") {
        Some(Value::Object(layout)) => layout,
        _ => return Err(validation_failed("invalid vault grant")),
    };
    let sealed = b64url_decode_value(payload.get("sealed_keyring"), MAX_SEALED_KEYRING_BYTES)?;
    Ok(VaultGrant {
        layout: VaultLayout {
            vault_id,
            files_channel_id: channel_id(layout.get("files"))?,
            sync_channel_id: channel_id(layout.get("sync"))?,
            inbox_channel_id: channel_id(layout.get("inbox"))?,
        },
        sealed_keyring: sealed,
    })
}

/// A JSON integer (never a bool or a float) that fits the protocol's channel id range.
pub(crate) fn json_int(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(number)) if number.is_i64() || number.is_u64() => number.as_i64(),
        _ => None,
    }
}

fn channel_id(value: Option<&Value>) -> Result<i64, DomainError> {
    match json_int(value) {
        Some(id) if id != 0 && id.unsigned_abs() < MAX_CHANNEL_ID as u64 => Ok(id),
        _ => Err(validation_failed("invalid channel id")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key() -> String {
        b64url_encode(&(0u8..32).collect::<Vec<u8>>())
    }

    fn object(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => panic!("not an object"),
        }
    }

    fn join(changes: Value) -> Map<String, Value> {
        let mut message = object(json!({
            "type": "join_request",
            "device_id": format!("dev_{}", "a".repeat(32)),
            "device_name": "Portátil · Linux",
            "platform": "linux",
            "public_key": key(),
            "app_version": "0.1.0",
            "telegram": {"authorized": false, "login_token_b64": b64url_encode(b"token")},
        }));
        for (name, value) in object(changes) {
            message.insert(name, value);
        }
        message
    }

    fn protocol_error(payload: &Map<String, Value>, sender: PairingRole) {
        let error = parse_peer_message(payload, sender).expect_err("must be refused");
        assert_eq!(error.code, "pairing_protocol");
    }

    #[test]
    fn join_request_is_parsed() {
        let message = parse_peer_message(&join(json!({"extra": "ignored"})), PairingRole::Guest).unwrap();
        assert_eq!(message.r#type, MessageType::JoinRequest);
        let join_request = message.join.unwrap();
        assert_eq!(join_request.device_name, "Portátil · Linux");
        assert_eq!(join_request.platform, DevicePlatform::Linux);
        assert_eq!(join_request.public_key, (0u8..32).collect::<Vec<u8>>());
        assert_eq!(join_request.login_token.as_deref(), Some(&b"token"[..]));
        assert!(!join_request.telegram_authorized);
        let signed_in = parse_peer_message(
            &join(json!({"telegram": {"authorized": true}, "platform": "beos"})),
            PairingRole::Guest,
        )
        .unwrap();
        let signed_in = signed_in.join.unwrap();
        assert!(signed_in.login_token.is_none());
        assert_eq!(signed_in.platform, DevicePlatform::Other);
    }

    #[test]
    fn hostile_join_requests_are_protocol_errors() {
        let too_long = b64url_encode(&vec![0u8; MAX_LOGIN_TOKEN_BYTES + 1]);
        for changes in [
            json!({"device_id": "device_1"}),
            json!({"device_id": format!("dev_{}", "a".repeat(70))}),
            json!({"device_id": 5}),
            json!({"device_name": ""}),
            json!({"device_name": "   "}),
            json!({"device_name": "x".repeat(65)}),
            json!({"device_name": "evil\u{202e}name"}),
            json!({"device_name": "bell\u{07}"}),
            json!({"device_name": ["list"]}),
            json!({"public_key": b64url_encode(&[0u8; 31])}),
            json!({"public_key": "not base64!"}),
            json!({"public_key": format!("{}===", key())}),
            json!({"app_version": "x".repeat(33)}),
            json!({"telegram": {"authorized": "yes"}}),
            json!({"telegram": "authorized"}),
            json!({"telegram": {"authorized": false}}),
            json!({"telegram": {"authorized": false, "login_token_b64": ""}}),
            json!({"telegram": {"authorized": false, "login_token_b64": too_long}}),
        ] {
            protocol_error(&join(changes), PairingRole::Guest);
        }
    }

    #[test]
    fn unknown_or_misdirected_types_are_rejected() {
        for (payload, sender) in [
            (json!({}), PairingRole::Guest),
            (json!({"type": null}), PairingRole::Guest),
            (json!({"type": "launch_missiles"}), PairingRole::Guest),
            (json!({"type": "vault_grant"}), PairingRole::Guest),
            (json!({"type": "join_request"}), PairingRole::Host),
            (json!({"type": "rejected"}), PairingRole::Guest),
            (json!({"type": "done"}), PairingRole::Host),
            (json!({"type": ["login_token"]}), PairingRole::Guest),
        ] {
            protocol_error(&object(payload), sender);
        }
    }

    fn grant(changes: Value) -> Map<String, Value> {
        let mut message = object(json!({
            "type": "vault_grant",
            "vault_id": "vlt_abc",
            "layout": {"files": -1001, "sync": -1002, "inbox": -1003},
            "sealed_keyring": b64url_encode(b"sealed"),
        }));
        for (name, value) in object(changes) {
            message.insert(name, value);
        }
        message
    }

    #[test]
    fn vault_grant_is_parsed_and_validated() {
        let parsed = parse_peer_message(&grant(json!({})), PairingRole::Host)
            .unwrap()
            .grant
            .unwrap();
        assert_eq!(parsed.layout.sync_channel_id, -1002);
        assert_eq!(parsed.sealed_keyring, b"sealed".to_vec());
        for hostile in [
            json!({"vault_id": "vault"}),
            json!({"vault_id": "vlt_../../x"}),
            json!({"layout": {"files": true, "sync": -1002, "inbox": -1003}}),
            json!({"layout": {"files": "1", "sync": -1002, "inbox": -1003}}),
            json!({"layout": {"files": 0, "sync": -1002, "inbox": -1003}}),
            json!({"layout": {"files": 1.5e21, "sync": -1002, "inbox": -1003}}),
            json!({"layout": {"files": (1i64 << 62), "sync": -1002, "inbox": -1003}}),
            json!({"layout": [1, 2, 3]}),
            json!({"sealed_keyring": b64url_encode(&vec![0u8; 48 * 1024 + 1])}),
            json!({"sealed_keyring": null}),
        ] {
            protocol_error(&grant(hostile), PairingRole::Host);
        }
    }

    #[test]
    fn other_messages() {
        let token = parse_peer_message(
            &object(json!({"type": "login_token", "login_token_b64": b64url_encode(b"t2")})),
            PairingRole::Guest,
        )
        .unwrap();
        assert_eq!(token.login_token.as_deref(), Some(&b"t2"[..]));
        protocol_error(&object(json!({"type": "login_token"})), PairingRole::Guest);
        let failed = parse_peer_message(
            &object(json!({"type": "telegram_login_failed", "reason": "telegram_network"})),
            PairingRole::Host,
        )
        .unwrap();
        assert_eq!(failed.reason.as_deref(), Some("telegram_network"));
        let odd = parse_peer_message(
            &object(json!({"type": "telegram_login_failed", "reason": "<script>"})),
            PairingRole::Host,
        )
        .unwrap();
        assert_eq!(odd.reason.as_deref(), Some("unknown"));
        let done = parse_peer_message(&object(json!({"type": "done"})), PairingRole::Guest).unwrap();
        assert_eq!(done.r#type, MessageType::Done);
    }

    #[test]
    fn grant_message_round_trips() {
        let layout = VaultLayout {
            vault_id: "vlt_unit".to_owned(),
            files_channel_id: -1001,
            sync_channel_id: -1002,
            inbox_channel_id: -1003,
        };
        let parsed = parse_peer_message(&vault_grant_message(&layout, b"sealed"), PairingRole::Host).unwrap();
        assert_eq!(parsed.grant.unwrap().layout, layout);
    }
}
