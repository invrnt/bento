//! The connection-free parts of the MTProto account adapter: what the MTProto account answers before any
//! request reaches Telegram (no login in progress, malformed phone, the current session's hash, signed out).

use std::sync::Arc;

use bento_adapters::telegram_mtproto::account::MtprotoTelegramAccount;
use bento_domain::account::LoginStep;
use bento_domain::errors::TELEGRAM_LOGIN_EXPIRED;
use bento_ports::key_store::{KeyStorePort, TELEGRAM_SESSION};
use bento_ports::telegram::TelegramAccountPort;

use crate::support::world;

#[tokio::test]
async fn a_signed_out_account_answers_without_telegram() {
    let w = world();
    let account = MtprotoTelegramAccount::new(Arc::clone(&w.session));

    let status = account.status().await.unwrap();
    assert_eq!(status.step, LoginStep::SignedOut);
    assert!(status.account.is_none() && status.qr_url.is_none());
    assert_eq!(account.avatar_jpeg().await.unwrap(), None);
    assert_eq!(account.poll_login().await.unwrap().step, LoginStep::SignedOut);
    assert_eq!(w.factory.built_count(), 0);
}

#[tokio::test]
async fn codes_and_passwords_without_a_login_in_progress_are_expired_logins() {
    let w = world();
    let account = MtprotoTelegramAccount::new(Arc::clone(&w.session));

    let code = account.submit_code("12345").await.unwrap_err();
    assert_eq!(code.code, TELEGRAM_LOGIN_EXPIRED);
    let password = account.submit_password("secret").await.unwrap_err();
    assert_eq!(password.code, TELEGRAM_LOGIN_EXPIRED);
    assert_eq!(w.factory.built_count(), 0);
}

#[tokio::test]
async fn a_phone_number_with_too_few_digits_is_refused_locally() {
    let w = world();
    let account = MtprotoTelegramAccount::new(Arc::clone(&w.session));

    let status = account.start_phone_login("12").await.unwrap();

    assert_eq!(status.step, LoginStep::SignedOut);
    assert_eq!(status.error_code.as_deref(), Some("telegram_phone_invalid"));
    assert_eq!(w.factory.built_count(), 0, "refused before any request");
}

#[tokio::test]
async fn the_current_session_cannot_be_terminated() {
    // Telegram lists the current session with hash 0; signing it out is `log_out`, not `resetAuthorization`.
    let w = world();
    let account = MtprotoTelegramAccount::new(Arc::clone(&w.session));

    let error = account.terminate_authorization(0).await.unwrap_err();

    assert_eq!(error.code, "telegram_authorization_not_found");
    assert_eq!(w.factory.built_count(), 0);
}

#[tokio::test]
async fn logging_out_without_a_session_clears_the_store_and_reads_signed_out() {
    let w = world();
    // A blank stored value (an interrupted earlier sign-out) is no session: nothing to tell Telegram.
    w.store.put(TELEGRAM_SESSION, b" ").await.unwrap();
    let account = MtprotoTelegramAccount::new(Arc::clone(&w.session));

    account.log_out().await.unwrap();

    assert!(w.store.get(TELEGRAM_SESSION).await.unwrap().is_none());
    assert_eq!(account.status().await.unwrap().step, LoginStep::SignedOut);
    assert_eq!(account.avatar_jpeg().await.unwrap(), None);
    assert_eq!(w.factory.built_count(), 0);
}
