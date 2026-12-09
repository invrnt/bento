use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bento_adapters::fake_telegram::session::SESSION_PREFIX;
use bento_adapters::fake_telegram::{FAKE_PASSWORD, FAKE_USER};
use bento_domain::account::LoginStep;
use bento_ports::key_store::{KeyStorePort, TELEGRAM_SESSION};
use serde_json::Value;

use crate::support::{ManualClock, cloud, make_device, sign_in};

#[tokio::test]
async fn qr_login_auto_approves_after_two_seconds() {
    let directory = tempfile::tempdir().unwrap();
    let clock = ManualClock::new();
    let device = make_device(directory.path(), Some(&clock), "device", |_| {});
    let account = &device.account;

    let pending = account.start_qr_login().await.unwrap();

    assert_eq!(pending.step, LoginStep::QrPending);
    let url = pending.qr_url.clone().unwrap();
    let token = url.strip_prefix("tg://login?token=").unwrap();
    assert!(!token.contains('='));
    assert_eq!(
        URL_SAFE_NO_PAD.decode(token).unwrap(),
        pending.qr_token.clone().unwrap()
    );
    let expires_at = pending.qr_expires_at.unwrap();
    let ttl = expires_at - cloud(directory.path(), Some(&clock)).now();
    assert_eq!(ttl.num_milliseconds(), 30_000);
    clock.advance(1.5);
    assert_eq!(account.status().await.unwrap().step, LoginStep::QrPending);
    assert_eq!(account.start_qr_login().await.unwrap().qr_token, pending.qr_token);

    clock.advance(0.5);
    let status = account.poll_login().await.unwrap();

    assert!(status.authorized());
    assert_eq!(status.account.as_ref(), Some(&*FAKE_USER));
    assert!(
        device
            .key_store
            .value(TELEGRAM_SESSION)
            .unwrap()
            .starts_with(SESSION_PREFIX)
    );
    assert!(SESSION_PREFIX.starts_with(b"bento-fake-session:v1:"));
    assert!(account.status().await.unwrap().authorized());
}

#[tokio::test]
async fn manual_qr_login_waits_for_explicit_approval_and_refreshes_expired_tokens() {
    let directory = tempfile::tempdir().unwrap();
    let clock = ManualClock::new();
    let device = make_device(directory.path(), Some(&clock), "device", |options| {
        options.manual_login = true
    });
    let account = &device.account;

    let first = account.start_qr_login().await.unwrap();
    clock.advance(31.0);
    assert_eq!(account.status().await.unwrap().qr_token, first.qr_token);
    let refreshed = account.poll_login().await.unwrap();
    assert_eq!(refreshed.step, LoginStep::QrPending);
    assert_ne!(refreshed.qr_token, first.qr_token);
    clock.advance(10.0);
    assert_eq!(account.poll_login().await.unwrap().qr_token, refreshed.qr_token);

    assert!(account.approve_pending_login().await.unwrap().authorized());
}

#[tokio::test]
async fn cloud_level_approval_is_claimed_on_next_poll() {
    let directory = tempfile::tempdir().unwrap();
    let clock = ManualClock::new();
    let device = make_device(directory.path(), Some(&clock), "device", |options| {
        options.manual_login = true
    });
    device.account.start_qr_login().await.unwrap();

    assert_eq!(
        cloud(directory.path(), Some(&clock)).approve_pending_logins().unwrap(),
        1
    );
    assert_eq!(
        cloud(directory.path(), Some(&clock)).approve_pending_logins().unwrap(),
        0
    );
    assert!(device.account.status().await.unwrap().authorized());
}

#[tokio::test]
async fn phone_login_with_code_and_optional_two_factor_password() {
    let directory = tempfile::tempdir().unwrap();
    let plain = make_device(&directory.path().join("plain"), None, "device", |_| {});
    let plain = &plain.account;
    assert_eq!(
        plain.submit_code("12345").await.unwrap_err().code,
        "telegram_login_expired"
    );
    assert_eq!(
        plain.start_phone_login("12").await.unwrap().error_code.as_deref(),
        Some("telegram_phone_invalid")
    );
    assert_eq!(
        plain.start_phone_login("+57 300 000 0001").await.unwrap().step,
        LoginStep::CodeRequired
    );
    let wrong = plain.submit_code("00000").await.unwrap();
    assert_eq!(
        (wrong.step, wrong.error_code.as_deref()),
        (LoginStep::CodeRequired, Some("telegram_code_invalid"))
    );
    assert!(plain.submit_code("123 45").await.unwrap().authorized());

    let guarded = make_device(&directory.path().join("2fa"), None, "device", |options| {
        options.two_factor = true
    });
    let guarded = &guarded.account;
    guarded.start_phone_login("+57 300 000 0001").await.unwrap();
    let needs_password = guarded.submit_code("12345").await.unwrap();
    assert_eq!(
        (needs_password.step, needs_password.password_hint.as_deref()),
        (LoginStep::PasswordRequired, Some("demo"))
    );
    assert_eq!(guarded.status().await.unwrap().step, LoginStep::PasswordRequired);
    let bad = guarded.submit_password("nope").await.unwrap();
    assert_eq!(
        (bad.step, bad.error_code.as_deref()),
        (LoginStep::PasswordRequired, Some("telegram_password_invalid"))
    );
    assert!(guarded.submit_password(FAKE_PASSWORD).await.unwrap().authorized());
}

#[tokio::test]
async fn qr_login_with_two_factor_asks_for_password_after_approval() {
    let directory = tempfile::tempdir().unwrap();
    let clock = ManualClock::new();
    let device = make_device(directory.path(), Some(&clock), "device", |options| {
        options.two_factor = true
    });
    device.account.start_qr_login().await.unwrap();
    clock.advance(2.0);

    assert_eq!(
        device.account.poll_login().await.unwrap().step,
        LoginStep::PasswordRequired
    );
    assert!(device.key_store.value(TELEGRAM_SESSION).is_none());
    assert!(
        device
            .account
            .submit_password(FAKE_PASSWORD)
            .await
            .unwrap()
            .authorized()
    );
}

#[tokio::test]
async fn accept_login_token_authorizes_another_instance() {
    let directory = tempfile::tempdir().unwrap();
    let clock = ManualClock::new();
    let host = make_device(directory.path(), Some(&clock), "host", |_| {});
    let guest = make_device(directory.path(), Some(&clock), "guest", |options| {
        options.manual_login = true
    });
    sign_in(&host).await;
    let pending = guest.account.start_qr_login().await.unwrap();
    let token = pending.qr_token.clone().unwrap();

    let accepted = host.account.accept_login_token(&token).await.unwrap();

    assert!(accepted.authorization_hash.is_some_and(|hash| hash != 0));
    assert_eq!(accepted.device_model.as_deref(), Some("guest"));
    assert!(guest.account.status().await.unwrap().authorized());
    let host_view = host.account.list_authorizations().await.unwrap();
    let find = |items: &[bento_domain::account::TelegramAuthorization], model: &str| {
        items.iter().find(|item| item.device_model == model).cloned().unwrap()
    };
    let host_self = find(&host_view, "host");
    assert!(host_self.current && host_self.hash == 0);
    let host_guest = find(&host_view, "guest");
    assert!(Some(host_guest.hash) == accepted.authorization_hash && !host_guest.current);
    let mut models: Vec<&str> = host_view.iter().map(|item| item.device_model.as_str()).collect();
    models.sort_unstable();
    assert_eq!(models, vec!["Pixel 8", "guest", "host"]);
    let guest_view = guest.account.list_authorizations().await.unwrap();
    assert_eq!(find(&guest_view, "guest").hash, 0);
    assert_ne!(find(&guest_view, "host").hash, 0);
    assert!(guest_view[0].current);

    for token in [token.as_slice(), b"unknown-token".as_slice()] {
        let reused = host.account.accept_login_token(token).await.unwrap_err();
        assert_eq!(reused.code, "telegram_login_expired");
    }
}

#[tokio::test]
async fn accept_login_token_rejects_expired_tokens_and_unauthorized_hosts() {
    let directory = tempfile::tempdir().unwrap();
    let clock = ManualClock::new();
    let host = make_device(directory.path(), Some(&clock), "host", |_| {});
    let guest = make_device(directory.path(), Some(&clock), "guest", |options| {
        options.manual_login = true
    });
    let token = guest.account.start_qr_login().await.unwrap().qr_token.unwrap();

    let unauthorized = host.account.accept_login_token(&token).await.unwrap_err();
    assert_eq!(unauthorized.code, "telegram_not_authorized");

    sign_in(&host).await;
    clock.advance(30.0);
    let expired = host.account.accept_login_token(&token).await.unwrap_err();
    assert_eq!(expired.code, "telegram_login_expired");
    assert_eq!(expired.details.get("reason"), Some(&Value::from("expired")));
    assert_eq!(expired.details.len(), 1);
}

#[tokio::test]
async fn terminate_authorization_signs_the_other_instance_out() {
    let directory = tempfile::tempdir().unwrap();
    let host = make_device(directory.path(), None, "host", |_| {});
    let guest = make_device(directory.path(), None, "guest", |_| {});
    sign_in(&host).await;
    sign_in(&guest).await;
    let guest_hash = host
        .account
        .list_authorizations()
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.device_model == "guest")
        .unwrap()
        .hash;

    host.account.terminate_authorization(guest_hash).await.unwrap();

    assert_eq!(guest.account.status().await.unwrap().step, LoginStep::SignedOut);
    assert_eq!(
        guest.transport.find_vaults().await.unwrap_err().code,
        "telegram_not_authorized"
    );
    for unknown in [guest_hash, 0] {
        let missing = host.account.terminate_authorization(unknown).await.unwrap_err();
        assert_eq!(missing.code, "telegram_authorization_not_found");
    }
    let models: Vec<String> = host
        .account
        .list_authorizations()
        .await
        .unwrap()
        .into_iter()
        .map(|item| item.device_model)
        .collect();
    assert_eq!(models, vec!["host", "Pixel 8"]);
}

#[tokio::test]
async fn fresh_sessions_can_be_configured_to_refuse_terminating_others() {
    let directory = tempfile::tempdir().unwrap();
    let host = make_device(directory.path(), None, "host", |options| options.session_too_new = true);
    sign_in(&host).await;
    let phone = host
        .account
        .list_authorizations()
        .await
        .unwrap()
        .into_iter()
        .find(|item| !item.current)
        .unwrap();

    let refused = host.account.terminate_authorization(phone.hash).await.unwrap_err();

    assert_eq!(refused.code, "telegram_session_too_new");
}

#[tokio::test]
async fn the_simulated_phone_still_approves_qr_logins_after_its_session_is_terminated() {
    let directory = tempfile::tempdir().unwrap();
    let clock = ManualClock::new();
    let host = make_device(directory.path(), Some(&clock), "host", |_| {});
    sign_in(&host).await;
    let phone = host
        .account
        .list_authorizations()
        .await
        .unwrap()
        .into_iter()
        .find(|item| !item.current)
        .unwrap();
    host.account.terminate_authorization(phone.hash).await.unwrap();
    let guest = make_device(directory.path(), Some(&clock), "guest", |_| {});

    guest.account.start_qr_login().await.unwrap();
    clock.advance(2.0);

    assert!(guest.account.poll_login().await.unwrap().authorized());
}

#[tokio::test]
async fn log_out_removes_the_authorization_and_the_stored_session() {
    let directory = tempfile::tempdir().unwrap();
    let device = make_device(directory.path(), None, "device", |_| {});
    assert_eq!(device.account.avatar_jpeg().await.unwrap(), None);
    sign_in(&device).await;
    let avatar = device.account.avatar_jpeg().await.unwrap().unwrap();
    assert!(avatar.starts_with(&[0xFF, 0xD8]) && avatar.ends_with(&[0xFF, 0xD9]));

    device.account.log_out().await.unwrap();

    assert_eq!(device.account.status().await.unwrap().step, LoginStep::SignedOut);
    assert!(device.key_store.value(TELEGRAM_SESSION).is_none());
    let remaining: Vec<String> = cloud(directory.path(), None)
        .authorizations(None)
        .unwrap()
        .into_iter()
        .map(|item| item.device_model)
        .collect();
    assert_eq!(remaining, vec!["Pixel 8"]);
    device.account.log_out().await.unwrap();
}

#[tokio::test]
async fn sessions_from_other_backends_are_ignored() {
    let directory = tempfile::tempdir().unwrap();
    let device = make_device(directory.path(), None, "device", |_| {});
    device
        .key_store
        .put(TELEGRAM_SESSION, b"1BVtsOK8Bu5...telethon-string-session")
        .await
        .unwrap();

    assert_eq!(device.account.status().await.unwrap().step, LoginStep::SignedOut);
}
