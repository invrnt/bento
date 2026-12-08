//! Port of `bento/adapters/pairing/frames.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! Relay wire format (`docs/api/pairing-relay-contract.md` § Frames).
//!
//! Server → client control frames are small JSON text frames; everything Bento sends between the
//! devices travels as opaque binary frames (`type u8 || payload`, built by the pairing crypto session).

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde_json::Value;

use bento_domain::pairing::{PairingRole, RoomMode, default_room_mode};

/// Largest binary frame the relay forwards.
pub const MAX_FRAME_BYTES: usize = 64 * 1024;
/// Binary frames one side may send per room.
pub const MAX_FRAMES_PER_SIDE: usize = 128;
pub const MAX_CONTROL_FRAME_BYTES: usize = 1024;
pub const CLOSE_COMMAND: &str = r#"{"type":"close"}"#;
pub const CLOSE_NORMAL: u16 = 1000;
pub const CLOSE_EXPIRED: u16 = 4000;
pub const CLOSE_ERROR: u16 = 4001;

/// `^[0-9A-HJKMNP-TV-Z]{4}$`: four upper-case Crockford Base32 characters.
pub const NAMEPLATE_ALPHABET: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Relay error code → `PairingError` code.
pub const RELAY_ERROR_CODES: &[(&str, &str)] = &[
    ("nameplate_taken", "pairing_nameplate_taken"),
    ("room_not_found", "pairing_room_not_found"),
    ("room_full", "pairing_room_full"),
    ("expired", "pairing_expired"),
    ("rate_limited", "pairing_rate_limited"),
    ("message_too_large", "pairing_protocol"),
    ("protocol", "pairing_protocol"),
];

/// Whether `relay_code` is one of the relay's documented error codes (`RELAY_ERROR_CODES` keys).
pub fn is_relay_error_code(relay_code: &str) -> bool {
    RELAY_ERROR_CODES.iter().any(|(key, _)| *key == relay_code)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RelayFrameType {
    Welcome,
    PeerJoined,
    PeerLeft,
    Error,
    Closed,
}

impl RelayFrameType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Welcome => "welcome",
            Self::PeerJoined => "peer_joined",
            Self::PeerLeft => "peer_left",
            Self::Error => "error",
            Self::Closed => "closed",
        }
    }
}

impl FromStr for RelayFrameType {
    type Err = RelayFrameError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "welcome" => Ok(Self::Welcome),
            "peer_joined" => Ok(Self::PeerJoined),
            "peer_left" => Ok(Self::PeerLeft),
            "error" => Ok(Self::Error),
            "closed" => Ok(Self::Closed),
            _ => Err(RelayFrameError::new("unknown control frame")),
        }
    }
}

impl fmt::Display for RelayFrameType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RelayEvent {
    pub r#type: RelayFrameType,
    pub role: Option<PairingRole>,
    pub expires_at: Option<DateTime<Utc>>,
    pub code: Option<String>,
    pub reason: Option<String>,
}

impl RelayEvent {
    pub fn new(r#type: RelayFrameType) -> Self {
        Self {
            r#type,
            role: None,
            expires_at: None,
            code: None,
            reason: None,
        }
    }
}

/// A control frame that does not follow the relay contract.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct RelayFrameError {
    pub message: String,
}

impl RelayFrameError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// An invalid relay URL or room address (Python `ValueError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct RelayUrlError {
    pub message: String,
}

impl RelayUrlError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

pub fn parse_control_frame(text: &str) -> Result<RelayEvent, RelayFrameError> {
    if text.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(RelayFrameError::new("control frame too large"));
    }
    let payload: Value = serde_json::from_str(text).map_err(|_| RelayFrameError::new("control frame is not JSON"))?;
    let Value::Object(payload) = payload else {
        return Err(RelayFrameError::new("control frame is not an object"));
    };
    let frame_type = payload
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| RelayFrameError::new("unknown control frame"))?
        .parse::<RelayFrameType>()?;
    match frame_type {
        RelayFrameType::Welcome => {
            let invalid = || RelayFrameError::new("invalid welcome frame");
            let role = payload
                .get("role")
                .and_then(Value::as_str)
                .and_then(|value| value.parse::<PairingRole>().ok())
                .ok_or_else(invalid)?;
            let raw_expiry = payload.get("expires_at").and_then(Value::as_str).ok_or_else(invalid)?;
            let expires_at = parse_aware_datetime(raw_expiry)?;
            Ok(RelayEvent {
                role: Some(role),
                expires_at: Some(expires_at),
                ..RelayEvent::new(frame_type)
            })
        }
        RelayFrameType::Error => {
            let code = payload
                .get("code")
                .and_then(Value::as_str)
                .ok_or_else(|| RelayFrameError::new("invalid error frame"))?;
            Ok(RelayEvent {
                code: Some(code.to_string()),
                ..RelayEvent::new(frame_type)
            })
        }
        RelayFrameType::Closed => {
            let reason = payload
                .get("reason")
                .and_then(Value::as_str)
                .ok_or_else(|| RelayFrameError::new("invalid closed frame"))?;
            Ok(RelayEvent {
                reason: Some(reason.to_string()),
                ..RelayEvent::new(frame_type)
            })
        }
        _ => Ok(RelayEvent::new(frame_type)),
    }
}

/// `datetime.fromisoformat` for the relay's `expires_at`, which must carry a time zone.
fn parse_aware_datetime(raw: &str) -> Result<DateTime<Utc>, RelayFrameError> {
    let text = raw.trim();
    if let Ok(parsed) = DateTime::parse_from_rfc3339(text) {
        return Ok(parsed.with_timezone(&Utc));
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f%:z",
        "%Y-%m-%d %H:%M:%S%.f%:z",
        "%Y-%m-%dT%H:%M:%S%.f%z",
    ] {
        if let Ok(parsed) = DateTime::parse_from_str(text, format) {
            return Ok(parsed.with_timezone(&Utc));
        }
    }
    let naive_formats = ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M"];
    if naive_formats
        .iter()
        .any(|format| chrono::NaiveDateTime::parse_from_str(text, format).is_ok())
    {
        return Err(RelayFrameError::new("welcome expiry has no time zone"));
    }
    Err(RelayFrameError::new("invalid welcome frame"))
}

pub fn pairing_error_code(relay_code: Option<&str>) -> &'static str {
    let relay_code = relay_code.unwrap_or("");
    RELAY_ERROR_CODES
        .iter()
        .find(|(key, _)| *key == relay_code)
        .map(|(_, code)| *code)
        .unwrap_or("pairing_protocol")
}

pub const LOOPBACK_HOSTS: &[&str] = &["127.0.0.1", "::1", "localhost"];

/// The pieces of `urllib.parse.urlsplit` this module needs, with the same semantics.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct SplitUrl {
    scheme: String,
    netloc: String,
    path: String,
    query: String,
    fragment: String,
}

fn urlsplit(url: &str) -> SplitUrl {
    let mut rest = url;
    let mut scheme = String::new();
    if let Some(colon) = rest.find(':') {
        let candidate = &rest[..colon];
        let valid = candidate
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
            && candidate
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if valid {
            scheme = candidate.to_ascii_lowercase();
            rest = &rest[colon + 1..];
        }
    }
    let mut netloc = String::new();
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        netloc = after[..end].to_string();
        rest = &after[end..];
    }
    let mut fragment = String::new();
    if let Some(hash) = rest.find('#') {
        fragment = rest[hash + 1..].to_string();
        rest = &rest[..hash];
    }
    let mut query = String::new();
    if let Some(question) = rest.find('?') {
        query = rest[question + 1..].to_string();
        rest = &rest[..question];
    }
    SplitUrl {
        scheme,
        netloc,
        path: rest.to_string(),
        query,
        fragment,
    }
}

impl SplitUrl {
    /// `(has_userinfo, hostinfo)`.
    fn hostinfo(&self) -> (bool, &str) {
        match self.netloc.rfind('@') {
            Some(at) => (true, &self.netloc[at + 1..]),
            None => (false, self.netloc.as_str()),
        }
    }

    /// Lower-cased host without brackets; `None` when empty.
    fn hostname(&self) -> Option<String> {
        let (_, hostinfo) = self.hostinfo();
        let host = if let Some(bracketed) = hostinfo.strip_prefix('[') {
            bracketed.split(']').next().unwrap_or("")
        } else {
            hostinfo.split(':').next().unwrap_or("")
        };
        if host.is_empty() {
            None
        } else {
            Some(host.to_ascii_lowercase())
        }
    }

    /// `Ok(None)` when absent; `Err` when not a number in `0..=65535` (Python raises `ValueError`).
    fn port(&self) -> Result<Option<u16>, ()> {
        let (_, hostinfo) = self.hostinfo();
        let port = if hostinfo.starts_with('[') {
            match hostinfo.split_once(']') {
                Some((_, after)) => after.strip_prefix(':').unwrap_or(""),
                None => "",
            }
        } else {
            match hostinfo.split_once(':') {
                Some((_, port)) => port,
                None => "",
            }
        };
        if port.is_empty() {
            return Ok(None);
        }
        if !port.chars().all(|c| c.is_ascii_digit()) {
            return Err(());
        }
        port.parse::<u32>()
            .ok()
            .filter(|value| *value <= 65535)
            .map(|value| Some(value as u16))
            .ok_or(())
    }

    fn unsplit(&self) -> String {
        let mut url = String::new();
        if !self.scheme.is_empty() {
            url.push_str(&self.scheme);
            url.push(':');
        }
        if !self.netloc.is_empty() {
            url.push_str("//");
            url.push_str(&self.netloc);
        }
        url.push_str(&self.path);
        if !self.query.is_empty() {
            url.push('?');
            url.push_str(&self.query);
        }
        if !self.fragment.is_empty() {
            url.push('#');
            url.push_str(&self.fragment);
        }
        url
    }
}

/// `wss://host[:port]` without query or trailing slash; `""` when unset.
///
/// Plain `ws://` is accepted only for loopback hosts (local `npm run dev` of `apps/relay`).
/// Fails for anything else.
pub fn normalize_relay_url(relay_url: &str) -> Result<String, RelayUrlError> {
    let value = relay_url.trim();
    if value.is_empty() {
        return Ok(String::new());
    }
    let parts = urlsplit(value);
    if parts.port().is_err() {
        return Err(RelayUrlError::new("relay_url has an invalid port"));
    }
    let host = parts.hostname();
    let (has_userinfo, _) = parts.hostinfo();
    if host.is_none() || has_userinfo || !parts.query.is_empty() || !parts.fragment.is_empty() {
        return Err(RelayUrlError::new("relay_url must be a plain wss:// origin"));
    }
    let host = host.unwrap_or_default();
    if parts.scheme == "ws" && !LOOPBACK_HOSTS.contains(&host.as_str()) {
        return Err(RelayUrlError::new(
            "relay_url must use wss:// (ws:// is only allowed for loopback hosts)",
        ));
    }
    if parts.scheme != "ws" && parts.scheme != "wss" {
        return Err(RelayUrlError::new("relay_url must be a wss:// origin"));
    }
    let normalized = SplitUrl {
        scheme: parts.scheme.clone(),
        netloc: parts.netloc.clone(),
        path: parts.path.trim_end_matches('/').to_string(),
        query: String::new(),
        fragment: String::new(),
    };
    Ok(normalized.unsplit())
}

fn valid_nameplate(nameplate: &str) -> bool {
    nameplate.len() == 4 && nameplate.chars().all(|c| NAMEPLATE_ALPHABET.contains(c))
}

/// `mode` is sent only when it differs from the role's default, so old relays keep working for the usual flow.
pub fn room_url(
    relay_url: &str,
    nameplate: &str,
    role: PairingRole,
    mode: Option<RoomMode>,
) -> Result<String, RelayUrlError> {
    if !valid_nameplate(nameplate) {
        return Err(RelayUrlError::new(
            "nameplate must be four upper-case Crockford Base32 characters",
        ));
    }
    let mut url = format!("{relay_url}/v1/rooms/{nameplate}?role={}", role.as_str());
    if let Some(mode) = mode {
        if mode != default_room_mode(role) {
            url.push_str("&mode=");
            url.push_str(mode.as_str());
        }
    }
    Ok(url)
}

pub fn health_url(relay_url: &str) -> String {
    let parts = urlsplit(relay_url);
    let scheme = if parts.scheme == "wss" { "https" } else { "http" };
    SplitUrl {
        scheme: scheme.to_string(),
        netloc: parts.netloc,
        path: format!("{}/v1/health", parts.path),
        query: String::new(),
        fragment: String::new(),
    }
    .unsplit()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_control_frames() {
        let welcome =
            parse_control_frame(r#"{"type":"welcome","role":"guest","expires_at":"2026-10-31T12:10:00.000Z"}"#)
                .unwrap();
        assert_eq!(welcome.r#type, RelayFrameType::Welcome);
        assert_eq!(welcome.role, Some(PairingRole::Guest));
        assert!(welcome.expires_at.is_some());
        assert_eq!(
            parse_control_frame(r#"{"type":"peer_joined"}"#).unwrap().r#type,
            RelayFrameType::PeerJoined
        );
        assert_eq!(
            parse_control_frame(r#"{"type":"peer_left"}"#).unwrap().r#type,
            RelayFrameType::PeerLeft
        );
        assert_eq!(
            parse_control_frame(r#"{"type":"error","code":"room_full"}"#)
                .unwrap()
                .code
                .as_deref(),
            Some("room_full")
        );
        assert_eq!(
            parse_control_frame(r#"{"type":"closed","reason":"burned"}"#)
                .unwrap()
                .reason
                .as_deref(),
            Some("burned")
        );
    }

    #[test]
    fn parse_control_frame_rejects_malformed_frames() {
        let padded = format!(r#"{{"type":"peer_left","pad":"{}"}}"#, "x".repeat(2048));
        let cases = [
            "",
            "not json",
            "[]",
            r#"{"type":"surprise"}"#,
            r#"{"type":"welcome","role":"admin","expires_at":"2026-10-31T12:10:00Z"}"#,
            r#"{"type":"welcome","role":"host","expires_at":"2026-10-31T12:10:00"}"#,
            r#"{"type":"error"}"#,
            r#"{"type":"closed","reason":4}"#,
            padded.as_str(),
        ];
        for text in cases {
            assert!(parse_control_frame(text).is_err(), "accepted {text:?}");
        }
    }

    #[test]
    fn relay_error_codes_map_to_pairing_codes() {
        assert_eq!(pairing_error_code(Some("nameplate_taken")), "pairing_nameplate_taken");
        assert_eq!(pairing_error_code(Some("room_not_found")), "pairing_room_not_found");
        assert_eq!(pairing_error_code(Some("room_full")), "pairing_room_full");
        assert_eq!(pairing_error_code(Some("expired")), "pairing_expired");
        assert_eq!(pairing_error_code(Some("rate_limited")), "pairing_rate_limited");
        assert_eq!(pairing_error_code(Some("message_too_large")), "pairing_protocol");
        assert_eq!(pairing_error_code(Some("anything else")), "pairing_protocol");
        assert_eq!(pairing_error_code(None), "pairing_protocol");
    }

    #[test]
    fn normalize_relay_url_accepts_wss_and_loopback_ws() {
        let cases = [
            ("", ""),
            ("  ", ""),
            (
                "wss://bento-relay.example.workers.dev",
                "wss://bento-relay.example.workers.dev",
            ),
            (
                "wss://bento-relay.example.workers.dev/",
                "wss://bento-relay.example.workers.dev",
            ),
            ("wss://relay.example:8443/base/", "wss://relay.example:8443/base"),
            ("ws://127.0.0.1:8787", "ws://127.0.0.1:8787"),
            ("ws://localhost:8787/", "ws://localhost:8787"),
            ("ws://[::1]:8787", "ws://[::1]:8787"),
        ];
        for (value, expected) in cases {
            assert_eq!(normalize_relay_url(value).unwrap(), expected, "{value:?}");
        }
    }

    #[test]
    fn normalize_relay_url_rejects_everything_else() {
        let cases = [
            "ws://relay.example.com",
            "ws://192.168.1.20:8787",
            "ws://127.0.0.1.example.com",
            "https://relay.example.com",
            "http://127.0.0.1:8787",
            "relay.example.com",
            "wss://",
            "wss://user:secret@relay.example.com",
            "wss://relay.example.com?x=1",
            "wss://relay.example.com#frag",
            "wss://relay.example.com:99999",
        ];
        for value in cases {
            let error = normalize_relay_url(value).expect_err(value);
            assert!(error.message.contains("relay_url"), "{value:?}: {}", error.message);
        }
    }

    #[test]
    fn room_and_health_urls() {
        assert_eq!(
            room_url("wss://relay.example", "K7Q2", PairingRole::Host, None).unwrap(),
            "wss://relay.example/v1/rooms/K7Q2?role=host"
        );
        assert_eq!(
            room_url("ws://127.0.0.1:8787", "0Z9A", PairingRole::Guest, None).unwrap(),
            "ws://127.0.0.1:8787/v1/rooms/0Z9A?role=guest"
        );
        assert_eq!(
            room_url("wss://r.example", "K7Q2", PairingRole::Host, Some(RoomMode::Open)).unwrap(),
            "wss://r.example/v1/rooms/K7Q2?role=host"
        );
        assert_eq!(
            room_url("wss://r.example", "K7Q2", PairingRole::Guest, Some(RoomMode::Join)).unwrap(),
            "wss://r.example/v1/rooms/K7Q2?role=guest"
        );
        assert_eq!(
            room_url("wss://r.example", "K7Q2", PairingRole::Guest, Some(RoomMode::Open)).unwrap(),
            "wss://r.example/v1/rooms/K7Q2?role=guest&mode=open"
        );
        assert_eq!(
            room_url("wss://r.example", "K7Q2", PairingRole::Host, Some(RoomMode::Join)).unwrap(),
            "wss://r.example/v1/rooms/K7Q2?role=host&mode=join"
        );
        for invalid in ["k7q2", "K7Q", "K7QU", "K7QI", "K7Q2X", "../a"] {
            let error = room_url("wss://relay.example", invalid, PairingRole::Host, None).expect_err(invalid);
            assert!(error.message.contains("nameplate must be four"));
        }
        assert_eq!(health_url("wss://relay.example"), "https://relay.example/v1/health");
        assert_eq!(health_url("ws://127.0.0.1:8787"), "http://127.0.0.1:8787/v1/health");
    }
}
