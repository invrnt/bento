//! Sync-channel fallback messages (`pair_request`, `pair_offer`, ...): plaintext JSON, parsed leniently.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use bento_domain::devices::DevicePlatform;
use bento_domain::errors::DomainError;

use super::codec::{
    DEVICE_ID, FALLBACK_PROTOCOL_VERSION, MAX_FALLBACK_GRANT_BYTES, MAX_FALLBACK_MESSAGE_BYTES, MAX_OFFERED_DEVICES,
    REASON, REQUEST_ID, b64url_decode_value, decode_public_key_value, normalize_device_name_value,
    parse_platform_value, validation_failed,
};
use super::messages::json_int;

/// `pair_request.confirm` of a guest that confirms with a two-digit number.
pub const CONFIRM_NUMBER: &str = "number";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FallbackKind {
    #[serde(rename = "pair_request")]
    Request,
    #[serde(rename = "pair_offer")]
    Offer,
    #[serde(rename = "pair_reveal")]
    Reveal,
    #[serde(rename = "pair_grant")]
    Grant,
    #[serde(rename = "pair_reject")]
    Reject,
}

impl FallbackKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Request => "pair_request",
            Self::Offer => "pair_offer",
            Self::Reveal => "pair_reveal",
            Self::Grant => "pair_grant",
            Self::Reject => "pair_reject",
        }
    }
}

impl fmt::Display for FallbackKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for FallbackKind {
    type Err = DomainError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Ok(match value {
            "pair_request" => Self::Request,
            "pair_offer" => Self::Offer,
            "pair_reveal" => Self::Reveal,
            "pair_grant" => Self::Grant,
            "pair_reject" => Self::Reject,
            _ => return Err(validation_failed("Unknown pairing message kind")),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FallbackRequest {
    pub request_id: String,
    pub device_id: String,
    pub device_name: String,
    pub platform: DevicePlatform,
    pub public_key: Vec<u8>,
    pub commitment: String,
    /// The guest shows a two-digit number (`"confirm": "number"`) instead of emojis.
    pub confirm_number: bool,
    pub message_id: i64,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, PartialEq)]
pub struct FallbackMessage {
    pub kind: FallbackKind,
    pub request_id: String,
    pub message_id: i64,
    pub created_at: DateTime<Utc>,
    pub request: Option<FallbackRequest>,
    pub eph_pub: Option<Vec<u8>>,
    pub offer_eph_pub: Option<Vec<u8>>,
    pub devices_count: Option<i64>,
    pub reason: Option<String>,
    pub grant: Option<Vec<u8>>,
}

impl FallbackMessage {
    fn base(kind: FallbackKind, request_id: String, message_id: i64, created_at: DateTime<Utc>) -> Self {
        Self {
            kind,
            request_id,
            message_id,
            created_at,
            request: None,
            eph_pub: None,
            offer_eph_pub: None,
            devices_count: None,
            reason: None,
            grant: None,
        }
    }
}

impl fmt::Debug for FallbackMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FallbackMessage")
            .field("kind", &self.kind)
            .field("request_id", &self.request_id)
            .field("message_id", &self.message_id)
            .field("created_at", &self.created_at)
            .field("request", &self.request)
            .field("devices_count", &self.devices_count)
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}

/// `payload["v"] != 1` with numeric equality (`1`, `1.0` and `true` all equal 1).
fn is_protocol_version(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Number(number)) => number.as_f64() == Some(FALLBACK_PROTOCOL_VERSION as f64),
        Some(Value::Bool(flag)) => *flag && FALLBACK_PROTOCOL_VERSION == 1,
        _ => false,
    }
}

/// Parse one plaintext pairing message from the Sync channel; anything malformed is ignored (None).
pub fn parse_fallback_message(text: &str, message_id: i64, created_at: DateTime<Utc>) -> Option<FallbackMessage> {
    if text.chars().count() > MAX_FALLBACK_MESSAGE_BYTES {
        return None;
    }
    let payload: Map<String, Value> = match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => map,
        _ => return None,
    };
    if !is_protocol_version(payload.get("v")) {
        return None;
    }
    let kind = match payload.get("bento") {
        Some(Value::String(marker)) => FallbackKind::from_str(marker).ok()?,
        _ => return None,
    };
    let request_id = match payload.get("request_id") {
        Some(Value::String(id)) if REQUEST_ID.is_match(id) => id.clone(),
        _ => return None,
    };
    let mut message = FallbackMessage::base(kind, request_id.clone(), message_id, created_at);
    let parsed: Result<Option<FallbackMessage>, DomainError> = (|| {
        match kind {
            FallbackKind::Request => {
                let device_id = match payload.get("device_id") {
                    Some(Value::String(id)) if DEVICE_ID.is_match(id) => id.clone(),
                    _ => return Ok(None),
                };
                if b64url_decode_value(payload.get("commitment"), 32)?.len() != 32 {
                    return Ok(None);
                }
                let commitment = match payload.get("commitment") {
                    Some(Value::String(commitment)) => commitment.clone(),
                    _ => return Ok(None),
                };
                message.request = Some(FallbackRequest {
                    request_id,
                    device_id,
                    device_name: normalize_device_name_value(payload.get("device_name"))?,
                    platform: parse_platform_value(payload.get("platform")),
                    public_key: decode_public_key_value(payload.get("public_key"))?,
                    commitment,
                    confirm_number: payload.get("confirm").and_then(Value::as_str) == Some(CONFIRM_NUMBER),
                    message_id,
                    created_at,
                });
            }
            FallbackKind::Offer | FallbackKind::Reveal => {
                message.eph_pub = Some(decode_public_key_value(payload.get("eph_pub"))?);
                if kind == FallbackKind::Reveal {
                    match payload.get("offer") {
                        None | Some(Value::Null) => {}
                        offer => message.offer_eph_pub = Some(decode_public_key_value(offer)?),
                    }
                } else {
                    message.devices_count = devices_count(payload.get("devices"));
                }
            }
            FallbackKind::Grant => {
                let grant = b64url_decode_value(payload.get("grant"), MAX_FALLBACK_GRANT_BYTES)?;
                if grant.is_empty() {
                    return Ok(None);
                }
                message.grant = Some(grant);
            }
            FallbackKind::Reject => {
                message.reason = match payload.get("reason") {
                    Some(Value::String(reason)) if REASON.is_match(reason) => Some(reason.clone()),
                    _ => None,
                };
            }
        }
        Ok(Some(message.clone()))
    })();
    parsed.ok().flatten()
}

/// `{"bento": kind, "v": 1, "request_id": ..., **fields}`.
pub fn fallback_payload(kind: FallbackKind, request_id: &str, fields: Map<String, Value>) -> Map<String, Value> {
    let mut payload = Map::new();
    payload.insert("bento".to_owned(), Value::from(kind.as_str()));
    payload.insert("v".to_owned(), Value::from(FALLBACK_PROTOCOL_VERSION));
    payload.insert("request_id".to_owned(), Value::from(request_id));
    for (name, value) in fields {
        payload.insert(name, value);
    }
    payload
}

/// The host's claimed number of active devices (a hint shown to the guest); anything odd is dropped.
fn devices_count(value: Option<&Value>) -> Option<i64> {
    json_int(value).filter(|count| (1..=MAX_OFFERED_DEVICES).contains(count))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::sync_codec::b64url_encode;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, 31, 12, 0, 0).unwrap()
    }

    fn key() -> String {
        b64url_encode(&(0u8..32).collect::<Vec<u8>>())
    }

    #[test]
    fn fallback_messages_are_parsed_or_ignored() {
        let request_id = "r".repeat(32);
        let key = key();
        let request = parse_fallback_message(
            &format!(
                r#"{{"bento":"pair_request","v":1,"request_id":"{request_id}","device_id":"dev_{}","device_name":"Nuevo","platform":"macos","public_key":"{key}","commitment":"{}"}}"#,
                "b".repeat(32),
                b64url_encode(&[0u8; 32])
            ),
            7,
            now(),
        )
        .unwrap();
        assert_eq!(request.kind, FallbackKind::Request);
        let inner = request.request.unwrap();
        assert_eq!(inner.platform, DevicePlatform::Macos);
        assert_eq!(inner.message_id, 7);

        let reveal = parse_fallback_message(
            &format!(
                r#"{{"bento":"pair_reveal","v":1,"request_id":"{request_id}","eph_pub":"{key}","offer":"{key}"}}"#
            ),
            9,
            now(),
        )
        .unwrap();
        assert_eq!(reveal.eph_pub, Some((0u8..32).collect::<Vec<u8>>()));
        assert_eq!(reveal.offer_eph_pub, Some((0u8..32).collect::<Vec<u8>>()));

        let grant = parse_fallback_message(
            &format!(
                r#"{{"bento":"pair_grant","v":1,"request_id":"{request_id}","grant":"{}"}}"#,
                b64url_encode(&[0u8; 60])
            ),
            11,
            now(),
        )
        .unwrap();
        assert_eq!(grant.kind, FallbackKind::Grant);
        assert_eq!(grant.grant, Some(vec![0u8; 60]));

        let offer = parse_fallback_message(
            &format!(r#"{{"bento":"pair_offer","v":1,"request_id":"{request_id}","eph_pub":"{key}","devices":3}}"#),
            12,
            now(),
        )
        .unwrap();
        assert_eq!(offer.devices_count, Some(3));
        let odd_offer = parse_fallback_message(
            &format!(r#"{{"bento":"pair_offer","v":1,"request_id":"{request_id}","eph_pub":"{key}","devices":true}}"#),
            13,
            now(),
        )
        .unwrap();
        assert_eq!(odd_offer.devices_count, None);

        let junk = [
            format!(r#"{{"bento":"pair_grant","v":1,"request_id":"{request_id}","sealed_keyring":"{key}"}}"#),
            format!(r#"{{"bento":"pair_grant","v":1,"request_id":"{request_id}","grant":""}}"#),
            format!(
                r#"{{"bento":"pair_grant","v":1,"request_id":"{request_id}","grant":"{}"}}"#,
                b64url_encode(&vec![0u8; 48 * 1024 + 29])
            ),
            String::new(),
            "plain text".to_owned(),
            "[1]".to_owned(),
            format!(r#"{{"bento":"pair_request","v":2,"request_id":"{request_id}"}}"#),
            format!(r#"{{"bento":"pair_offer","v":1,"request_id":"short","eph_pub":"{key}"}}"#),
            format!(r#"{{"bento":"pair_offer","v":1,"request_id":"{request_id}","eph_pub":"AAAA"}}"#),
            format!(r#"{{"bento":"pair_grant","v":1,"request_id":"{request_id}"}}"#),
            format!(r#"{{"bento":"vault-header","v":1,"request_id":"{request_id}"}}"#),
            format!(
                r#"{{"bento":"pair_request","v":1,"request_id":"{request_id}","device_id":"dev_x","device_name":"","platform":"linux","public_key":"{key}","commitment":"{key}"}}"#
            ),
            "x".repeat(64 * 1024 + 1),
        ];
        for text in junk {
            assert!(parse_fallback_message(&text, 1, now()).is_none(), "{text:.80}");
        }
    }

    #[test]
    fn payloads_carry_the_marker_and_version() {
        let mut fields = Map::new();
        fields.insert("reason".to_owned(), Value::from("device_removed"));
        let payload = fallback_payload(FallbackKind::Reject, &"r".repeat(32), fields);
        assert_eq!(payload["bento"], Value::from("pair_reject"));
        assert_eq!(payload["v"], Value::from(1));
        let text = serde_json::to_string(&Value::Object(payload)).unwrap();
        let parsed = parse_fallback_message(&text, 3, now()).unwrap();
        assert_eq!(parsed.reason.as_deref(), Some("device_removed"));
    }
}
