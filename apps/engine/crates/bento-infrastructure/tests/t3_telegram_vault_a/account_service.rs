use std::sync::Arc;

use futures::FutureExt as _;
use parking_lot::Mutex;

use bento_adapters::fake_telegram::options::{FAKE_LOGIN_CODE, FAKE_PASSWORD};
use bento_adapters::jobs::SQLiteJobQueue;
use bento_application::account::{AccountService, ChangeListener};
use bento_domain::account::LoginStep;
use bento_domain::errors::DomainError;
use bento_domain::jobs::JobType;
use bento_domain::vault::VaultState;
use bento_ports::jobs::JobQueuePort;
use bento_ports::telegram::TelegramAccountPort;

use crate::support::{DeviceOptions, PHONE, VaultDevice, make_vault_device, make_vault_device_with};

fn service(device: &VaultDevice) -> (AccountService, Arc<SQLiteJobQueue>, Arc<Mutex<Vec<&'static str>>>) {
    let jobs = Arc::new(SQLiteJobQueue::new(device.db.clone(), device.clock.clone()));
    let changes = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&changes);
    let changed: ChangeListener = Arc::new(move || {
        let recorded = Arc::clone(&recorded);
        async move {
            recorded.lock().push("changed");
        }
        .boxed()
    });
    let account: Arc<dyn TelegramAccountPort> = device.runtime.account.clone();
    let service = AccountService::new(
        Arc::new(move || Ok(Some(Arc::clone(&account)))),
        Some(jobs.clone() as Arc<dyn JobQueuePort>),
        Some(changed),
    );
    (service, jobs, changes)
}

async fn reloads(jobs: &SQLiteJobQueue) -> usize {
    let (items, _) = jobs.list(None, 50).await.unwrap();
    items.iter().filter(|job| job.type_ == JobType::AccountReload).count()
}

#[tokio::test]
async fn qr_login_signs_in_and_asks_the_worker_to_reload() {
    let tmp = tempfile::tempdir().unwrap();
    let device = make_vault_device_with(
        tmp.path(),
        &tmp.path().join("cloud"),
        "desk",
        DeviceOptions {
            manual_login: true,
            ..DeviceOptions::default()
        },
    );
    let (service, jobs, changes) = service(&device);
    assert_eq!(service.status().await.unwrap().step, LoginStep::SignedOut);

    let pending = service.start_qr_login().await.unwrap();
    assert_eq!(pending.step, LoginStep::QrPending);
    let qr_url = pending.qr_url.clone().unwrap();
    assert!(qr_url.starts_with("tg://login?token="));
    assert!(pending.qr_token.is_some() && pending.qr_expires_at.is_some());
    // Still valid: the same token.
    assert_eq!(service.start_qr_login().await.unwrap().qr_url, pending.qr_url);

    device.cloud().approve_pending_logins().unwrap();
    let status = service.status().await.unwrap();

    assert_eq!(status.step, LoginStep::Authorized);
    let account = status.account.unwrap();
    assert_eq!(account.display_name, "Ana Demo");
    assert!(account.phone_masked.is_some_and(|phone| !phone.is_empty()));
    assert_eq!(reloads(&jobs).await, 1);
    assert_eq!(*changes.lock(), vec!["changed"]);
    assert!(service.status().await.unwrap().authorized());
    assert_eq!(reloads(&jobs).await, 1);
    assert!(
        service
            .avatar_jpeg()
            .await
            .unwrap()
            .is_some_and(|jpeg| !jpeg.is_empty())
    );
}

#[tokio::test]
async fn expired_qr_tokens_are_replaced_while_polling() {
    let tmp = tempfile::tempdir().unwrap();
    let device = make_vault_device_with(
        tmp.path(),
        &tmp.path().join("cloud"),
        "desk",
        DeviceOptions {
            manual_login: true,
            qr_ttl_seconds: Some(0.0),
            ..DeviceOptions::default()
        },
    );
    let (service, _, _) = service(&device);
    let first = service.start_qr_login().await.unwrap();
    let second = service.status().await.unwrap();
    assert_eq!(second.step, LoginStep::QrPending);
    assert_ne!(second.qr_url, first.qr_url);
}

#[tokio::test]
async fn phone_code_and_two_factor_password() {
    let tmp = tempfile::tempdir().unwrap();
    let device = make_vault_device_with(
        tmp.path(),
        &tmp.path().join("cloud"),
        "desk",
        DeviceOptions {
            two_factor: true,
            ..DeviceOptions::default()
        },
    );
    let (service, jobs, _) = service(&device);
    let expired = service.submit_code(FAKE_LOGIN_CODE).await.unwrap_err();
    assert_eq!(expired.code, "telegram_login_expired");
    assert_eq!(
        service.start_phone_login("12").await.unwrap().error_code.as_deref(),
        Some("telegram_phone_invalid")
    );

    assert_eq!(
        service.start_phone_login(PHONE).await.unwrap().step,
        LoginStep::CodeRequired
    );
    let wrong = service.submit_code("00000").await.unwrap();
    assert_eq!(wrong.step, LoginStep::CodeRequired);
    assert_eq!(wrong.error_code.as_deref(), Some("telegram_code_invalid"));
    let password = service.submit_code(FAKE_LOGIN_CODE).await.unwrap();
    assert_eq!(password.step, LoginStep::PasswordRequired);
    assert_eq!(password.password_hint.as_deref(), Some("demo"));
    let bad = service.submit_password("nope").await.unwrap();
    assert_eq!(bad.step, LoginStep::PasswordRequired);
    assert_eq!(bad.error_code.as_deref(), Some("telegram_password_invalid"));
    assert_eq!(reloads(&jobs).await, 0);

    let status = service.submit_password(FAKE_PASSWORD).await.unwrap();

    assert!(status.authorized());
    assert_eq!(reloads(&jobs).await, 1);
}

#[tokio::test]
async fn logout_keeps_the_local_vault_for_the_same_account() {
    let tmp = tempfile::tempdir().unwrap();
    let device = make_vault_device(tmp.path(), &tmp.path().join("cloud"), "desk");
    let (service, jobs, changes) = service(&device);
    service.start_phone_login(PHONE).await.unwrap();
    service.submit_code(FAKE_LOGIN_CODE).await.unwrap();
    device.vault.create().await.unwrap();

    let status = service.log_out().await.unwrap();

    assert_eq!(status.step, LoginStep::SignedOut);
    assert_eq!(reloads(&jobs).await, 2);
    assert_eq!(changes.lock().len(), 2);
    let signed_out = device.vault.status().await.unwrap();
    assert_eq!(signed_out.state, VaultState::SignedOut);
    // A previously attached device offers to reconnect instead of the first-run welcome.
    assert_eq!(signed_out.reason.as_deref(), Some("session_closed"));
    assert!(device.vault.current().await.unwrap().is_none());
    service.start_phone_login(PHONE).await.unwrap();
    service.submit_code(FAKE_LOGIN_CODE).await.unwrap();
    assert_eq!(device.vault.status().await.unwrap().state, VaultState::Ready);
}

#[tokio::test]
async fn builds_without_credentials_report_telegram_not_available() {
    let unavailable = AccountService::new(Arc::new(|| Err(DomainError::telegram_not_available())), None, None);
    assert_eq!(unavailable.status().await.unwrap_err().code, "telegram_not_available");
    assert_eq!(
        AccountService::new(Arc::new(|| Ok(None)), None, None)
            .avatar_jpeg()
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        AccountService::new(Arc::new(|| Ok(None)), None, None)
            .start_qr_login()
            .await
            .unwrap_err()
            .code,
        "telegram_not_available"
    );
}
