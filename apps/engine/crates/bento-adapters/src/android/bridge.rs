//! Port of `bento/adapters/android/bridge.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! Calling Kotlin bridges: typed errors from `BridgeException(code, message)` and JSON results.
//!
//! In Python the bridges were Chaquopy proxies called by method name. In Rust each bridge is a trait
//! (`*Bridge`, defined next to the adapter that uses it) that the FFI layer (`bento-ffi`, uniffi callback
//! interfaces) implements over the Kotlin objects. Every bridge method returns `Result<_, BridgeException>`:
//! the raw error the host raised, whose message may hold host-specific details and is never kept.

use std::fmt;
use std::fs::File;

use serde_json::{Map, Value};

use bento_domain::errors::DomainError;

pub const BRIDGE_UNSUPPORTED: &str = "unsupported";
pub const BRIDGE_NOT_FOUND: &str = "not_found";
pub const BRIDGE_PERMISSION_DENIED: &str = "permission_denied";
pub const BRIDGE_CANCELLED: &str = "cancelled";
pub const BRIDGE_IO: &str = "io";

/// The codes Kotlin's `BridgeException.code` may carry (Python `_ERRORS`).
pub const BRIDGE_ERROR_CODES: &[&str] = &[
    BRIDGE_UNSUPPORTED,
    BRIDGE_NOT_FOUND,
    BRIDGE_PERMISSION_DENIED,
    BRIDGE_CANCELLED,
    BRIDGE_IO,
];

/// What a host bridge raised: Kotlin `BridgeException(code, message)` (code set) or any other failure
/// (`code = None`). The message may hold paths or URIs; it is dropped by [`bridge_error`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BridgeException {
    pub code: Option<String>,
    pub message: String,
}

impl BridgeException {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: Some(code.into()),
            message: message.into(),
        }
    }

    /// A failure without a bridge code (an unexpected exception on the host side).
    pub fn unexpected(message: impl Into<String>) -> Self {
        Self {
            code: None,
            message: message.into(),
        }
    }
}

impl fmt::Display for BridgeException {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code.as_deref().unwrap_or("bridge exception"))
    }
}

impl std::error::Error for BridgeException {}

/// A bridge call failed. `code` is the Kotlin `BridgeException.code` (or `io` for anything unexpected).
///
/// Python had one subclass per code (`BridgeUnsupportedError`, `BridgeNotFoundError`, …); here the code says
/// which one, with an `is_*` helper and a constructor per code.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct BridgeError {
    pub code: String,
    pub message: String,
}

impl BridgeError {
    /// `BridgeError(message, code=code)`; an empty message reads as the code.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        let code = code.into();
        let message = message.into();
        let message = if message.is_empty() { code.clone() } else { message };
        Self { code, message }
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(BRIDGE_UNSUPPORTED, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(BRIDGE_NOT_FOUND, message)
    }

    pub fn permission_denied(message: impl Into<String>) -> Self {
        Self::new(BRIDGE_PERMISSION_DENIED, message)
    }

    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::new(BRIDGE_CANCELLED, message)
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self::new(BRIDGE_IO, message)
    }

    pub fn is_unsupported(&self) -> bool {
        self.code == BRIDGE_UNSUPPORTED
    }

    pub fn is_not_found(&self) -> bool {
        self.code == BRIDGE_NOT_FOUND
    }

    pub fn is_permission_denied(&self) -> bool {
        self.code == BRIDGE_PERMISSION_DENIED
    }

    pub fn is_cancelled(&self) -> bool {
        self.code == BRIDGE_CANCELLED
    }

    pub fn is_io(&self) -> bool {
        self.code == BRIDGE_IO
    }
}

/// Python let `BridgeError` surface as a plain exception; through ports that return `DomainError` it keeps
/// the bridge code as `bridge_<code>` (`details.bridge_code`).
impl From<BridgeError> for DomainError {
    fn from(error: BridgeError) -> Self {
        let mut details = Map::new();
        details.insert("bridge_code".to_string(), Value::from(error.code.clone()));
        DomainError {
            code: format!("bridge_{}", error.code),
            message: error.message,
            details,
        }
    }
}

/// Map an exception raised by a bridge call to a typed `BridgeError`.
///
/// Messages are reduced to the code so nothing host-specific (paths, URIs) reaches logs or job errors.
pub fn bridge_error(exc: &BridgeException) -> BridgeError {
    match exc.code.as_deref() {
        Some(code) if BRIDGE_ERROR_CODES.contains(&code) => {
            BridgeError::new(code, format!("bridge call failed: {code}"))
        }
        _ => BridgeError::io("bridge call failed"),
    }
}

/// The result of `bridge.method(*args)` with errors mapped to `BridgeError`.
pub fn call<T>(result: Result<T, BridgeException>) -> Result<T, BridgeError> {
    result.map_err(|exc| bridge_error(&exc))
}

/// `call` for a bridge method that returns JSON text; malformed JSON is a `BridgeIOError`.
pub fn call_json(method: &str, result: Result<String, BridgeException>) -> Result<Value, BridgeError> {
    let raw = call(result)?;
    serde_json::from_str(&raw).map_err(|_| BridgeError::io(format!("{method} returned malformed JSON")))
}

/// The conditions bridge's `time_zone_id()` (`TimeZone.getDefault().id`).
pub trait TimeZoneBridge: Send + Sync {
    fn time_zone_id(&self) -> Result<String, BridgeException>;
}

/// `DeviceConditions.time_zone_id()` (conditions bridge): the device's IANA zone, or None when unusable.
pub fn time_zone_id(bridge: &dyn TimeZoneBridge) -> Option<String> {
    let raw = call(bridge.time_zone_id()).ok()?;
    let value = raw.trim();
    if value.is_empty() || value.chars().count() > 64 || value.chars().any(char::is_whitespace) {
        return None;
    }
    Some(value.to_string())
}

/// `int(value)` of a JSON number that is not a bool (Python `_int`).
pub fn json_int(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|float| float.trunc() as i64)),
        _ => None,
    }
}

/// `str(value or "")` for JSON values: falsy values (missing, null, "", 0, false) give `""`.
pub fn json_str_or_empty(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(true)) => "True".to_string(),
        Some(Value::Number(number)) => {
            if number.as_f64() == Some(0.0) {
                String::new()
            } else {
                number.to_string()
            }
        }
        Some(Value::Array(items)) if items.is_empty() => String::new(),
        Some(Value::Object(map)) if map.is_empty() => String::new(),
        Some(other) => other.to_string(),
    }
}

/// `str(value)` for a JSON value used as an id (numbers and strings as Python prints them).
pub fn json_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Null => "None".to_string(),
        other => other.to_string(),
    }
}

/// Python truthiness of a JSON value (`bool(data.get(...))`).
pub fn json_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|float| float != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

/// Take ownership of a file descriptor a bridge detached for us (`os.fdopen(descriptor)`): the returned file
/// closes it when dropped. Fails for negative or invalid descriptors without taking ownership.
#[cfg(unix)]
#[allow(unsafe_code)]
pub fn adopt_descriptor(descriptor: i64) -> std::io::Result<File> {
    use std::os::fd::{FromRawFd, OwnedFd, RawFd};

    let raw = RawFd::try_from(descriptor)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid descriptor"))?;
    if raw < 0 || !descriptor_is_open(descriptor) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid descriptor",
        ));
    }
    // SAFETY: the bridge detached `raw` (`ParcelFileDescriptor.detachFd()`) and handed its ownership to this
    // process; it is open (checked above) and nothing else in Rust owns it, so wrapping it once is sound.
    let owned = unsafe { OwnedFd::from_raw_fd(raw) };
    Ok(File::from(owned))
}

#[cfg(not(unix))]
pub fn adopt_descriptor(_descriptor: i64) -> std::io::Result<File> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "descriptors are only adopted on unix hosts",
    ))
}

/// `os.fstat(descriptor)` succeeds: the descriptor is open in this process.
pub fn descriptor_is_open(descriptor: i64) -> bool {
    if descriptor < 0 {
        return false;
    }
    if cfg!(unix) {
        std::fs::metadata(format!("/dev/fd/{descriptor}")).is_ok()
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_exceptions_map_to_typed_errors_without_leaking_messages() {
        assert!(bridge_error(&BridgeException::new("unsupported", "/secret/path")).is_unsupported());
        assert!(bridge_error(&BridgeException::new("not_found", "")).is_not_found());
        assert!(bridge_error(&BridgeException::new("permission_denied", "")).is_permission_denied());
        let unknown = bridge_error(&BridgeException::unexpected("content://media/42 exploded"));
        assert!(unknown.is_io() && !unknown.to_string().contains("content://"));
        let mapped = bridge_error(&BridgeException::new("cancelled", "/secret/path"));
        assert_eq!(mapped.code, "cancelled");
        assert!(!mapped.to_string().contains("/secret"));
        let odd = bridge_error(&BridgeException::new("weird", "x"));
        assert!(odd.is_io());

        let broken = call_json("snapshot", Ok("{not json".to_string())).unwrap_err();
        assert!(broken.is_io());
        assert_eq!(broken.message, "snapshot returned malformed JSON");
    }

    struct Zone(Result<String, BridgeException>);

    impl TimeZoneBridge for Zone {
        fn time_zone_id(&self) -> Result<String, BridgeException> {
            self.0.clone()
        }
    }

    #[test]
    fn time_zone_id_rejects_unusable_values() {
        assert_eq!(
            time_zone_id(&Zone(Ok(" America/Bogota ".into()))).as_deref(),
            Some("America/Bogota")
        );
        assert_eq!(time_zone_id(&Zone(Ok(String::new()))), None);
        assert_eq!(time_zone_id(&Zone(Ok("Europe/ Paris".into()))), None);
        assert_eq!(time_zone_id(&Zone(Ok("x".repeat(65)))), None);
        assert_eq!(time_zone_id(&Zone(Err(BridgeException::new("io", "")))), None);
    }

    #[test]
    fn json_helpers_follow_python_semantics() {
        assert_eq!(json_int(Some(&Value::from(3))), Some(3));
        assert_eq!(json_int(Some(&Value::from(3.9))), Some(3));
        assert_eq!(json_int(Some(&Value::Bool(true))), None);
        assert_eq!(json_int(Some(&Value::from("3"))), None);
        assert_eq!(json_int(None), None);
        assert_eq!(json_str_or_empty(Some(&Value::from(""))), "");
        assert_eq!(json_str_or_empty(Some(&Value::from(42))), "42");
        assert_eq!(json_str(&Value::from(42)), "42");
        assert!(json_truthy(Some(&Value::from(1))) && !json_truthy(Some(&Value::from(0))));
    }

    #[cfg(unix)]
    #[test]
    fn adopt_descriptor_takes_ownership_of_an_open_descriptor() {
        use std::io::Read;
        use std::os::fd::IntoRawFd;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.bin");
        std::fs::write(&path, b"payload").unwrap();
        let raw = File::open(&path).unwrap().into_raw_fd();
        assert!(descriptor_is_open(i64::from(raw)));
        let mut file = adopt_descriptor(i64::from(raw)).unwrap();
        let mut body = Vec::new();
        file.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"payload");
        assert!(adopt_descriptor(-1).is_err());
    }
}
