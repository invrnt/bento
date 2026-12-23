//! Translation of MTProto (grammers) failures into Bento domain errors, never echoing request payloads.
//!
//! Telethon raised one exception class per RPC error; grammers returns an [`InvocationError`] whose `Rpc` variant
//! carries the error name with the numeric part split off (`FLOOD_WAIT_31` → name `FLOOD_WAIT`, value `31`). The
//! name is therefore exactly what `rpc_error_name` produced from a Telethon class name.

use std::fmt;
use std::io;

use grammers_mtsender::{InvocationError, RpcError};

use bento_domain::errors::{DomainError, TELEGRAM_FLOOD_WAIT, TELEGRAM_NETWORK, TELEGRAM_NOT_AUTHORIZED};

/// Storage backend name reported by `StorageUnavailableError` (`StorageBackend.TELEGRAM.value`).
pub const TELEGRAM_BACKEND: &str = "telegram";

/// RPC error names Telethon raised as `FloodWaitError`, `FloodPremiumWaitError`, `SlowModeWaitError`.
pub const FLOOD_ERRORS: &[&str] = &["FLOOD_WAIT", "FLOOD_PREMIUM_WAIT", "SLOWMODE_WAIT"];

/// Any failure of one MTProto operation before it is translated into a [`DomainError`].
#[derive(Debug)]
pub enum MtprotoError {
    /// grammers request failure (RPC error, I/O, transport, dropped request, ...).
    Invocation(InvocationError),
    /// Already a domain error (raised by Bento code inside an operation).
    Domain(DomainError),
    /// Local I/O (files being uploaded or downloaded).
    Io(io::Error),
    /// A bounded request did not answer in time (`asyncio.TimeoutError`).
    Timeout,
}

impl fmt::Display for MtprotoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invocation(error) => write!(f, "{error}"),
            Self::Domain(error) => write!(f, "{}", error.code),
            Self::Io(error) => write!(f, "io error: {}", error.kind()),
            Self::Timeout => write!(f, "timed out"),
        }
    }
}

impl std::error::Error for MtprotoError {}

impl From<InvocationError> for MtprotoError {
    fn from(error: InvocationError) -> Self {
        Self::Invocation(error)
    }
}

impl From<DomainError> for MtprotoError {
    fn from(error: DomainError) -> Self {
        Self::Domain(error)
    }
}

impl From<io::Error> for MtprotoError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<tokio::time::error::Elapsed> for MtprotoError {
    fn from(_: tokio::time::error::Elapsed) -> Self {
        Self::Timeout
    }
}

impl MtprotoError {
    /// The RPC error, when Telegram answered with one.
    pub fn rpc(&self) -> Option<&RpcError> {
        match self {
            Self::Invocation(InvocationError::Rpc(error)) => Some(error),
            _ => None,
        }
    }

    /// Whether this is the RPC error `name` (grammers `RpcError::is` rules: one leading/trailing `*` allowed).
    pub fn is(&self, name: &str) -> bool {
        self.rpc().is_some_and(|error| error.is(name))
    }

    /// Telethon's `FloodError` (any 420).
    pub fn is_flood(&self) -> bool {
        self.rpc().is_some_and(|error| error.code == 420)
    }

    /// Telethon's `RPCError` (Telegram answered with an error).
    pub fn is_rpc(&self) -> bool {
        self.rpc().is_some()
    }

    /// Connection-level failures Telethon surfaced as `ConnectionError`/`OSError`/`TimeoutError`.
    pub fn is_connection(&self) -> bool {
        matches!(
            self,
            Self::Timeout
                | Self::Invocation(
                    InvocationError::Io(_) | InvocationError::Transport(_) | InvocationError::Dropped(_)
                )
        )
    }

    /// `FILE_REFERENCE_EXPIRED` / `FILE_REFERENCE_INVALID` (and the `_X` variants of the same family).
    pub fn is_file_reference(&self) -> bool {
        self.is("FILE_REFERENCE_EXPIRED") || self.is("FILE_REFERENCE_INVALID") || self.is("FILE_REFERENCE_*")
    }
}

/// The RPC error Telegram would answer with `error_code` and `error_message` (e.g. `420`, `FLOOD_WAIT_7`), for
/// fakes and tests in crates that do not depend on grammers. `caused_by` names the TL function, when given.
pub fn rpc_error(error_code: i32, error_message: &str, caused_by: Option<u32>) -> MtprotoError {
    let mut error = RpcError::from(grammers_tl_types::types::RpcError {
        error_code,
        error_message: error_message.to_string(),
    });
    error.caused_by = caused_by;
    MtprotoError::Invocation(InvocationError::Rpc(error))
}

/// Seconds Telegram asked to wait, for the flood family only.
pub fn flood_wait_seconds(error: &MtprotoError) -> Option<i64> {
    let rpc = error.rpc()?;
    if rpc.code == 420 && FLOOD_ERRORS.contains(&rpc.name.as_str()) {
        return Some(i64::from(rpc.value.unwrap_or(0)).max(0));
    }
    None
}

pub fn not_authorized() -> DomainError {
    DomainError::telegram_account(
        TELEGRAM_NOT_AUTHORIZED,
        "This device is not signed in to Telegram",
        None,
    )
}

pub fn network_error() -> DomainError {
    DomainError::telegram_account(TELEGRAM_NETWORK, "Telegram could not be reached", None)
}

/// `StorageUnavailableError("telegram")`.
pub fn storage_unavailable() -> DomainError {
    DomainError::storage_unavailable(TELEGRAM_BACKEND)
}

/// A domain error for an MTProto failure, or `None` when callers must handle it themselves.
pub fn map_telethon_error(error: &MtprotoError) -> Option<DomainError> {
    if let MtprotoError::Domain(domain) = error {
        return Some(domain.clone());
    }
    if let Some(seconds) = flood_wait_seconds(error) {
        return Some(DomainError::telegram_flood_wait(seconds));
    }
    if error.is("SESSION_PASSWORD_NEEDED") {
        return None;
    }
    match error {
        MtprotoError::Invocation(InvocationError::Rpc(rpc)) => {
            // 401 = Telethon `UnauthorizedError`, 406 = `AuthKeyError`. Telegram also answers 406 `CHANNEL_PRIVATE` to
            // someone removed from a channel, which says nothing about the session.
            if rpc.code == 401 || (rpc.code == 406 && rpc.name != "CHANNEL_PRIVATE") {
                return Some(not_authorized());
            }
            // 500 = `ServerError`, 503 = `TimedOutError`; -503 is the "Timeout" Telegram sends sometimes.
            if rpc.code >= 500 || rpc.code == -503 {
                return Some(network_error());
            }
            let mut unavailable = storage_unavailable();
            // RPC error names (e.g. CHANNEL_INVALID) are safe to expose; their request payloads are not.
            unavailable
                .details
                .insert("reason".to_string(), serde_json::Value::String(rpc_error_name(rpc)));
            Some(unavailable)
        }
        // A 404 from the transport means the server does not know this auth key (Telethon `AuthKeyNotFound`).
        // `grammers_mtproto` is not a direct dependency, so the status is read from its `Display`.
        MtprotoError::Invocation(InvocationError::Transport(transport))
            if transport.to_string().contains("negative length -404") =>
        {
            Some(not_authorized())
        }
        MtprotoError::Invocation(
            InvocationError::Io(_)
            | InvocationError::Transport(_)
            | InvocationError::Dropped(_)
            | InvocationError::Authentication(_)
            | InvocationError::InvalidDc,
        )
        | MtprotoError::Io(_)
        | MtprotoError::Timeout => Some(network_error()),
        _ => None,
    }
}

/// Translate for callers that need a [`DomainError`] no matter what. Errors `map_telethon_error` leaves to the
/// caller (Telethon re-raised them as unexpected exceptions) become `storage_unavailable` with a safe reason.
pub fn to_domain_error(error: &MtprotoError) -> DomainError {
    if let Some(mapped) = map_telethon_error(error) {
        return mapped;
    }
    let mut unavailable = storage_unavailable();
    let reason = match error {
        MtprotoError::Invocation(InvocationError::Rpc(rpc)) => rpc_error_name(rpc),
        MtprotoError::Invocation(InvocationError::Deserialize(_)) => "unexpected_response".to_string(),
        MtprotoError::Invocation(InvocationError::Session(_)) => "session_error".to_string(),
        _ => "unexpected".to_string(),
    };
    unavailable
        .details
        .insert("reason".to_string(), serde_json::Value::String(reason));
    unavailable
}

/// `CHANNEL_PRIVATE` for Telethon's `ChannelPrivateError`. grammers already keeps the upper-case RPC name (with
/// any number split off into `value`), which is the same string.
pub fn rpc_error_name(error: &RpcError) -> String {
    if error.name.is_empty() {
        return format!("RPC_ERROR_{}", error.code);
    }
    error.name.clone()
}

/// `SearchRequest` for the TL function `messages.search` (Telethon request class names, for diagnostics only).
pub fn request_name(error: &MtprotoError) -> Option<String> {
    let constructor = error.rpc()?.caused_by?;
    Some(telethon_request_name(grammers_tl_types::name_for_id(constructor)))
}

pub fn telethon_request_name(tl_name: &str) -> String {
    let method = tl_name.rsplit('.').next().unwrap_or(tl_name);
    let mut chars = method.chars();
    match chars.next() {
        Some(first) => format!("{}{}Request", first.to_uppercase(), chars.as_str()),
        None => "Request".to_string(),
    }
}

/// Whether a domain error is the flood-wait error.
pub fn is_flood_domain_error(error: &DomainError) -> bool {
    error.code == TELEGRAM_FLOOD_WAIT
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rpc(code: i32, message: &str) -> MtprotoError {
        MtprotoError::Invocation(InvocationError::Rpc(RpcError::from(
            grammers_tl_types::types::RpcError {
                error_code: code,
                error_message: message.to_string(),
            },
        )))
    }

    #[test]
    fn flood_family_reports_seconds() {
        assert_eq!(flood_wait_seconds(&rpc(420, "FLOOD_WAIT_7")), Some(7));
        assert_eq!(flood_wait_seconds(&rpc(420, "SLOWMODE_WAIT_1")), Some(1));
        assert_eq!(flood_wait_seconds(&rpc(420, "FLOOD_PREMIUM_WAIT_30")), Some(30));
        assert_eq!(flood_wait_seconds(&rpc(400, "CHANNEL_INVALID")), None);
        assert_eq!(flood_wait_seconds(&MtprotoError::Timeout), None);
    }

    #[test]
    fn rpc_errors_map_like_telethon() {
        let flood = map_telethon_error(&rpc(420, "FLOOD_WAIT_420")).unwrap();
        assert_eq!(flood.code, TELEGRAM_FLOOD_WAIT);
        assert_eq!(flood.retry_after_seconds(), Some(420));

        let unavailable = map_telethon_error(&rpc(400, "CHANNEL_PRIVATE")).unwrap();
        assert_eq!(unavailable.code, "storage_unavailable");
        assert_eq!(
            unavailable.details.get("backend").and_then(|v| v.as_str()),
            Some("telegram")
        );
        assert_eq!(
            unavailable.details.get("reason").and_then(|v| v.as_str()),
            Some("CHANNEL_PRIVATE")
        );

        let removed = map_telethon_error(&rpc(406, "CHANNEL_PRIVATE")).unwrap();
        assert_eq!(removed, unavailable);
        assert_eq!(
            map_telethon_error(&rpc(406, "AUTH_KEY_DUPLICATED")).unwrap().code,
            TELEGRAM_NOT_AUTHORIZED
        );
        assert_eq!(
            map_telethon_error(&rpc(401, "AUTH_KEY_UNREGISTERED")).unwrap().code,
            TELEGRAM_NOT_AUTHORIZED
        );
        assert_eq!(
            map_telethon_error(&rpc(500, "INTERNAL")).unwrap().code,
            TELEGRAM_NETWORK
        );
        assert_eq!(
            map_telethon_error(&MtprotoError::Timeout).unwrap().code,
            TELEGRAM_NETWORK
        );
        assert_eq!(
            map_telethon_error(&MtprotoError::Io(io::Error::other("offline")))
                .unwrap()
                .code,
            TELEGRAM_NETWORK
        );
        assert!(map_telethon_error(&rpc(401, "SESSION_PASSWORD_NEEDED")).is_none());
        let domain = DomainError::vault_locked();
        assert_eq!(map_telethon_error(&MtprotoError::Domain(domain.clone())), Some(domain));
    }

    #[test]
    fn request_names_follow_telethon_classes() {
        assert_eq!(telethon_request_name("messages.search"), "SearchRequest");
        assert_eq!(
            telethon_request_name("upload.saveBigFilePart"),
            "SaveBigFilePartRequest"
        );
        assert_eq!(telethon_request_name("ping"), "PingRequest");
    }

    #[test]
    fn file_reference_errors_are_detected() {
        assert!(rpc(400, "FILE_REFERENCE_EXPIRED").is_file_reference());
        assert!(rpc(400, "FILE_REFERENCE_INVALID").is_file_reference());
        assert!(!rpc(400, "CHANNEL_INVALID").is_file_reference());
    }
}
