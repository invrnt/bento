//! Pairing error codes, protocol limits and the encoding/validation helpers shared by both transports.

use std::str::FromStr;

use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use once_cell::sync::Lazy;
use rand::RngExt as _;
use regex::Regex;
use serde_json::{Map, Value};

use bento_domain::devices::DevicePlatform;
use bento_domain::errors::DomainError;
use bento_domain::pairing::{CROCKFORD_ALPHABET, PairingCode};

pub const PAIRING_TTL_SECONDS: f64 = 600.0;
pub const FALLBACK_REQUEST_TTL_SECONDS: f64 = 900.0;
pub const MAX_DEVICE_NAME_CHARS: usize = 64;
pub const MAX_LOGIN_TOKEN_BYTES: usize = 512;
pub const MAX_SEALED_KEYRING_BYTES: usize = 48 * 1024;
/// A fallback grant is `nonce 12B || AES-256-GCM(sealed keyring) || tag 16B`.
pub const MAX_FALLBACK_GRANT_BYTES: usize = MAX_SEALED_KEYRING_BYTES + 28;
pub const MAX_FALLBACK_MESSAGE_BYTES: usize = 64 * 1024;
/// Longer fallback messages are posted as `.bpair` documents instead of text (Telegram allows 4096).
pub const MAX_FALLBACK_TEXT_CHARS: usize = 3500;
pub const FALLBACK_PROTOCOL_VERSION: i64 = 1;
/// Grants a Sync-channel guest keeps, unopened, until the user confirms the emojis.
pub const MAX_PENDING_GRANTS: usize = 16;
pub const MAX_OFFERED_DEVICES: i64 = 1000;

pub(crate) static DEVICE_ID: Lazy<Regex> = Lazy::new(|| Regex::new(r"^dev_[0-9A-Za-z_]{1,64}$").expect("regex"));
pub(crate) static VAULT_ID: Lazy<Regex> = Lazy::new(|| Regex::new(r"^vlt_[0-9A-Za-z_-]{1,64}$").expect("regex"));
pub(crate) static REQUEST_ID: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[0-9A-Za-z_-]{16,64}$").expect("regex"));
pub(crate) static REASON: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[a-z0-9_]{1,64}$").expect("regex"));
/// `reason` of a `rejected` frame or `pair_reject` sent to a guest whose device id was removed.
pub const DEVICE_REMOVED_REASON: &str = "device_removed";
/// `pair_reject.reason` when the person picked another number than the one this exchange derived.
pub const NUMBER_MISMATCH_REASON: &str = "number_mismatch";
static B64URL: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[A-Za-z0-9_-]*={0,2}$").expect("regex"));
pub(crate) const MAX_CHANNEL_ID: i64 = 1 << 62;

/// Decoding tolerates non-zero trailing bits, as earlier Bento versions did.
const LENIENT_B64URL: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

pub(crate) const ERROR_MESSAGES: &[(&str, &str)] = &[
    (
        "pairing_code_mismatch",
        "The pairing code does not match on both devices",
    ),
    ("pairing_peer_left", "The other device left the pairing"),
    ("pairing_timeout", "The other device did not answer in time"),
    ("pairing_expired", "The pairing code expired"),
    ("pairing_room_not_found", "No device is waiting for this code"),
    ("pairing_room_full", "This pairing code was already used"),
    ("pairing_relay_unavailable", "The pairing relay is unreachable"),
    ("pairing_rate_limited", "Too many pairing attempts; wait a minute"),
    ("pairing_protocol", "The other device sent an invalid pairing message"),
    (
        "pairing_grant_invalid",
        "The vault access sent by the other device is invalid",
    ),
    (
        "pairing_commitment_mismatch",
        "The new device's keys do not match its request",
    ),
    ("pairing_request_taken", "Another device answered this request"),
    (
        "pairing_vault_ambiguous",
        "This Telegram account has several Bento vaults; pair with a code or the recovery code",
    ),
    (
        "pairing_device_removed",
        "This device was removed from the vault; it must join again with a new identity",
    ),
    (
        "pairing_number_mismatch",
        "The number picked on the other device did not match; nothing was shared",
    ),
    (
        "pairing_phone_mismatch",
        "The Telegram account that answered is not the phone number you typed; nothing was installed",
    ),
    (
        "pairing_phone_unavailable",
        "Telegram did not share this account's phone number, so phone sign-in is off on this device",
    ),
    ("pairing_request_expired", "The pairing request expired"),
    ("pairing_internal", "Pairing failed unexpectedly"),
];

/// `pairing_relay_unavailable` with `details.reason = "relay_outdated"`: the relay ignores `mode=open` for guests.
pub(crate) const RELAY_OUTDATED_MESSAGE: &str =
    "The pairing relay does not support showing the code on the new device yet";

/// The user-facing message of a pairing error code (`"Pairing failed"` for unknown codes).
pub(crate) fn error_message(code: &str) -> Option<&'static str> {
    ERROR_MESSAGES
        .iter()
        .find(|(known, _)| *known == code)
        .map(|(_, message)| *message)
}

/// A `DomainError` with an empty `details` map (the shape of every `PairingError`).
pub(crate) fn domain_error(code: &str, message: &str) -> DomainError {
    DomainError {
        code: code.to_owned(),
        message: message.to_owned(),
        details: Map::new(),
    }
}

/// A pairing error: a `DomainError` whose code starts with `pairing_`.
pub fn pairing_error_with(code: &str, message: &str) -> DomainError {
    domain_error(code, message)
}

pub fn pairing_error(code: &str) -> DomainError {
    domain_error(code, error_message(code).unwrap_or("Pairing failed"))
}

/// `ValidationFailedError(message)`.
pub(crate) fn validation_failed(message: &str) -> DomainError {
    domain_error("validation_failed", message)
}

pub(crate) fn validation_failed_with(message: &str, details: Map<String, Value>) -> DomainError {
    DomainError {
        code: "validation_failed".to_owned(),
        message: message.to_owned(),
        details,
    }
}

// Encoding helpers ---------------------------------------------------------------------------------

/// Strict URL-safe base64 (optional padding). Raises `ValidationFailedError`.
pub fn b64url_decode(value: &str, max_bytes: usize) -> Result<Vec<u8>, DomainError> {
    if value.chars().count() > (max_bytes * 4) / 3 + 4 || !B64URL.is_match(value) {
        return Err(validation_failed("Invalid base64url value"));
    }
    let body = value.trim_end_matches('=');
    if body.len() % 4 == 1 {
        return Err(validation_failed("Invalid base64url value"));
    }
    let decoded = LENIENT_B64URL
        .decode(body)
        .map_err(|_| validation_failed("Invalid base64url value"))?;
    if decoded.len() > max_bytes {
        return Err(validation_failed("Value is too large"));
    }
    Ok(decoded)
}

/// `b64url_decode` over an untrusted JSON value: anything but a string is invalid.
pub(crate) fn b64url_decode_value(value: Option<&Value>, max_bytes: usize) -> Result<Vec<u8>, DomainError> {
    match value {
        Some(Value::String(text)) => b64url_decode(text, max_bytes),
        _ => Err(validation_failed("Invalid base64url value")),
    }
}

/// A device's X25519 public key as stored in `Device.public_key` (unpadded base64url of 32 bytes).
pub fn decode_public_key(value: &str) -> Result<Vec<u8>, DomainError> {
    let key = b64url_decode(value, 32)?;
    if key.len() != 32 {
        return Err(validation_failed("Device public keys are 32 bytes"));
    }
    Ok(key)
}

pub(crate) fn decode_public_key_value(value: Option<&Value>) -> Result<Vec<u8>, DomainError> {
    match value {
        Some(Value::String(text)) => decode_public_key(text),
        _ => Err(validation_failed("Invalid base64url value")),
    }
}

/// Random nameplate (20 bits) and SPAKE2 secret (40 bits) from the unambiguous Crockford alphabet.
pub fn generate_pairing_code() -> PairingCode {
    let alphabet: Vec<char> = CROCKFORD_ALPHABET.chars().collect();
    let mut rng = rand::rng();
    let mut pick = |count: usize| -> String {
        (0..count)
            .map(|_| alphabet[rng.random_range(0..alphabet.len())])
            .collect()
    };
    let nameplate = pick(4);
    let secret = pick(8);
    PairingCode { nameplate, secret }
}

/// Whitespace for word splitting (`str.split` rules): Unicode `White_Space` plus the ASCII information separators.
fn is_str_whitespace(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Unicode general category `Cf` (format characters), Unicode 15.
fn is_format_char(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

/// Unicode general category `Co` (private use).
fn is_private_use(c: char) -> bool {
    matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD)
}

/// Code points that are always `Cn`: noncharacters and the unassigned planes 4-13.
/// Unassigned code points inside the assigned planes are not detected (no Unicode tables in this crate).
fn is_unassigned(c: char) -> bool {
    let value = c as u32;
    (0xFDD0..=0xFDEF).contains(&value) || (value & 0xFFFE) == 0xFFFE || (0x40000..=0xDFFFF).contains(&value)
}

/// Categories `Cc`, `Cf`, `Cs`, `Co`, `Cn` (surrogates cannot occur in a Rust `char`).
pub(crate) fn is_invalid_name_char(c: char) -> bool {
    c.is_control() || is_format_char(c) || is_private_use(c) || is_unassigned(c)
}

/// Printable text: no `C*` or `Z*` characters except the ASCII space.
pub(crate) fn is_printable(text: &str) -> bool {
    text.chars()
        .all(|c| c == ' ' || !(is_invalid_name_char(c) || is_str_whitespace(c)))
}

/// Trimmed, single-spaced, 1..64 characters, without control or format characters.
pub fn normalize_device_name(value: &str) -> Result<String, DomainError> {
    let name = value
        .split(is_str_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if name.is_empty() || name.chars().count() > MAX_DEVICE_NAME_CHARS {
        let mut details = Map::new();
        details.insert("max_length".to_owned(), Value::from(MAX_DEVICE_NAME_CHARS as i64));
        return Err(validation_failed_with(
            "Device name must have 1 to 64 characters",
            details,
        ));
    }
    if name.chars().any(is_invalid_name_char) {
        return Err(validation_failed("Device name contains invalid characters"));
    }
    Ok(name)
}

/// `normalize_device_name` over an untrusted JSON value.
pub(crate) fn normalize_device_name_value(value: Option<&Value>) -> Result<String, DomainError> {
    match value {
        Some(Value::String(text)) => normalize_device_name(text),
        _ => Err(validation_failed("Device name must be text")),
    }
}

pub fn parse_platform(value: &str) -> DevicePlatform {
    DevicePlatform::from_str(value).unwrap_or(DevicePlatform::Other)
}

pub(crate) fn parse_platform_value(value: Option<&Value>) -> DevicePlatform {
    match value {
        Some(Value::String(text)) => parse_platform(text),
        _ => DevicePlatform::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::sync_codec::b64url_encode;

    #[test]
    fn base64url_round_trip_and_hostile_values() {
        assert_eq!(
            b64url_decode(&b64url_encode(b"\xff\x00"), 2).unwrap(),
            b"\xff\x00".to_vec()
        );
        for bad in ["a", "a+b/", "abc$", &"A".repeat(100)] {
            assert_eq!(b64url_decode(bad, 8).unwrap_err().code, "validation_failed", "{bad}");
        }
        assert!(b64url_decode_value(Some(&Value::from(3)), 8).is_err());
        assert!(b64url_decode_value(Some(&Value::Null), 8).is_err());
        assert!(b64url_decode_value(None, 8).is_err());
        assert!(decode_public_key(&b64url_encode(&[0u8; 33])).is_err());
        assert_eq!(decode_public_key(&b64url_encode(&[7u8; 32])).unwrap(), vec![7u8; 32]);
    }

    #[test]
    fn device_names_are_normalized() {
        assert_eq!(normalize_device_name("  Mi\tPortátil  ").unwrap(), "Mi Portátil");
        assert!(normalize_device_name("\u{200b}zero-width").is_err());
        assert!(normalize_device_name("evil\u{202e}name").is_err());
        assert!(normalize_device_name("bell\u{07}").is_err());
        assert!(normalize_device_name("").is_err());
        assert!(normalize_device_name("   ").is_err());
        assert!(normalize_device_name(&"x".repeat(65)).is_err());
        assert_eq!(normalize_device_name(&"x".repeat(64)).unwrap().len(), 64);
        assert!(normalize_device_name_value(Some(&Value::from(vec!["list"]))).is_err());
    }

    #[test]
    fn generated_codes_use_the_unambiguous_alphabet() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..500 {
            let code = generate_pairing_code();
            let text = code.format();
            assert!(seen.insert(text.clone()));
            let parts: Vec<&str> = text.split('-').collect();
            assert_eq!(parts.len(), 3);
            assert!(parts.iter().all(|part| part.len() == 4));
            assert!(parts.concat().chars().all(|c| CROCKFORD_ALPHABET.contains(c)));
            assert!(!text.chars().any(|c| "ILOU".contains(c)));
            assert_eq!(PairingCode::parse(&text).unwrap().format(), text);
            assert_eq!(
                PairingCode::parse(&PairingCode::parse(&text).unwrap().link())
                    .unwrap()
                    .format(),
                text
            );
        }
        assert_eq!(
            PairingCode::parse("https://bento.example/join/#v=1&c=K7Q2-MXR9-T4WA")
                .unwrap()
                .format(),
            "K7Q2-MXR9-T4WA"
        );
    }

    #[test]
    fn platforms_fall_back_to_other() {
        assert_eq!(parse_platform("linux"), DevicePlatform::Linux);
        assert_eq!(parse_platform("beos"), DevicePlatform::Other);
        assert_eq!(parse_platform_value(Some(&Value::from(1))), DevicePlatform::Other);
    }

    #[test]
    fn printable_versions() {
        assert!(is_printable("0.1.0 beta"));
        assert!(!is_printable("0.1\n"));
        assert!(!is_printable("0.1\u{200b}"));
    }

    #[test]
    fn pairing_errors_carry_known_messages() {
        let error = pairing_error("pairing_expired");
        assert_eq!(error.code, "pairing_expired");
        assert_eq!(error.message, "The pairing code expired");
        assert_eq!(pairing_error("pairing_whatever").message, "Pairing failed");
    }
}
