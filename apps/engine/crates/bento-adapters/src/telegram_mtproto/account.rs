//! `TelegramAccountPort` over MTProto: QR login (refreshed automatically), phone code, 2FA, sessions.
//!
//! Recoverable input mistakes come back as an `AccountStatus` on the same step with `error_code`; calls made in
//! the wrong state raise `TelegramAccountError('telegram_login_expired')`. The pending login lives in this process
//! (the API); a QR token is renewed shortly before it expires while the QR wait runs in a background task.
//!
//! grammers has no QR login and hides the sent-code type, so both flows use raw TL (`auth.exportLoginToken`,
//! `auth.importLoginToken`, `auth.sendCode`, `auth.signIn`); only the SRP password check uses
//! `Client::check_password`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE;
use chrono::{DateTime, Utc};
use grammers_client::SignInError;
use grammers_client::client::PasswordToken;
use grammers_tl_types as tl;
use tokio::task::JoinHandle;
use tracing::warn;

use bento_domain::account::{AcceptedLogin, AccountStatus, LoginStep, TelegramAuthorization};
use bento_domain::errors::{
    DomainError, TELEGRAM_CODE_INVALID, TELEGRAM_FLOOD_WAIT, TELEGRAM_LOGIN_EXPIRED, TELEGRAM_NETWORK,
    TELEGRAM_PASSWORD_INVALID, TELEGRAM_SESSION_TOO_NEW,
};
use bento_ports::telegram::TelegramAccountPort;

use super::client::MtprotoClient;
use super::errors::{MtprotoError, map_telethon_error, storage_unavailable};
use super::messages::timestamp;
use super::session::MtprotoSession;
use super::transport::download_location;

pub const QR_REFRESH_MARGIN_SECONDS: f64 = 3.0;
const RECOVERABLE: &[&str] = &[TELEGRAM_FLOOD_WAIT, TELEGRAM_NETWORK];
const TELEGRAM_PHONE_INVALID: &str = "telegram_phone_invalid";
const TELEGRAM_AUTHORIZATION_NOT_FOUND: &str = "telegram_authorization_not_found";

pub type Now = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// A QR login token (never logged).
#[derive(Clone)]
struct QrToken {
    token: Vec<u8>,
    expires: DateTime<Utc>,
}

impl QrToken {
    /// Telethon `QRLogin.url`: `tg://login?token=` + padded URL-safe base64.
    fn url(&self) -> String {
        format!("tg://login?token={}", URL_SAFE.encode(&self.token))
    }
}

impl Drop for QrToken {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.token);
    }
}

enum QrOutcome {
    Token(QrToken),
    Success,
    PasswordNeeded,
}

enum SignInOutcome {
    Success,
    CodeInvalid,
    CodeExpired,
    PasswordNeeded,
    PhoneInvalid,
}

#[derive(Default)]
struct LoginState {
    step: Option<LoginStep>,
    qr: Option<QrToken>,
    /// Identity of the current QR login; bumped on every reset.
    qr_generation: u64,
    qr_client: Option<MtprotoClient>,
    qr_task: Option<JoinHandle<()>>,
    phone: Option<String>,
    phone_code_hash: Option<String>,
    code_length: Option<i64>,
    code_delivery: Option<String>,
    password_hint: Option<String>,
    error: Option<(String, Option<i64>)>,
}

impl LoginState {
    fn step(&self) -> LoginStep {
        self.step.unwrap_or(LoginStep::SignedOut)
    }
}

struct Inner {
    session: Arc<MtprotoSession>,
    now: Now,
    state: parking_lot::Mutex<LoginState>,
}

#[derive(Clone)]
pub struct MtprotoTelegramAccount(Arc<Inner>);

impl MtprotoTelegramAccount {
    pub fn new(session: Arc<MtprotoSession>) -> Self {
        Self::with_clock(session, Arc::new(Utc::now))
    }

    pub fn with_clock(session: Arc<MtprotoSession>, now: Now) -> Self {
        Self(Arc::new(Inner {
            session,
            now,
            state: parking_lot::Mutex::new(LoginState::default()),
        }))
    }

    pub fn session(&self) -> &Arc<MtprotoSession> {
        &self.0.session
    }
}

impl Inner {
    fn qr_expired(&self, state: &LoginState) -> bool {
        state.qr.as_ref().is_none_or(|qr| qr.expires <= (self.now)())
    }

    fn pending_status(&self) -> AccountStatus {
        let state = self.state.lock();
        let (code, retry_after) = state
            .error
            .clone()
            .map_or((None, None), |(code, retry)| (Some(code), retry));
        match state.step() {
            LoginStep::QrPending if state.qr.is_some() => {
                let qr = state.qr.as_ref().expect("checked");
                AccountStatus {
                    qr_url: Some(qr.url()),
                    qr_token: Some(qr.token.clone()),
                    qr_expires_at: Some(qr.expires),
                    error_code: code,
                    retry_after_seconds: retry_after,
                    ..AccountStatus::new(LoginStep::QrPending)
                }
            }
            LoginStep::PasswordRequired => AccountStatus {
                password_hint: state.password_hint.clone(),
                ..AccountStatus::new(LoginStep::PasswordRequired)
            },
            LoginStep::CodeRequired => AccountStatus {
                code_length: state.code_length,
                code_delivery: state.code_delivery.clone(),
                ..AccountStatus::new(LoginStep::CodeRequired)
            },
            LoginStep::Failed => AccountStatus {
                error_code: Some(code.unwrap_or_else(|| TELEGRAM_LOGIN_EXPIRED.to_string())),
                ..AccountStatus::new(LoginStep::Failed)
            },
            _ => AccountStatus {
                error_code: code,
                retry_after_seconds: retry_after,
                ..AccountStatus::new(LoginStep::SignedOut)
            },
        }
    }

    /// Forget the pending login and stop the QR wait.
    fn reset(&self) {
        let task = {
            let mut state = self.state.lock();
            let generation = state.qr_generation.wrapping_add(1);
            let task = state.qr_task.take();
            *state = LoginState {
                qr_generation: generation,
                ..LoginState::default()
            };
            task
        };
        if let Some(task) = task {
            task.abort();
        }
    }

    async fn status(&self) -> Result<AccountStatus, DomainError> {
        if let Some(account) = self.session.account().await? {
            self.reset();
            return Ok(AccountStatus {
                account: Some(account),
                ..AccountStatus::new(LoginStep::Authorized)
            });
        }
        Ok(self.pending_status())
    }

    async fn export_qr(&self, client: Option<&MtprotoClient>) -> Result<QrOutcome, DomainError> {
        let call = |client: MtprotoClient| async move { export_login_token(&client).await };
        match client {
            Some(client) => {
                let client = client.clone();
                self.session.call_unauthorized(move |_| call(client.clone())).await
            }
            None => self.session.call_unauthorized(call).await,
        }
    }

    /// Telethon `QRLogin.recreate()`: a fresh token for the same QR login; `false` (with the error kept for the
    /// status) when Telegram refused.
    async fn recreate_qr(self: &Arc<Self>) -> bool {
        let (generation, client) = {
            let state = self.state.lock();
            if state.qr.is_none() {
                return false;
            }
            (state.qr_generation, state.qr_client.clone())
        };
        match self.export_qr(client.as_ref()).await {
            Ok(QrOutcome::Token(token)) => {
                let mut state = self.state.lock();
                if state.qr_generation == generation {
                    state.qr = Some(token);
                    state.error = None;
                }
                true
            }
            Ok(QrOutcome::Success) => {
                self.qr_authorized(generation, client).await;
                false
            }
            Ok(QrOutcome::PasswordNeeded) => {
                self.require_password().await;
                false
            }
            Err(error) => {
                let retry = error.retry_after_seconds();
                self.state.lock().error = Some((error.code, retry));
                false
            }
        }
    }

    fn ensure_qr_task(self: &Arc<Self>) {
        let mut state = self.state.lock();
        if state.qr_task.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        let inner = Arc::clone(self);
        let generation = state.qr_generation;
        state.qr_task = Some(tokio::spawn(async move { inner.wait_for_qr(generation).await }));
    }

    fn qr_current(&self, generation: u64) -> Option<(DateTime<Utc>, Option<MtprotoClient>)> {
        let state = self.state.lock();
        if state.step() != LoginStep::QrPending || state.qr_generation != generation {
            return None;
        }
        state.qr.as_ref().map(|qr| (qr.expires, state.qr_client.clone()))
    }

    /// Telethon `QRLogin.wait()` in a loop: renew the token shortly before it expires, finish on acceptance.
    async fn wait_for_qr(self: Arc<Self>, generation: u64) {
        while let Some((expires, client)) = self.qr_current(generation) {
            let client = match client {
                Some(client) => client,
                None => match self.session.client().await {
                    Ok(client) => client,
                    Err(error) => {
                        self.qr_failed(generation, Some(error.code));
                        return;
                    }
                },
            };
            let remaining = (expires - (self.now)()).num_milliseconds() as f64 / 1000.0 - QR_REFRESH_MARGIN_SECONDS;
            let waited = tokio::time::timeout(
                Duration::from_secs_f64(remaining.max(1.0)),
                client.login_token_accepted(),
            )
            .await;
            if waited.is_err() {
                if !self.recreate_qr().await {
                    return;
                }
                continue;
            }
            // `updateLoginToken`: export again to learn the outcome (migrating to the account's DC if needed).
            let outcome = self
                .session
                .call_unauthorized(|_| {
                    let client = client.clone();
                    async move {
                        match export_login_token(&client).await {
                            Ok(outcome) => Ok(Ok(outcome)),
                            Err(error) if map_telethon_error(&error).is_none() => Ok(Err(())),
                            Err(error) => Err(error),
                        }
                    }
                })
                .await;
            match outcome {
                Ok(Ok(QrOutcome::Success)) => {
                    self.qr_authorized(generation, Some(client)).await;
                    return;
                }
                Ok(Ok(QrOutcome::Token(token))) => {
                    let mut state = self.state.lock();
                    if state.qr_generation == generation {
                        state.qr = Some(token);
                    }
                }
                Ok(Ok(QrOutcome::PasswordNeeded)) => {
                    self.require_password().await;
                    return;
                }
                Ok(Err(())) => {
                    self.qr_failed(generation, None);
                    return;
                }
                Err(error) => {
                    self.qr_failed(generation, Some(error.code));
                    return;
                }
            }
        }
    }

    fn qr_failed(&self, generation: u64, code: Option<String>) {
        let mut state = self.state.lock();
        if state.qr_generation != generation {
            return;
        }
        state.qr = None;
        state.step = Some(LoginStep::Failed);
        state.error = Some((code.unwrap_or_else(|| TELEGRAM_LOGIN_EXPIRED.to_string()), None));
    }

    async fn qr_authorized(&self, generation: u64, client: Option<MtprotoClient>) {
        let client = match client {
            Some(client) => client,
            None => match self.session.client().await {
                Ok(client) => client,
                Err(error) => {
                    self.qr_failed(generation, Some(error.code));
                    return;
                }
            },
        };
        if let Err(error) = self.session.save_session(&client).await {
            self.qr_failed(generation, Some(error.code));
            return;
        }
        let mut state = self.state.lock();
        if state.qr_generation == generation {
            state.qr = None;
            state.step = Some(LoginStep::Authorized);
        }
    }

    async fn require_password(&self) {
        {
            let mut state = self.state.lock();
            state.qr = None;
            state.step = Some(LoginStep::PasswordRequired);
        }
        let hint = self
            .session
            .call_unauthorized(|client| async move { password_info(&client).await })
            .await
            .ok()
            .and_then(|password| password.hint)
            .filter(|hint| !hint.is_empty());
        self.state.lock().password_hint = hint;
    }

    async fn finish(&self) -> Result<AccountStatus, DomainError> {
        let client = self.session.client().await?;
        self.session.save_session(&client).await?;
        self.reset();
        let Some(account) = self.session.account().await? else {
            return Err(DomainError::telegram_account(
                TELEGRAM_LOGIN_EXPIRED,
                "Telegram did not complete the login",
                None,
            ));
        };
        Ok(AccountStatus {
            account: Some(account),
            ..AccountStatus::new(LoginStep::Authorized)
        })
    }
}

#[async_trait]
impl TelegramAccountPort for MtprotoTelegramAccount {
    async fn status(&self) -> Result<AccountStatus, DomainError> {
        self.0.status().await
    }

    async fn start_qr_login(&self) -> Result<AccountStatus, DomainError> {
        let inner = &self.0;
        let status = inner.status().await?;
        if status.authorized() {
            return Ok(status);
        }
        let reusable = {
            let state = inner.state.lock();
            state.step() == LoginStep::QrPending && state.qr.is_some() && !inner.qr_expired(&state)
        };
        if reusable {
            inner.ensure_qr_task();
            return Ok(inner.pending_status());
        }
        inner.reset();
        let client = inner.session.client().await?;
        let generation = inner.state.lock().qr_generation;
        match inner.export_qr(Some(&client)).await {
            Ok(QrOutcome::Token(token)) => {
                let mut state = inner.state.lock();
                state.qr = Some(token);
                state.qr_client = Some(client);
                state.step = Some(LoginStep::QrPending);
            }
            Ok(QrOutcome::Success) => {
                inner.qr_authorized(generation, Some(client)).await;
                return inner.status().await;
            }
            Ok(QrOutcome::PasswordNeeded) => {
                inner.require_password().await;
                return Ok(inner.pending_status());
            }
            Err(error) if error.code == TELEGRAM_FLOOD_WAIT => {
                return Ok(AccountStatus {
                    retry_after_seconds: error.retry_after_seconds(),
                    error_code: Some(error.code),
                    ..AccountStatus::new(LoginStep::SignedOut)
                });
            }
            Err(error) => return Err(error),
        }
        inner.ensure_qr_task();
        Ok(inner.pending_status())
    }

    async fn poll_login(&self) -> Result<AccountStatus, DomainError> {
        let inner = &self.0;
        let status = inner.status().await?;
        if status.authorized() {
            return Ok(status);
        }
        let (pending, expired) = {
            let state = inner.state.lock();
            (
                state.step() == LoginStep::QrPending && state.qr.is_some(),
                inner.qr_expired(&state),
            )
        };
        if pending {
            if expired {
                inner.recreate_qr().await;
            }
            inner.ensure_qr_task();
        }
        Ok(inner.pending_status())
    }

    async fn start_phone_login(&self, phone: &str) -> Result<AccountStatus, DomainError> {
        let inner = &self.0;
        let status = inner.status().await?;
        if status.authorized() {
            return Ok(status);
        }
        inner.reset();
        if phone.chars().filter(char::is_ascii_digit).count() < 5 {
            return Ok(AccountStatus {
                error_code: Some(TELEGRAM_PHONE_INVALID.to_string()),
                ..AccountStatus::new(LoginStep::SignedOut)
            });
        }
        let number = parse_phone(phone);
        let number = number.as_str();
        let sent = inner
            .session
            .call_unauthorized(|client| async move {
                let request = tl::functions::auth::SendCode {
                    phone_number: number.to_string(),
                    api_id: client.api_id(),
                    api_hash: client.api_hash().to_string(),
                    settings: tl::types::CodeSettings {
                        allow_flashcall: false,
                        current_number: false,
                        allow_app_hash: false,
                        allow_missed_call: false,
                        allow_firebase: false,
                        unknown_number: false,
                        logout_tokens: None,
                        token: None,
                        app_sandbox: None,
                    }
                    .into(),
                };
                match client.invoke(&request).await {
                    Ok(sent) => Ok(Some(sent)),
                    Err(error)
                        if error.is("PHONE_NUMBER_INVALID")
                            || error.is("PHONE_NUMBER_BANNED")
                            || error.is("PHONE_NUMBER_UNOCCUPIED") =>
                    {
                        Ok(None)
                    }
                    Err(error) => Err(error),
                }
            })
            .await;
        let sent = match sent {
            Ok(sent) => sent,
            Err(error) if RECOVERABLE.contains(&error.code.as_str()) => {
                return Ok(error_status(LoginStep::SignedOut, &error, None));
            }
            Err(error) => return Err(error),
        };
        let sent = match sent {
            None => {
                return Ok(AccountStatus {
                    error_code: Some(TELEGRAM_PHONE_INVALID.to_string()),
                    ..AccountStatus::new(LoginStep::SignedOut)
                });
            }
            Some(tl::enums::auth::SentCode::Code(sent)) => sent,
            // Signed in by a future-auth token: nothing to type.
            Some(tl::enums::auth::SentCode::Success(_)) => return inner.finish().await,
            Some(tl::enums::auth::SentCode::PaymentRequired(_)) => {
                return Err(DomainError::telegram_account(
                    TELEGRAM_LOGIN_EXPIRED,
                    "Telegram requires a payment before sending the login code",
                    bento_domain::details! {"reason" => "payment_required"},
                ));
            }
        };
        let (code_length, code_delivery) = sent_code_shape(Some(&sent.r#type));
        let mut state = inner.state.lock();
        state.phone = Some(phone.to_string());
        state.phone_code_hash = Some(sent.phone_code_hash);
        state.code_length = code_length;
        state.code_delivery = code_delivery.map(str::to_string);
        state.step = Some(LoginStep::CodeRequired);
        drop(state);
        Ok(inner.pending_status())
    }

    async fn submit_code(&self, code: &str) -> Result<AccountStatus, DomainError> {
        let inner = &self.0;
        let (phone, phone_code_hash) = {
            let state = inner.state.lock();
            match (&state.phone, state.step()) {
                (Some(phone), LoginStep::CodeRequired) => (phone.clone(), state.phone_code_hash.clone()),
                _ => {
                    return Err(DomainError::telegram_account(
                        TELEGRAM_LOGIN_EXPIRED,
                        "No phone login is in progress",
                        None,
                    ));
                }
            }
        };
        let cleaned: String = code.chars().filter(|value| !value.is_whitespace()).collect();
        let number = parse_phone(&phone);
        let (number, hash, cleaned) = (number.as_str(), phone_code_hash.unwrap_or_default(), cleaned.as_str());
        let hash = hash.as_str();
        let result = inner
            .session
            .call_unauthorized(|client| async move {
                let request = tl::functions::auth::SignIn {
                    phone_number: number.to_string(),
                    phone_code_hash: hash.to_string(),
                    phone_code: Some(cleaned.to_string()),
                    email_verification: None,
                };
                match client.invoke(&request).await {
                    Ok(tl::enums::auth::Authorization::Authorization(_)) => Ok(SignInOutcome::Success),
                    // Telethon raises `PhoneNumberUnoccupiedError` for a sign-up request.
                    Ok(tl::enums::auth::Authorization::SignUpRequired(_)) => Ok(SignInOutcome::PhoneInvalid),
                    Err(error) if error.is("PHONE_CODE_INVALID") => Ok(SignInOutcome::CodeInvalid),
                    Err(error) if error.is("PHONE_CODE_EXPIRED") => Ok(SignInOutcome::CodeExpired),
                    Err(error) if error.is("SESSION_PASSWORD_NEEDED") => Ok(SignInOutcome::PasswordNeeded),
                    Err(error) if error.is("PHONE_NUMBER_UNOCCUPIED") => Ok(SignInOutcome::PhoneInvalid),
                    Err(error) => Err(error),
                }
            })
            .await;
        let result = match result {
            Ok(result) => result,
            Err(error) if RECOVERABLE.contains(&error.code.as_str()) => {
                return Ok(error_status(LoginStep::CodeRequired, &error, None));
            }
            Err(error) => return Err(error),
        };
        match result {
            SignInOutcome::CodeInvalid => {
                let state = inner.state.lock();
                Ok(AccountStatus {
                    error_code: Some(TELEGRAM_CODE_INVALID.to_string()),
                    code_length: state.code_length,
                    code_delivery: state.code_delivery.clone(),
                    ..AccountStatus::new(LoginStep::CodeRequired)
                })
            }
            SignInOutcome::CodeExpired => {
                inner.reset();
                Err(DomainError::telegram_account(
                    TELEGRAM_LOGIN_EXPIRED,
                    "The login code expired",
                    bento_domain::details! {"reason" => "expired"},
                ))
            }
            SignInOutcome::PhoneInvalid => {
                inner.reset();
                Ok(AccountStatus {
                    error_code: Some(TELEGRAM_PHONE_INVALID.to_string()),
                    ..AccountStatus::new(LoginStep::SignedOut)
                })
            }
            SignInOutcome::PasswordNeeded => {
                inner.require_password().await;
                Ok(inner.pending_status())
            }
            SignInOutcome::Success => inner.finish().await,
        }
    }

    async fn submit_password(&self, password: &str) -> Result<AccountStatus, DomainError> {
        let inner = &self.0;
        if inner.state.lock().step() != LoginStep::PasswordRequired {
            return Err(DomainError::telegram_account(
                TELEGRAM_LOGIN_EXPIRED,
                "No password is being requested",
                None,
            ));
        }
        let result = inner
            .session
            .call_unauthorized(|client| async move {
                let info = password_info(&client).await?;
                if info.current_algo.is_none() || info.srp_b.is_none() || info.srp_id.is_none() {
                    // No 2FA password is set after all; Telegram should not have asked for one.
                    return Err(MtprotoError::Domain(storage_unavailable()));
                }
                match client
                    .raw()
                    .check_password(PasswordToken::new(info), password.as_bytes())
                    .await
                {
                    Ok(_) => Ok(true),
                    Err(SignInError::InvalidPassword(_)) => Ok(false),
                    Err(SignInError::Other(error)) => Err(error.into()),
                    Err(_) => Err(MtprotoError::Domain(storage_unavailable())),
                }
            })
            .await;
        let accepted = match result {
            Ok(accepted) => accepted,
            Err(error) if RECOVERABLE.contains(&error.code.as_str()) => {
                let hint = inner.state.lock().password_hint.clone();
                return Ok(error_status(LoginStep::PasswordRequired, &error, hint));
            }
            Err(error) => return Err(error),
        };
        if !accepted {
            let hint = inner.state.lock().password_hint.clone();
            return Ok(AccountStatus {
                password_hint: hint,
                error_code: Some(TELEGRAM_PASSWORD_INVALID.to_string()),
                ..AccountStatus::new(LoginStep::PasswordRequired)
            });
        }
        inner.finish().await
    }

    async fn accept_login_token(&self, token: &[u8]) -> Result<AcceptedLogin, DomainError> {
        let result = self
            .0
            .session
            .call(|client| async move {
                match client
                    .invoke(&tl::functions::auth::AcceptLoginToken { token: token.to_vec() })
                    .await
                {
                    Ok(tl::enums::Authorization::Authorization(authorization)) => Ok(Ok(authorization)),
                    Err(error) if error.is("AUTH_TOKEN_EXPIRED") => Ok(Err("expired")),
                    Err(error) if error.is("AUTH_TOKEN_ALREADY_ACCEPTED") => Ok(Err("already_accepted")),
                    Err(error) if error.is("AUTH_TOKEN_INVALID") => Ok(Err("invalid")),
                    Err(error) => Err(error),
                }
            })
            .await?;
        match result {
            Ok(authorization) => Ok(AcceptedLogin {
                authorization_hash: Some(authorization.hash),
                device_model: Some(authorization.device_model),
            }),
            Err(reason) => Err(DomainError::telegram_account(
                TELEGRAM_LOGIN_EXPIRED,
                "The Telegram login token is no longer valid",
                bento_domain::details! {"reason" => reason},
            )),
        }
    }

    /// Telegram lists the current session with hash 0 (`current=true`).
    async fn list_authorizations(&self) -> Result<Vec<TelegramAuthorization>, DomainError> {
        let tl::enums::account::Authorizations::Authorizations(result) = self
            .0
            .session
            .call(|client| async move { client.invoke(&tl::functions::account::GetAuthorizations {}).await })
            .await?;
        let mut items: Vec<TelegramAuthorization> = result
            .authorizations
            .into_iter()
            .map(|item| {
                let tl::enums::Authorization::Authorization(item) = item;
                authorization_of(&item)
            })
            .collect();
        items.sort_by_key(|item| (!item.current, -item.created_at.map_or(0, |value| value.timestamp())));
        Ok(items)
    }

    async fn terminate_authorization(&self, authorization_hash: i64) -> Result<(), DomainError> {
        if authorization_hash == 0 {
            return Err(DomainError::telegram_account(
                TELEGRAM_AUTHORIZATION_NOT_FOUND,
                "Telegram session not found",
                None,
            ));
        }
        let failure = self
            .0
            .session
            .call(|client| async move {
                match client
                    .invoke(&tl::functions::account::ResetAuthorization {
                        hash: authorization_hash,
                    })
                    .await
                {
                    Ok(_) => Ok(None),
                    Err(error) if error.is("FRESH_RESET_AUTHORISATION_FORBIDDEN") => Ok(Some(TELEGRAM_SESSION_TOO_NEW)),
                    Err(error) if error.is("HASH_INVALID") => Ok(Some(TELEGRAM_AUTHORIZATION_NOT_FOUND)),
                    Err(error) => Err(error),
                }
            })
            .await?;
        match failure {
            None => Ok(()),
            Some(TELEGRAM_SESSION_TOO_NEW) => Err(DomainError::telegram_account(
                TELEGRAM_SESSION_TOO_NEW,
                "This session is too new to sign out other devices",
                None,
            )),
            Some(code) => Err(DomainError::telegram_account(code, "Telegram session not found", None)),
        }
    }

    async fn log_out(&self) -> Result<(), DomainError> {
        let inner = &self.0;
        inner.reset();
        let outcome = async {
            if inner.session.account().await?.is_some() {
                inner
                    .session
                    .call(|client| async move {
                        client.invoke(&tl::functions::auth::LogOut {}).await?;
                        Ok(())
                    })
                    .await?;
            }
            Ok::<(), DomainError>(())
        }
        .await;
        if let Err(error) = outcome {
            // The local session is dropped anyway; Telegram expires unused authorizations on its own.
            warn!("Telegram log out did not reach Telegram: {}", error.code);
        }
        inner.session.forget().await
    }

    async fn account_phone(&self) -> Result<Option<String>, DomainError> {
        if self.0.session.account().await?.is_none() {
            return Ok(None);
        }
        self.0
            .session
            .call(|client| async move {
                let phone = client.get_me().await?.and_then(|me| me.phone);
                Ok(phone
                    .map(|phone| phone.chars().filter(char::is_ascii_digit).collect::<String>())
                    .filter(|digits| digits.len() >= 6))
            })
            .await
    }

    async fn avatar_jpeg(&self) -> Result<Option<Vec<u8>>, DomainError> {
        if self.0.session.account().await?.is_none() {
            return Ok(None);
        }
        let photo = self
            .0
            .session
            .call(|client| async move {
                let Some(me) = client.get_me().await? else {
                    return Ok(None);
                };
                let Some(tl::enums::UserProfilePhoto::Photo(photo)) = me.photo else {
                    return Ok(None);
                };
                let location = tl::types::InputPeerPhotoFileLocation {
                    big: true,
                    peer: tl::enums::InputPeer::PeerSelf,
                    photo_id: photo.photo_id,
                }
                .into();
                let mut buffer = Vec::new();
                let mut collect = |chunk: &[u8]| -> Result<bool, MtprotoError> {
                    buffer.extend_from_slice(chunk);
                    Ok(true)
                };
                download_location(&client, location, photo.dc_id, 0, None, &mut collect).await?;
                Ok(Some(buffer))
            })
            .await?;
        Ok(photo.filter(|bytes| !bytes.is_empty()))
    }
}

/// `auth.exportLoginToken`, following a `MigrateTo` answer with `auth.importLoginToken` in the account's DC
/// (Telethon `QRLogin.recreate`/`wait`).
async fn export_login_token(client: &MtprotoClient) -> Result<QrOutcome, MtprotoError> {
    let request = tl::functions::auth::ExportLoginToken {
        api_id: client.api_id(),
        api_hash: client.api_hash().to_string(),
        except_ids: Vec::new(),
    };
    let answer = match client.invoke(&request).await {
        Ok(answer) => answer,
        Err(error) if error.is("SESSION_PASSWORD_NEEDED") => return Ok(QrOutcome::PasswordNeeded),
        Err(error) => return Err(error),
    };
    match answer {
        tl::enums::auth::LoginToken::Token(token) => Ok(QrOutcome::Token(QrToken {
            token: token.token,
            expires: timestamp(token.expires),
        })),
        tl::enums::auth::LoginToken::Success(_) => Ok(QrOutcome::Success),
        tl::enums::auth::LoginToken::MigrateTo(migrate) => {
            client.switch_dc(migrate.dc_id).await?;
            match client
                .invoke(&tl::functions::auth::ImportLoginToken { token: migrate.token })
                .await
            {
                Ok(tl::enums::auth::LoginToken::Success(_)) => Ok(QrOutcome::Success),
                Ok(tl::enums::auth::LoginToken::Token(token)) => Ok(QrOutcome::Token(QrToken {
                    token: token.token,
                    expires: timestamp(token.expires),
                })),
                Ok(tl::enums::auth::LoginToken::MigrateTo(_)) => Err(MtprotoError::Domain(storage_unavailable())),
                Err(error) if error.is("SESSION_PASSWORD_NEEDED") => Ok(QrOutcome::PasswordNeeded),
                Err(error) => Err(error),
            }
        }
    }
}

async fn password_info(client: &MtprotoClient) -> Result<tl::types::account::Password, MtprotoError> {
    let tl::enums::account::Password::Password(password) =
        client.invoke(&tl::functions::account::GetPassword {}).await?;
    Ok(password)
}

fn authorization_of(item: &tl::types::Authorization) -> TelegramAuthorization {
    let date = |seconds: i32| Some(timestamp(seconds));
    TelegramAuthorization {
        hash: item.hash,
        device_model: item.device_model.clone(),
        platform: item.platform.clone(),
        app_name: item.app_name.clone(),
        created_at: date(item.date_created),
        last_active_at: date(item.date_active),
        current: item.current,
    }
}

/// Telethon `utils.parse_phone`: drop `+`, parentheses, spaces and dashes when only digits remain.
pub fn parse_phone(phone: &str) -> String {
    let stripped: String = phone
        .chars()
        .filter(|value| !matches!(value, '+' | '(' | ')' | '-') && !value.is_whitespace())
        .collect();
    if !stripped.is_empty() && stripped.chars().all(|value| value.is_ascii_digit()) {
        stripped
    } else {
        phone.to_string()
    }
}

/// `(code_length, delivery)` of `auth.SentCode.type`. Flash/missed calls carry a pattern or a prefix instead of a
/// length; the digits to type are then the last `length` of the caller's number.
pub fn sent_code_shape(code_type: Option<&tl::enums::auth::SentCodeType>) -> (Option<i64>, Option<&'static str>) {
    use tl::enums::auth::SentCodeType as T;
    let Some(code_type) = code_type else {
        return (None, None);
    };
    let (length, delivery) = match code_type {
        T::App(value) => (Some(value.length), "app"),
        T::Sms(value) => (Some(value.length), "sms"),
        T::Call(value) => (Some(value.length), "call"),
        T::FlashCall(_) => (None, "flash_call"),
        T::MissedCall(value) => (Some(value.length), "missed_call"),
        T::EmailCode(value) => (Some(value.length), "email"),
        T::SetUpEmailRequired(_) => (None, "email"),
        T::FragmentSms(value) => (Some(value.length), "fragment_sms"),
        T::FirebaseSms(value) => (Some(value.length), "firebase_sms"),
        T::SmsWord(_) => (None, "sms"),
        T::SmsPhrase(_) => (None, "sms"),
    };
    (
        length.filter(|length| (1..=12).contains(length)).map(i64::from),
        Some(delivery),
    )
}

fn error_status(step: LoginStep, error: &DomainError, hint: Option<String>) -> AccountStatus {
    AccountStatus {
        password_hint: hint,
        error_code: Some(error.code.clone()),
        retry_after_seconds: error.retry_after_seconds(),
        ..AccountStatus::new(step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tl::enums::auth::SentCodeType as T;

    #[test]
    fn sent_code_shapes_follow_the_code_type() {
        assert_eq!(sent_code_shape(None), (None, None));
        assert_eq!(
            sent_code_shape(Some(&T::App(tl::types::auth::SentCodeTypeApp { length: 5 }))),
            (Some(5), Some("app"))
        );
        assert_eq!(
            sent_code_shape(Some(&T::Sms(tl::types::auth::SentCodeTypeSms { length: 6 }))),
            (Some(6), Some("sms"))
        );
        assert_eq!(
            sent_code_shape(Some(&T::FlashCall(tl::types::auth::SentCodeTypeFlashCall {
                pattern: "123*".into()
            }))),
            (None, Some("flash_call"))
        );
        assert_eq!(
            sent_code_shape(Some(&T::MissedCall(tl::types::auth::SentCodeTypeMissedCall {
                prefix: "+44".into(),
                length: 4
            }))),
            (Some(4), Some("missed_call"))
        );
        assert_eq!(
            sent_code_shape(Some(&T::Sms(tl::types::auth::SentCodeTypeSms { length: 0 }))),
            (None, Some("sms"))
        );
        assert_eq!(
            sent_code_shape(Some(&T::Sms(tl::types::auth::SentCodeTypeSms { length: 13 }))),
            (None, Some("sms"))
        );
    }

    #[test]
    fn phones_are_normalized_like_telethon() {
        assert_eq!(parse_phone("+1 (555) 010-9999"), "15550109999");
        assert_eq!(parse_phone("+57 300 0000000"), "573000000000");
        assert_eq!(parse_phone("ext. 12"), "ext. 12");
    }

    #[test]
    fn qr_urls_use_padded_urlsafe_base64() {
        let token = QrToken {
            token: vec![0xfb, 0xff],
            expires: Utc::now(),
        };
        assert_eq!(token.url(), "tg://login?token=-_8=");
    }

    #[test]
    fn authorizations_map_dates_and_flags() {
        let item = tl::types::Authorization {
            current: true,
            official_app: true,
            password_pending: false,
            encrypted_requests_disabled: false,
            call_requests_disabled: false,
            unconfirmed: false,
            hash: 0,
            device_model: "Desktop".into(),
            platform: "Linux".into(),
            system_version: "6".into(),
            api_id: 1,
            app_name: "Bento".into(),
            app_version: "0.1".into(),
            date_created: 1_700_000_000,
            date_active: 0,
            ip: String::new(),
            country: String::new(),
            region: String::new(),
        };
        let mapped = authorization_of(&item);
        assert!(mapped.current);
        assert_eq!(mapped.created_at, Some(timestamp(1_700_000_000)));
        assert_eq!(mapped.last_active_at, Some(timestamp(0)));
        assert_eq!(mapped.app_name, "Bento");
    }
}
