//! Port of `bento/infrastructure/mtproto/config.py`.
//!
//! Bento's own Telegram application and how this device presents itself to Telegram.

use std::fmt;

use bento_domain::errors::DomainError;

use crate::settings::Settings;

/// Build configuration (`BENTO_TELEGRAM_API_ID`, `BENTO_TELEGRAM_API_HASH`); never shown to people.
#[derive(Clone, PartialEq, Eq)]
pub struct TelegramAppCredentials {
    pub api_id: i32,
    pub api_hash: String,
}

impl fmt::Debug for TelegramAppCredentials {
    /// `api_hash` is `field(repr=False)` in Python.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelegramAppCredentials")
            .field("api_id", &self.api_id)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientIdentity {
    pub device_model: String,
    pub system_version: String,
    pub app_version: String,
}

/// `telegram_not_available` when the build has no (valid) credentials.
pub fn load_credentials(settings: &Settings) -> Result<TelegramAppCredentials, DomainError> {
    let api_id = settings.telegram_api_id.as_deref().unwrap_or("").trim();
    let api_hash = settings.telegram_api_hash.as_deref().unwrap_or("").trim();
    if api_id.is_empty() || !api_id.chars().all(|value| value.is_ascii_digit()) || api_hash.is_empty() {
        return Err(DomainError::telegram_not_available());
    }
    let api_id: i32 = api_id.parse().map_err(|_| DomainError::telegram_not_available())?;
    Ok(TelegramAppCredentials {
        api_id,
        api_hash: api_hash.to_string(),
    })
}

/// The operating system as Telegram lists it under the session (e.g. `Linux 6.8`).
pub fn system_version() -> String {
    let (name, release) = match std::env::consts::OS {
        "macos" => ("macOS", sysinfo::System::os_version().unwrap_or_default()),
        "windows" => (
            "Windows",
            sysinfo::System::os_version()
                .unwrap_or_default()
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_string(),
        ),
        // Python's `platform.system()` is `Linux` on Android too (Chaquopy, Python 3.12).
        "linux" | "android" => ("Linux", sysinfo::System::kernel_version().unwrap_or_default()),
        "" => ("Unknown", String::new()),
        other => (other, sysinfo::System::kernel_version().unwrap_or_default()),
    };
    format!("{name} {release}").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_are_build_configuration() {
        let missing = Settings::default();
        assert_eq!(load_credentials(&missing).unwrap_err().code, "telegram_not_available");
        let invalid = Settings {
            telegram_api_id: Some("abc".to_string()),
            telegram_api_hash: Some("hash".to_string()),
            ..Settings::default()
        };
        assert_eq!(load_credentials(&invalid).unwrap_err().code, "telegram_not_available");
        let valid = Settings {
            telegram_api_id: Some(" 12345 ".to_string()),
            telegram_api_hash: Some("0123abcd".to_string()),
            ..Settings::default()
        };
        let credentials = load_credentials(&valid).unwrap();
        assert_eq!(
            credentials,
            TelegramAppCredentials {
                api_id: 12345,
                api_hash: "0123abcd".to_string()
            }
        );
        assert!(!format!("{credentials:?}").contains("0123abcd"));
        assert!(!system_version().is_empty());
    }
}
