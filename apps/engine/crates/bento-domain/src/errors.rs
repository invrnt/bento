//! Port of `bento/domain/errors.py`.
//!
//! Every Python `FooError(DomainError)` subclass is a constructor `DomainError::foo(...)` plus a `pub const FOO`
//! code; callers match on `err.code`. This module also exports two crate-wide macros:
//!
//! - [`details!`](crate::details): builds a `serde_json::Map` for `DomainError::details`.
//! - [`str_enum!`](crate::str_enum): a Python `StrEnum` (serde renames, `as_str`, `ALL`, `Display`, `FromStr`).

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Builds a `serde_json::Map<String, Value>` from `"key" => value` pairs (values go through `serde_json::json!`).
///
/// `details! {}` is an empty map.
#[macro_export]
macro_rules! details {
    () => { ::serde_json::Map::<::std::string::String, ::serde_json::Value>::new() };
    ($($key:expr => $value:expr),+ $(,)?) => {{
        let mut map = ::serde_json::Map::<::std::string::String, ::serde_json::Value>::new();
        $( map.insert(::std::string::String::from($key), ::serde_json::json!($value)); )+
        map
    }};
}

/// A Python `StrEnum`: a fieldless enum whose variants serialize to exact strings.
///
/// Generates `as_str`, `value` (alias), `ALL` (declaration order, like Python iteration), `Display`, `FromStr`
/// (error [`UnknownEnumValue`]), `AsRef<str>`, and serde (de)serialization to the given strings. `Ord` follows the
/// declaration order.
#[macro_export]
macro_rules! str_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident = $value:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, ::serde::Serialize, ::serde::Deserialize,
        )]
        $vis enum $name {
            $( $(#[$vmeta])* #[serde(rename = $value)] $variant ),+
        }

        impl $name {
            /// Every member in declaration order.
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub const fn as_str(&self) -> &'static str {
                match self {
                    $( $name::$variant => $value ),+
                }
            }

            /// Same as `as_str` (Python `.value`).
            pub const fn value(&self) -> &'static str {
                self.as_str()
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl ::std::convert::AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                self.as_str()
            }
        }

        impl ::std::str::FromStr for $name {
            type Err = $crate::errors::UnknownEnumValue;

            fn from_str(value: &str) -> ::std::result::Result<Self, Self::Err> {
                match value {
                    $( $value => ::std::result::Result::Ok($name::$variant), )+
                    _ => ::std::result::Result::Err($crate::errors::UnknownEnumValue {
                        type_name: stringify!($name),
                        value: value.to_string(),
                    }),
                }
            }
        }

        impl ::std::convert::TryFrom<&str> for $name {
            type Error = $crate::errors::UnknownEnumValue;

            fn try_from(value: &str) -> ::std::result::Result<Self, $crate::errors::UnknownEnumValue> {
                value.parse()
            }
        }
    };
}

/// A string that is not a member of a `str_enum!` (Python `ValueError` from `MyEnum(value)`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{value:?} is not a valid {type_name}")]
pub struct UnknownEnumValue {
    pub type_name: &'static str,
    pub value: String,
}

impl From<UnknownEnumValue> for DomainError {
    fn from(error: UnknownEnumValue) -> Self {
        DomainError::validation_failed(
            format!("Invalid {}", error.type_name),
            crate::details! {"value" => error.value},
        )
    }
}

/// Details of a domain error (`docs/api/error-model.md`).
pub type ErrorDetails = Map<String, Value>;

/// The base error of the domain: a stable `code`, a human message and structured `details`.
///
/// `Display` is the message (Python `__str__`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DomainError {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub details: ErrorDetails,
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DomainError {}

pub type DomainResult<T> = Result<T, DomainError>;

// Codes ------------------------------------------------------------------------------------------------------------

pub const ASSET_NOT_FOUND: &str = "asset_not_found";
pub const FOLDER_NOT_FOUND: &str = "folder_not_found";
pub const ALBUM_NOT_FOUND: &str = "album_not_found";
pub const JOB_NOT_FOUND: &str = "job_not_found";
pub const DUPLICATE_ASSET: &str = "duplicate_asset";
pub const INVALID_FOLDER_MOVE: &str = "invalid_folder_move";
pub const UNSUPPORTED_MEDIA_TYPE: &str = "unsupported_media_type";
pub const UPLOAD_TOO_LARGE: &str = "upload_too_large";
pub const STORAGE_UNAVAILABLE: &str = "storage_unavailable";
pub const TELEGRAM_NOT_CONFIGURED: &str = "telegram_not_configured";
pub const OCR_DISABLED: &str = "ocr_disabled";
pub const EMBEDDINGS_DISABLED: &str = "embeddings_disabled";
pub const JOB_NOT_RETRYABLE: &str = "job_not_retryable";
pub const VALIDATION_FAILED: &str = "validation_failed";
pub const SETTINGS_REVISION_CONFLICT: &str = "settings_revision_conflict";
pub const SETTINGS_SOURCE_LOCKED: &str = "settings_source_locked";
pub const TELEGRAM_NOT_AVAILABLE: &str = "telegram_not_available";
pub const TELEGRAM_FLOOD_WAIT: &str = "telegram_flood_wait";
pub const VAULT_NOT_FOUND: &str = "vault_not_found";
pub const VAULT_LOCKED: &str = "vault_locked";
pub const VAULT_CREATION_IN_PROGRESS: &str = "vault_creation_in_progress";
pub const VAULT_ALREADY_EXISTS: &str = "vault_already_exists";
pub const RECOVERY_CODE_INVALID: &str = "recovery_code_invalid";
/// Code of Python `IntegrityError` (`DomainError::integrity`).
pub const INTEGRITY_FAILED: &str = "integrity_failed";
pub const DEVICE_NOT_FOUND: &str = "device_not_found";
pub const BACKUP_SOURCE_INVALID: &str = "backup_source_invalid";

/// Codes carried by `TelegramAccountError` (`DomainError::telegram_account`).
pub const TELEGRAM_LOGIN_EXPIRED: &str = "telegram_login_expired";
pub const TELEGRAM_CODE_INVALID: &str = "telegram_code_invalid";
pub const TELEGRAM_PASSWORD_INVALID: &str = "telegram_password_invalid";
pub const TELEGRAM_NOT_AUTHORIZED: &str = "telegram_not_authorized";
pub const TELEGRAM_NETWORK: &str = "telegram_network";
pub const TELEGRAM_SESSION_TOO_NEW: &str = "telegram_session_too_new";

/// Every code of a `TelegramAccountError`.
pub const TELEGRAM_ACCOUNT_CODES: &[&str] = &[
    TELEGRAM_LOGIN_EXPIRED,
    TELEGRAM_CODE_INVALID,
    TELEGRAM_PASSWORD_INVALID,
    TELEGRAM_NOT_AUTHORIZED,
    TELEGRAM_NETWORK,
    TELEGRAM_SESSION_TOO_NEW,
];

// Constructors -----------------------------------------------------------------------------------------------------

impl DomainError {
    /// `DomainError(code, message, details)`.
    pub fn new(code: impl Into<String>, message: impl Into<String>, details: ErrorDetails) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details,
        }
    }

    /// `DomainError(code, message)` with empty details.
    pub fn simple(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(code, message, ErrorDetails::new())
    }

    /// Whether this error carries `code` (Python `isinstance` against a subclass).
    pub fn is(&self, code: &str) -> bool {
        self.code == code
    }

    pub fn asset_not_found(asset_id: impl Into<String>) -> Self {
        Self::new(
            ASSET_NOT_FOUND,
            "Asset not found",
            crate::details! {"asset_id" => asset_id.into()},
        )
    }

    pub fn folder_not_found(folder_id: impl Into<String>) -> Self {
        Self::new(
            FOLDER_NOT_FOUND,
            "Folder not found",
            crate::details! {"folder_id" => folder_id.into()},
        )
    }

    pub fn album_not_found(album_id: impl Into<String>) -> Self {
        Self::new(
            ALBUM_NOT_FOUND,
            "Album not found",
            crate::details! {"album_id" => album_id.into()},
        )
    }

    pub fn job_not_found(job_id: impl Into<String>) -> Self {
        Self::new(
            JOB_NOT_FOUND,
            "Job not found",
            crate::details! {"job_id" => job_id.into()},
        )
    }

    pub fn duplicate_asset(sha256: impl Into<String>) -> Self {
        Self::new(
            DUPLICATE_ASSET,
            "Duplicate asset",
            crate::details! {"sha256" => sha256.into()},
        )
    }

    pub fn invalid_folder_move(folder_id: impl Into<String>, parent_id: Option<&str>) -> Self {
        Self::new(
            INVALID_FOLDER_MOVE,
            "Folder cannot be moved into itself or its descendants",
            crate::details! {"folder_id" => folder_id.into(), "parent_id" => parent_id},
        )
    }

    pub fn unsupported_media_type(mime_type: impl Into<String>) -> Self {
        Self::new(
            UNSUPPORTED_MEDIA_TYPE,
            "Unsupported media type",
            crate::details! {"mime_type" => mime_type.into()},
        )
    }

    pub fn upload_too_large(size_bytes: i64, max_bytes: i64) -> Self {
        Self::new(
            UPLOAD_TOO_LARGE,
            "Upload is too large",
            crate::details! {"size_bytes" => size_bytes, "max_bytes" => max_bytes},
        )
    }

    pub fn storage_unavailable(backend: impl Into<String>) -> Self {
        Self::new(
            STORAGE_UNAVAILABLE,
            "Storage backend is unavailable",
            crate::details! {"backend" => backend.into()},
        )
    }

    pub fn telegram_not_configured() -> Self {
        Self::simple(TELEGRAM_NOT_CONFIGURED, "Telegram storage is not configured")
    }

    /// Python `OCRDisabledError`.
    pub fn ocr_disabled() -> Self {
        Self::simple(OCR_DISABLED, "OCR is disabled")
    }

    pub fn embeddings_disabled() -> Self {
        Self::simple(EMBEDDINGS_DISABLED, "Embeddings are disabled")
    }

    pub fn job_not_retryable(job_id: impl Into<String>, status: impl Into<String>) -> Self {
        Self::new(
            JOB_NOT_RETRYABLE,
            "Job is not retryable",
            crate::details! {"job_id" => job_id.into(), "status" => status.into()},
        )
    }

    /// `ValidationFailedError(message, details=None)`: pass `None` or a details map.
    pub fn validation_failed(message: impl Into<String>, details: impl Into<Option<ErrorDetails>>) -> Self {
        Self::new(VALIDATION_FAILED, message, details.into().unwrap_or_default())
    }

    /// `ValidationFailedError(message)` without details.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::validation_failed(message, None)
    }

    pub fn settings_revision_conflict(expected_revision: i64, current_revision: i64) -> Self {
        Self::new(
            SETTINGS_REVISION_CONFLICT,
            "Settings were changed by another client",
            crate::details! {"expected_revision" => expected_revision, "current_revision" => current_revision},
        )
    }

    /// `details.keys` is sorted, like Python.
    pub fn settings_source_locked<I, S>(keys: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut keys: Vec<String> = keys.into_iter().map(Into::into).collect();
        keys.sort();
        Self::new(
            SETTINGS_SOURCE_LOCKED,
            "One or more settings are controlled by the environment or policy",
            crate::details! {"keys" => keys},
        )
    }

    pub fn telegram_not_available() -> Self {
        Self::simple(
            TELEGRAM_NOT_AVAILABLE,
            "This build has no Telegram application credentials",
        )
    }

    /// Login/session failures. Codes: `telegram_login_expired`, `telegram_code_invalid`,
    /// `telegram_password_invalid`, `telegram_not_authorized`, `telegram_network`, `telegram_session_too_new`.
    pub fn telegram_account(
        code: impl Into<String>,
        message: impl Into<String>,
        details: impl Into<Option<ErrorDetails>>,
    ) -> Self {
        Self::new(code, message, details.into().unwrap_or_default())
    }

    /// Whether this is a `TelegramAccountError` (one of [`TELEGRAM_ACCOUNT_CODES`]).
    pub fn is_telegram_account(&self) -> bool {
        TELEGRAM_ACCOUNT_CODES.contains(&self.code.as_str())
    }

    pub fn telegram_flood_wait(retry_after_seconds: i64) -> Self {
        Self::new(
            TELEGRAM_FLOOD_WAIT,
            "Telegram asked to wait before retrying",
            crate::details! {"retry_after_seconds" => retry_after_seconds},
        )
    }

    /// `TelegramFloodWaitError.retry_after_seconds`; `None` for other errors.
    pub fn retry_after_seconds(&self) -> Option<i64> {
        if self.code != TELEGRAM_FLOOD_WAIT {
            return None;
        }
        self.details.get("retry_after_seconds").and_then(Value::as_i64)
    }

    pub fn vault_not_found() -> Self {
        Self::simple(VAULT_NOT_FOUND, "No Bento vault exists in this Telegram account")
    }

    pub fn vault_locked() -> Self {
        Self::simple(VAULT_LOCKED, "This device has not been granted access to the vault")
    }

    pub fn vault_creation_in_progress() -> Self {
        Self::simple(VAULT_CREATION_IN_PROGRESS, "The vault is already being created")
    }

    pub fn vault_already_exists(vault_id: impl Into<String>) -> Self {
        Self::new(
            VAULT_ALREADY_EXISTS,
            "A Bento vault already exists in this account",
            crate::details! {"vault_id" => vault_id.into()},
        )
    }

    pub fn recovery_code_invalid() -> Self {
        Self::simple(
            RECOVERY_CODE_INVALID,
            "Recovery code is invalid or does not match this vault",
        )
    }

    /// Python `IntegrityError` (code `integrity_failed`).
    pub fn integrity(what: impl Into<String>) -> Self {
        Self::new(
            INTEGRITY_FAILED,
            "Encrypted data failed authentication",
            crate::details! {"what" => what.into()},
        )
    }

    /// Alias of [`DomainError::integrity`] named after the code.
    pub fn integrity_failed(what: impl Into<String>) -> Self {
        Self::integrity(what)
    }

    pub fn device_not_found(device_id: impl Into<String>) -> Self {
        Self::new(
            DEVICE_NOT_FOUND,
            "Device not found",
            crate::details! {"device_id" => device_id.into()},
        )
    }

    pub fn backup_source_invalid(reason: impl Into<String>) -> Self {
        Self::new(
            BACKUP_SOURCE_INVALID,
            "Folder cannot be backed up",
            crate::details! {"reason" => reason.into()},
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    crate::str_enum! {
        /// Test enum.
        enum Color {
            /// Red.
            Red = "red",
            DarkBlue = "dark_blue",
        }
    }

    #[test]
    fn display_is_the_message() {
        let error = DomainError::asset_not_found("a1");
        assert_eq!(error.to_string(), "Asset not found");
        assert_eq!(error.code, ASSET_NOT_FOUND);
        assert_eq!(error.details.get("asset_id"), Some(&json!("a1")));
    }

    #[test]
    fn invalid_folder_move_keeps_null_parent() {
        let error = DomainError::invalid_folder_move("f1", None);
        assert_eq!(error.details.get("parent_id"), Some(&Value::Null));
    }

    #[test]
    fn validation_failed_accepts_optional_details() {
        assert!(DomainError::validation_failed("x", None).details.is_empty());
        let error = DomainError::validation_failed("x", details! {"a" => 1});
        assert_eq!(error.details.get("a"), Some(&json!(1)));
        assert_eq!(DomainError::invalid("y").code, VALIDATION_FAILED);
    }

    #[test]
    fn settings_source_locked_sorts_keys() {
        let error = DomainError::settings_source_locked(["b", "a"]);
        assert_eq!(error.details.get("keys"), Some(&json!(["a", "b"])));
    }

    #[test]
    fn flood_wait_exposes_retry_after() {
        assert_eq!(DomainError::telegram_flood_wait(42).retry_after_seconds(), Some(42));
        assert_eq!(DomainError::vault_locked().retry_after_seconds(), None);
    }

    #[test]
    fn telegram_account_errors_keep_their_code() {
        let error = DomainError::telegram_account(TELEGRAM_CODE_INVALID, "bad", None);
        assert!(error.is_telegram_account());
        assert_eq!(error.code, "telegram_code_invalid");
    }

    #[test]
    fn str_enum_round_trips() {
        assert_eq!(Color::DarkBlue.as_str(), "dark_blue");
        assert_eq!("red".parse::<Color>(), Ok(Color::Red));
        assert!("nope".parse::<Color>().is_err());
        assert_eq!(serde_json::to_string(&Color::DarkBlue).unwrap(), "\"dark_blue\"");
        assert_eq!(serde_json::from_str::<Color>("\"red\"").unwrap(), Color::Red);
        assert_eq!(Color::ALL, &[Color::Red, Color::DarkBlue]);
        let error: DomainError = "x".parse::<Color>().unwrap_err().into();
        assert_eq!(error.code, VALIDATION_FAILED);
    }
}
