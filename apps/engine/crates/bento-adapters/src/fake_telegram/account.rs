//! Port of `bento/adapters/fake_telegram/account.py`.
//!
//! `TelegramAccountPort` over the fake cloud.
//!
//! Recoverable input mistakes (wrong code/password, malformed phone) come back as an `AccountStatus` on the same
//! step with `error_code`; calls made in the wrong state or without a session fail with a Telegram account error.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use serde_json::Map;

use bento_domain::account::{AcceptedLogin, AccountStatus, LoginStep, TelegramAuthorization};
use bento_domain::errors::DomainError;
use bento_ports::telegram::TelegramAccountPort;

use super::cloud::seconds;
use super::model::{FakeLoginToken, account_error};
use super::options::{FAKE_LOGIN_CODE, FAKE_PASSWORD, FAKE_PASSWORD_HINT};
use super::people::phone_authorization_id;
use super::session::FakeTelegramSession;

const FRESH_SESSION_HOURS: i64 = 24;

#[derive(Debug, Clone, PartialEq)]
struct PendingLogin {
    step: LoginStep,
    token: Option<FakeLoginToken>,
    authorization_id: Option<String>,
    user_id: Option<i64>,
}

impl PendingLogin {
    fn new(step: LoginStep) -> Self {
        Self {
            step,
            token: None,
            authorization_id: None,
            user_id: None,
        }
    }
}

/// Signs in to the account `options.account` names (QR, approved by that account's phone), or by phone
/// number to the account with that number (unknown numbers: `options.account`).
pub struct FakeTelegramAccount {
    session: Arc<FakeTelegramSession>,
    pending: Mutex<Option<PendingLogin>>,
}

impl FakeTelegramAccount {
    pub fn new(session: Arc<FakeTelegramSession>) -> Self {
        Self {
            session,
            pending: Mutex::new(None),
        }
    }

    fn pending(&self) -> Option<PendingLogin> {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn set_pending(&self, pending: Option<PendingLogin>) {
        *self.pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = pending;
    }

    pub async fn status(&self) -> Result<AccountStatus, DomainError> {
        self.advance(false).await
    }

    pub async fn start_qr_login(&self) -> Result<AccountStatus, DomainError> {
        if self.session.authorization_id().await?.is_some() {
            return self.advance(false).await;
        }
        let pending = self.pending();
        let reusable = pending
            .as_ref()
            .is_some_and(|pending| pending.step == LoginStep::QrPending && !self.expired(pending.token.as_ref()));
        if !reusable {
            self.issue_qr().await?;
        }
        self.advance(true).await
    }

    pub async fn poll_login(&self) -> Result<AccountStatus, DomainError> {
        self.advance(true).await
    }

    pub async fn start_phone_login(&self, phone: &str) -> Result<AccountStatus, DomainError> {
        if self.session.authorization_id().await?.is_some() {
            return self.advance(false).await;
        }
        self.discard_qr().await?;
        if phone.chars().filter(char::is_ascii_digit).count() < 5 {
            self.set_pending(None);
            let mut status = AccountStatus::new(LoginStep::SignedOut);
            status.error_code = Some("telegram_phone_invalid".to_owned());
            return Ok(status);
        }
        let number = phone.to_owned();
        let user_id = match self.session.run(move |cloud| cloud.account_for_phone(&number)).await? {
            Some(user_id) => user_id,
            None => self.requested_account().await?,
        };
        let pending = PendingLogin {
            user_id: Some(user_id),
            ..PendingLogin::new(LoginStep::CodeRequired)
        };
        self.set_pending(Some(pending.clone()));
        Ok(pending_status(&pending))
    }

    pub async fn submit_code(&self, code: &str) -> Result<AccountStatus, DomainError> {
        let pending = match self.pending() {
            Some(pending) if pending.step == LoginStep::CodeRequired => pending,
            _ => {
                return Err(account_error(
                    "telegram_login_expired",
                    "No phone login is in progress",
                    Map::new(),
                ));
            }
        };
        let entered: String = code.chars().filter(|item| !item.is_whitespace()).collect();
        if entered != FAKE_LOGIN_CODE {
            let mut status = pending_status(&pending);
            status.error_code = Some("telegram_code_invalid".to_owned());
            return Ok(status);
        }
        let options = self.session.announced_options().await;
        let user_id = pending.user_id;
        let authorization = self
            .session
            .run(move |cloud| cloud.create_authorization(&options, user_id))
            .await?;
        self.finish(&authorization.id).await
    }

    pub async fn submit_password(&self, password: &str) -> Result<AccountStatus, DomainError> {
        let (pending, authorization_id) = match self.pending() {
            Some(pending) if pending.step == LoginStep::PasswordRequired && pending.authorization_id.is_some() => {
                let id = pending.authorization_id.clone().unwrap_or_default();
                (pending, id)
            }
            _ => {
                return Err(account_error(
                    "telegram_login_expired",
                    "No password is being requested",
                    Map::new(),
                ));
            }
        };
        if password != FAKE_PASSWORD {
            let mut status = pending_status(&pending);
            status.error_code = Some("telegram_password_invalid".to_owned());
            return Ok(status);
        }
        self.session.store(&authorization_id).await?;
        self.set_pending(None);
        self.advance(false).await
    }

    pub async fn accept_login_token(&self, token: &[u8]) -> Result<AcceptedLogin, DomainError> {
        let authorization_id = self.session.require().await?;
        let token = token.to_vec();
        let accepted = self
            .session
            .run(move |cloud| cloud.approve_login_token(&token, &authorization_id))
            .await?;
        Ok(AcceptedLogin {
            authorization_hash: Some(accepted.hash),
            device_model: Some(accepted.device_model),
        })
    }

    /// Like Telegram, the current session is reported with hash 0.
    pub async fn list_authorizations(&self) -> Result<Vec<TelegramAuthorization>, DomainError> {
        let current_id = self.session.require().await?;
        let actor = self.session.actor().await?;
        let records = self.session.run(move |cloud| cloud.authorizations(Some(actor))).await?;
        let mut items: Vec<TelegramAuthorization> = records
            .into_iter()
            .map(|record| {
                let current = record.id == current_id;
                TelegramAuthorization {
                    hash: if current { 0 } else { record.hash },
                    device_model: record.device_model,
                    platform: record.platform,
                    app_name: record.app_name,
                    created_at: Some(record.created_at),
                    last_active_at: Some(record.last_active_at),
                    current,
                }
            })
            .collect();
        items.sort_by(|left, right| {
            (!left.current, std::cmp::Reverse(timestamp(left.created_at)))
                .partial_cmp(&(!right.current, std::cmp::Reverse(timestamp(right.created_at))))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        Ok(items)
    }

    pub async fn terminate_authorization(&self, authorization_hash: i64) -> Result<(), DomainError> {
        let current_id = self.session.require().await?;
        let lookup = current_id.clone();
        let current = self.session.run(move |cloud| cloud.authorization(&lookup)).await?;
        if self.session.options.session_too_new
            && current.is_some_and(|current| {
                self.session.cloud.now() - current.created_at < Duration::hours(FRESH_SESSION_HOURS)
            })
        {
            return Err(account_error(
                "telegram_session_too_new",
                "This session is too new to sign out other devices",
                Map::new(),
            ));
        }
        let mut removed = None;
        if authorization_hash != 0 {
            let actor = self.session.actor().await?;
            removed = self
                .session
                .run(move |cloud| cloud.remove_authorization(None, Some(authorization_hash), Some(actor)))
                .await?;
        }
        if removed.is_none() {
            return Err(account_error(
                "telegram_authorization_not_found",
                "Telegram session not found",
                Map::new(),
            ));
        }
        Ok(())
    }

    pub async fn log_out(&self) -> Result<(), DomainError> {
        if let Some(authorization_id) = self.session.authorization_id().await? {
            self.session
                .run(move |cloud| cloud.remove_authorization(Some(&authorization_id), None, None))
                .await?;
        }
        self.discard_qr().await?;
        self.set_pending(None);
        self.session.clear().await
    }

    pub async fn avatar_jpeg(&self) -> Result<Option<Vec<u8>>, DomainError> {
        let Some(user_id) = self.session.signed_in_user().await? else {
            return Ok(None);
        };
        self.session.run(move |cloud| cloud.profile_photo(Some(user_id))).await
    }

    /// Fake only: approve this instance's QR as if the phone scanned it.
    pub async fn approve_pending_login(&self) -> Result<AccountStatus, DomainError> {
        if let Some(PendingLogin {
            step: LoginStep::QrPending,
            token: Some(token),
            ..
        }) = self.pending()
        {
            let phone = self.phone().await?;
            self.session
                .run(move |cloud| cloud.approve_login_token(&token.token, &phone))
                .await?;
        }
        self.advance(false).await
    }

    async fn advance(&self, refresh: bool) -> Result<AccountStatus, DomainError> {
        if self.session.authorization_id().await?.is_some() {
            self.set_pending(None);
            return self.authorized().await;
        }
        let Some(pending) = self.pending() else {
            return Ok(AccountStatus::new(LoginStep::SignedOut));
        };
        let token = match (&pending.step, &pending.token) {
            (LoginStep::QrPending, Some(token)) => token.clone(),
            _ => return Ok(pending_status(&pending)),
        };
        let raw = token.token.clone();
        let record = self.session.run(move |cloud| cloud.login_token(&raw)).await?;
        let options = &self.session.options;
        if let Some(record) = &record
            && record.approved_authorization_id.is_none()
            && !options.manual_login
            && !self.expired(Some(record))
            && self.session.cloud.now() - record.created_at >= seconds(options.auto_approve_seconds)
        {
            let phone = self.phone().await?;
            let raw = token.token.clone();
            self.session
                .run(move |cloud| cloud.approve_login_token(&raw, &phone))
                .await?;
        }
        let raw = token.token.clone();
        if let Some(approved_id) = self.session.run(move |cloud| cloud.claim_login_token(&raw)).await? {
            return self.finish(&approved_id).await;
        }
        if refresh && (record.is_none() || self.expired(Some(&token))) {
            self.issue_qr().await?;
        }
        Ok(pending_status(&self.pending().unwrap_or(pending)))
    }

    async fn finish(&self, authorization_id: &str) -> Result<AccountStatus, DomainError> {
        if self.session.options.two_factor {
            let pending = PendingLogin {
                authorization_id: Some(authorization_id.to_owned()),
                ..PendingLogin::new(LoginStep::PasswordRequired)
            };
            self.set_pending(Some(pending.clone()));
            return Ok(pending_status(&pending));
        }
        self.session.store(authorization_id).await?;
        self.set_pending(None);
        self.authorized().await
    }

    async fn authorized(&self) -> Result<AccountStatus, DomainError> {
        let Some(user_id) = self.session.signed_in_user().await? else {
            return Err(account_error(
                "telegram_not_authorized",
                "This device is not signed in to Telegram",
                Map::new(),
            ));
        };
        let account = self.session.run(move |cloud| cloud.account(Some(user_id))).await?;
        let mut status = AccountStatus::new(LoginStep::Authorized);
        status.account = Some(account);
        Ok(status)
    }

    async fn requested_account(&self) -> Result<i64, DomainError> {
        let account = self.session.options.account.clone();
        self.session
            .run(move |cloud| cloud.resolve_account(Some(&account)))
            .await
    }

    /// The simulated phone of the requested account, which approves this instance's QR.
    async fn phone(&self) -> Result<String, DomainError> {
        Ok(phone_authorization_id(self.requested_account().await?))
    }

    async fn issue_qr(&self) -> Result<(), DomainError> {
        self.discard_qr().await?;
        let options = self.session.announced_options().await;
        let token = self.session.run(move |cloud| cloud.issue_login_token(&options)).await?;
        self.set_pending(Some(PendingLogin {
            token: Some(token),
            ..PendingLogin::new(LoginStep::QrPending)
        }));
        Ok(())
    }

    async fn discard_qr(&self) -> Result<(), DomainError> {
        if let Some(PendingLogin { token: Some(token), .. }) = self.pending() {
            self.session
                .run(move |cloud| cloud.discard_login_token(&token.token))
                .await?;
        }
        Ok(())
    }

    fn expired(&self, token: Option<&FakeLoginToken>) -> bool {
        token.is_none_or(|token| token.expires_at <= self.session.cloud.now())
    }
}

fn pending_status(pending: &PendingLogin) -> AccountStatus {
    match (&pending.step, &pending.token) {
        (LoginStep::QrPending, Some(token)) => {
            let mut status = AccountStatus::new(LoginStep::QrPending);
            status.qr_url = Some(token.url());
            status.qr_token = Some(token.token.clone());
            status.qr_expires_at = Some(token.expires_at);
            status
        }
        (LoginStep::PasswordRequired, _) => {
            let mut status = AccountStatus::new(LoginStep::PasswordRequired);
            status.password_hint = Some(FAKE_PASSWORD_HINT.to_owned());
            status
        }
        (LoginStep::CodeRequired, _) => {
            let mut status = AccountStatus::new(LoginStep::CodeRequired);
            status.code_length = Some(FAKE_LOGIN_CODE.len() as i64);
            status.code_delivery = Some("app".to_owned());
            status
        }
        (step, _) => AccountStatus::new(*step),
    }
}

fn timestamp(value: Option<DateTime<Utc>>) -> f64 {
    value
        .map(|value| value.timestamp_micros() as f64 / 1_000_000.0)
        .unwrap_or(0.0)
}

#[async_trait]
impl TelegramAccountPort for FakeTelegramAccount {
    async fn status(&self) -> Result<AccountStatus, DomainError> {
        FakeTelegramAccount::status(self).await
    }
    async fn start_qr_login(&self) -> Result<AccountStatus, DomainError> {
        FakeTelegramAccount::start_qr_login(self).await
    }
    async fn poll_login(&self) -> Result<AccountStatus, DomainError> {
        FakeTelegramAccount::poll_login(self).await
    }
    async fn start_phone_login(&self, phone: &str) -> Result<AccountStatus, DomainError> {
        FakeTelegramAccount::start_phone_login(self, phone).await
    }
    async fn submit_code(&self, code: &str) -> Result<AccountStatus, DomainError> {
        FakeTelegramAccount::submit_code(self, code).await
    }
    async fn submit_password(&self, password: &str) -> Result<AccountStatus, DomainError> {
        FakeTelegramAccount::submit_password(self, password).await
    }
    async fn accept_login_token(&self, token: &[u8]) -> Result<AcceptedLogin, DomainError> {
        FakeTelegramAccount::accept_login_token(self, token).await
    }
    async fn list_authorizations(&self) -> Result<Vec<TelegramAuthorization>, DomainError> {
        FakeTelegramAccount::list_authorizations(self).await
    }
    async fn terminate_authorization(&self, authorization_hash: i64) -> Result<(), DomainError> {
        FakeTelegramAccount::terminate_authorization(self, authorization_hash).await
    }
    async fn log_out(&self) -> Result<(), DomainError> {
        FakeTelegramAccount::log_out(self).await
    }
    async fn avatar_jpeg(&self) -> Result<Option<Vec<u8>>, DomainError> {
        FakeTelegramAccount::avatar_jpeg(self).await
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::fake_telegram::cloud::tests::{CARLOS, ManualClock, START};
    use crate::fake_telegram::cloud::{FakeCloud, FakeTelegramCloud};
    use crate::fake_telegram::options::FakeTelegramOptions;
    use crate::fake_telegram::people::DEFAULT_USER_ID;
    use crate::fake_telegram::session::tests::MemoryKeyStore;
    use std::path::Path;

    pub struct Device {
        pub session: Arc<FakeTelegramSession>,
        pub account: FakeTelegramAccount,
    }

    pub fn make_device(
        directory: &Path,
        clock: &ManualClock,
        name: &str,
        configure: impl FnOnce(&mut FakeTelegramOptions),
    ) -> Device {
        let mut options = FakeTelegramOptions {
            device_model: name.to_owned(),
            platform: "linux".to_owned(),
            app_name: "Bento test".to_owned(),
            ..FakeTelegramOptions::default()
        };
        configure(&mut options);
        let cloud: Arc<dyn FakeCloud> = Arc::new(FakeTelegramCloud::with_clock(directory, clock.clock()));
        let session = Arc::new(FakeTelegramSession::new(
            cloud,
            Arc::new(MemoryKeyStore::default()),
            options,
            None,
        ));
        Device {
            account: FakeTelegramAccount::new(Arc::clone(&session)),
            session,
        }
    }

    /// Phone login with code `12345`; the default number is Ana's.
    pub async fn sign_in(device: &Device, phone: Option<&str>) {
        device
            .account
            .start_phone_login(phone.unwrap_or("+57 300 000 0001"))
            .await
            .unwrap();
        let status = device.account.submit_code(FAKE_LOGIN_CODE).await.unwrap();
        assert!(status.authorized());
    }

    #[tokio::test]
    async fn qr_login_auto_approves_after_two_seconds() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let device = make_device(directory.path(), &clock, "laptop", |_| {});
        let status = device.account.start_qr_login().await.unwrap();
        assert_eq!(status.step, LoginStep::QrPending);
        assert!(status.qr_url.unwrap().starts_with("tg://login?token="));
        assert_eq!(device.account.poll_login().await.unwrap().step, LoginStep::QrPending);
        clock.advance(2.5);
        let status = device.account.poll_login().await.unwrap();
        assert!(status.authorized());
        assert_eq!(status.account.unwrap().user_id, DEFAULT_USER_ID);
        let sessions = device.account.list_authorizations().await.unwrap();
        assert!(sessions[0].current && sessions[0].hash == 0);
        assert_eq!(sessions[0].device_model, "laptop");
    }

    #[tokio::test]
    async fn manual_qr_login_waits_and_refreshes_expired_tokens() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let device = make_device(directory.path(), &clock, "laptop", |options| {
            options.manual_login = true
        });
        let first = device.account.start_qr_login().await.unwrap();
        clock.advance(5.0);
        assert_eq!(device.account.poll_login().await.unwrap().step, LoginStep::QrPending);
        clock.advance(30.0);
        let refreshed = device.account.poll_login().await.unwrap();
        assert_ne!(refreshed.qr_token, first.qr_token);
        assert!(device.account.approve_pending_login().await.unwrap().authorized());
    }

    #[tokio::test]
    async fn phone_login_with_code_and_two_factor_password() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let device = make_device(directory.path(), &clock, "laptop", |options| options.two_factor = true);
        let invalid = device.account.start_phone_login("12").await.unwrap();
        assert_eq!(invalid.error_code.as_deref(), Some("telegram_phone_invalid"));
        assert_eq!(
            device.account.submit_code("12345").await.unwrap_err().code,
            "telegram_login_expired"
        );
        let status = device.account.start_phone_login("+57 300 000 0002").await.unwrap();
        assert_eq!(status.step, LoginStep::CodeRequired);
        assert_eq!(status.code_length, Some(5));
        let wrong = device.account.submit_code("00000").await.unwrap();
        assert_eq!(wrong.error_code.as_deref(), Some("telegram_code_invalid"));
        let password = device.account.submit_code("12 345").await.unwrap();
        assert_eq!(password.step, LoginStep::PasswordRequired);
        assert_eq!(password.password_hint.as_deref(), Some("demo"));
        let wrong = device.account.submit_password("nope").await.unwrap();
        assert_eq!(wrong.error_code.as_deref(), Some("telegram_password_invalid"));
        let status = device.account.submit_password(FAKE_PASSWORD).await.unwrap();
        assert_eq!(status.account.unwrap().user_id, CARLOS);
    }

    #[tokio::test]
    async fn accept_login_token_terminate_and_log_out() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let host = make_device(directory.path(), &clock, "host", |_| {});
        let guest = make_device(directory.path(), &clock, "guest", |options| {
            options.manual_login = true;
            options.account = "carlos".to_owned();
        });
        sign_in(&host, None).await;
        let pending = guest.account.start_qr_login().await.unwrap();
        let accepted = host
            .account
            .accept_login_token(&pending.qr_token.unwrap())
            .await
            .unwrap();
        assert_eq!(accepted.device_model.as_deref(), Some("guest"));
        let status = guest.account.poll_login().await.unwrap();
        // The new device signs in to the approver's account, not the one it asked for.
        assert_eq!(status.account.unwrap().user_id, DEFAULT_USER_ID);
        let other = host
            .account
            .list_authorizations()
            .await
            .unwrap()
            .into_iter()
            .find(|item| !item.current)
            .unwrap();
        assert_eq!(
            host.account.terminate_authorization(12345).await.unwrap_err().code,
            "telegram_authorization_not_found"
        );
        let phone = host.account.list_authorizations().await.unwrap();
        assert!(phone.iter().any(|item| item.device_model == "Pixel 8"));
        let guest_hash = host
            .account
            .list_authorizations()
            .await
            .unwrap()
            .into_iter()
            .find(|item| item.device_model == "guest")
            .unwrap()
            .hash;
        let _ = other;
        host.account.terminate_authorization(guest_hash).await.unwrap();
        assert_eq!(guest.account.status().await.unwrap().step, LoginStep::SignedOut);
        host.account.log_out().await.unwrap();
        assert_eq!(host.account.status().await.unwrap().step, LoginStep::SignedOut);
        assert_eq!(host.account.avatar_jpeg().await.unwrap(), None);
    }

    #[tokio::test]
    async fn fresh_sessions_can_refuse_terminating_others() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let device = make_device(directory.path(), &clock, "laptop", |options| {
            options.session_too_new = true
        });
        sign_in(&device, None).await;
        let error = device.account.terminate_authorization(1).await.unwrap_err();
        assert_eq!(error.code, "telegram_session_too_new");
        clock.advance(25.0 * 3600.0);
        assert_eq!(
            device.account.terminate_authorization(1).await.unwrap_err().code,
            "telegram_authorization_not_found"
        );
        assert!(device.account.avatar_jpeg().await.unwrap().is_some());
    }
}
