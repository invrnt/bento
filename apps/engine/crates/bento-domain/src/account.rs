//! Port of `bento/domain/account.py`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

crate::str_enum! {
    pub enum LoginStep {
        SignedOut = "signed_out",
        QrPending = "qr_pending",
        CodeRequired = "code_required",
        PasswordRequired = "password_required",
        Authorized = "authorized",
        Failed = "failed",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TelegramAccount {
    pub user_id: i64,
    pub display_name: String,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub phone_masked: Option<String>,
    #[serde(default)]
    pub premium: bool,
}

impl TelegramAccount {
    pub fn new(user_id: i64, display_name: impl Into<String>) -> Self {
        Self {
            user_id,
            display_name: display_name.into(),
            username: None,
            phone_masked: None,
            premium: false,
        }
    }
}

/// Login state of this device's Telegram session.
///
/// `qr_token` is the raw login token behind `qr_url`; it is only used by the pairing
/// flow and must never be serialized to HTTP clients (it is skipped by serde).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountStatus {
    pub step: LoginStep,
    #[serde(default)]
    pub account: Option<TelegramAccount>,
    #[serde(default)]
    pub qr_url: Option<String>,
    #[serde(skip)]
    pub qr_token: Option<Vec<u8>>,
    #[serde(default)]
    pub qr_expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub password_hint: Option<String>,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub retry_after_seconds: Option<i64>,
    /// `code_required` only: digits of the code Telegram sent (from the sent-code type), when known.
    #[serde(default)]
    pub code_length: Option<i64>,
    /// `code_required` only: `app` (another Telegram session), `sms`, `call`, `flash_call`, `missed_call`,
    /// `email`, `fragment_sms`, `firebase_sms`, or `None` when unknown.
    #[serde(default)]
    pub code_delivery: Option<String>,
}

impl AccountStatus {
    /// A status with only `step` set (every other field `None`).
    pub fn new(step: LoginStep) -> Self {
        Self {
            step,
            account: None,
            qr_url: None,
            qr_token: None,
            qr_expires_at: None,
            password_hint: None,
            error_code: None,
            retry_after_seconds: None,
            code_length: None,
            code_delivery: None,
        }
    }

    pub fn authorized(&self) -> bool {
        self.step == LoginStep::Authorized && self.account.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramAuthorization {
    pub hash: i64,
    pub device_model: String,
    pub platform: String,
    pub app_name: String,
    pub created_at: Option<DateTime<Utc>>,
    pub last_active_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptedLogin {
    pub authorization_hash: Option<i64>,
    #[serde(default)]
    pub device_model: Option<String>,
}

/// `sync_state` key: ISO time until which Telegram asked this device to wait (written for waits over a minute).
pub const FLOOD_WAIT_UNTIL_KEY: &str = "telegram.flood_wait_until";
/// `sync_state` key: `<TL request type> <seconds>s <when>` of the last long wait (diagnostics).
pub const FLOOD_WAIT_REQUEST_KEY: &str = "telegram.flood_wait_request";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorized_needs_an_account() {
        let mut status = AccountStatus::new(LoginStep::Authorized);
        assert!(!status.authorized());
        status.account = Some(TelegramAccount::new(1, "Ana"));
        assert!(status.authorized());
    }

    #[test]
    fn qr_token_is_never_serialized() {
        let mut status = AccountStatus::new(LoginStep::QrPending);
        status.qr_token = Some(vec![1, 2, 3]);
        let json = serde_json::to_value(&status).unwrap();
        assert!(json.get("qr_token").is_none());
        assert_eq!(json["step"], "qr_pending");
    }
}
