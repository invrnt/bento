//! Port of `bento/application/account.py`.
//!
//! Telegram sign-in of this device (API process).
//!
//! Login runs in the API process; after the session changes the worker is asked to reload (`account_reload`).
//! Logging out keeps the local library and keys, which simply stops sync until the account signs in again.

use std::sync::Arc;

use futures::future::BoxFuture;
use parking_lot::Mutex;
use serde_json::Map;

use bento_domain::account::{AccountStatus, LoginStep};
use bento_domain::errors::DomainError;
use bento_domain::jobs::{JobPriority, JobType};
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};
use bento_ports::telegram::TelegramAccountPort;

/// The Telegram account of this process, if this build has Telegram credentials. `Err` is what the Python callable
/// raises while building the Telegram runtime; it reaches the caller unchanged.
pub type AccountResolver = Arc<dyn Fn() -> Result<Option<Arc<dyn TelegramAccountPort>>, DomainError> + Send + Sync>;

/// Called after a sign-in or sign-out observed by this process.
pub type ChangeListener = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;

/// HTTP-facing sign-in flow. Recoverable input mistakes come back as `AccountStatus.error_code`.
pub struct AccountService {
    resolve: AccountResolver,
    jobs: Option<Arc<dyn JobQueuePort>>,
    on_change: Option<ChangeListener>,
    authorized: Mutex<Option<bool>>,
}

impl std::fmt::Debug for AccountService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountService")
            .field("authorized", &*self.authorized.lock())
            .finish_non_exhaustive()
    }
}

fn telegram_not_available() -> DomainError {
    DomainError {
        code: "telegram_not_available".to_owned(),
        message: "This build has no Telegram application credentials".to_owned(),
        details: Map::new(),
    }
}

impl AccountService {
    pub fn new(
        account: AccountResolver,
        jobs: Option<Arc<dyn JobQueuePort>>,
        on_change: Option<ChangeListener>,
    ) -> Self {
        Self {
            resolve: account,
            jobs,
            on_change,
            authorized: Mutex::new(None),
        }
    }

    /// Advance a pending login (a new QR token replaces an expired one) and report the state.
    pub async fn status(&self) -> Result<AccountStatus, DomainError> {
        let status = self.account()?.poll_login().await?;
        self.observe(status).await
    }

    pub async fn start_qr_login(&self) -> Result<AccountStatus, DomainError> {
        let status = self.account()?.start_qr_login().await?;
        self.observe(status).await
    }

    pub async fn start_phone_login(&self, phone: &str) -> Result<AccountStatus, DomainError> {
        let status = self.account()?.start_phone_login(phone).await?;
        self.observe(status).await
    }

    pub async fn submit_code(&self, code: &str) -> Result<AccountStatus, DomainError> {
        let status = self.account()?.submit_code(code).await?;
        self.observe(status).await
    }

    pub async fn submit_password(&self, password: &str) -> Result<AccountStatus, DomainError> {
        let status = self.account()?.submit_password(password).await?;
        self.observe(status).await
    }

    pub async fn log_out(&self) -> Result<AccountStatus, DomainError> {
        self.account()?.log_out().await?;
        *self.authorized.lock() = Some(false);
        self.changed().await?;
        Ok(AccountStatus::new(LoginStep::SignedOut))
    }

    pub async fn avatar_jpeg(&self) -> Result<Option<Vec<u8>>, DomainError> {
        match (self.resolve)()? {
            None => Ok(None),
            Some(account) => account.avatar_jpeg().await,
        }
    }

    fn account(&self) -> Result<Arc<dyn TelegramAccountPort>, DomainError> {
        (self.resolve)()?.ok_or_else(telegram_not_available)
    }

    async fn observe(&self, status: AccountStatus) -> Result<AccountStatus, DomainError> {
        let authorized = status.authorized();
        let previous = std::mem::replace(&mut *self.authorized.lock(), Some(authorized));
        // Only a login observed by this process is a change; an already signed-in session at startup is not.
        if authorized && previous == Some(false) {
            self.changed().await?;
        }
        Ok(status)
    }

    async fn changed(&self) -> Result<(), DomainError> {
        if let Some(jobs) = &self.jobs {
            jobs.enqueue(
                JobType::AccountReload,
                JobPriority::BlobAsset as i64,
                Map::new(),
                EnqueueOptions {
                    asset_id: None,
                    max_attempts: 1,
                },
            )
            .await?;
        }
        if let Some(on_change) = &self.on_change {
            on_change().await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::test_support::StubAccount;
    use futures::FutureExt as _;

    fn listener(counter: Arc<Mutex<Vec<&'static str>>>) -> ChangeListener {
        Arc::new(move || {
            let counter = Arc::clone(&counter);
            async move {
                counter.lock().push("changed");
            }
            .boxed()
        })
    }

    #[tokio::test]
    async fn a_login_observed_here_is_a_change_but_startup_sign_in_is_not() {
        let account = Arc::new(StubAccount::new(false));
        let resolved: Arc<dyn TelegramAccountPort> = account.clone();
        let changes = Arc::new(Mutex::new(Vec::new()));
        let service = AccountService::new(
            Arc::new(move || Ok(Some(Arc::clone(&resolved)))),
            None,
            Some(listener(Arc::clone(&changes))),
        );

        let pending = service.start_qr_login().await.unwrap();
        assert_eq!(pending.step, LoginStep::QrPending);
        assert!(changes.lock().is_empty());
        account.set_authorized(true);
        let status = service.status().await.unwrap();
        assert!(status.authorized());
        assert_eq!(*changes.lock(), vec!["changed"]);
        assert!(service.status().await.unwrap().authorized());
        assert_eq!(changes.lock().len(), 1);

        let signed_out = service.log_out().await.unwrap();
        assert_eq!(signed_out.step, LoginStep::SignedOut);
        assert_eq!(changes.lock().len(), 2);
    }

    #[tokio::test]
    async fn an_already_signed_in_session_is_not_a_change() {
        let account: Arc<dyn TelegramAccountPort> = Arc::new(StubAccount::new(true));
        let changes = Arc::new(Mutex::new(Vec::new()));
        let service = AccountService::new(
            Arc::new(move || Ok(Some(Arc::clone(&account)))),
            None,
            Some(listener(Arc::clone(&changes))),
        );
        assert!(service.status().await.unwrap().authorized());
        assert!(changes.lock().is_empty());
    }

    #[tokio::test]
    async fn without_telegram_credentials() {
        let service = AccountService::new(Arc::new(|| Ok(None)), None, None);
        assert_eq!(service.status().await.unwrap_err().code, "telegram_not_available");
        assert_eq!(service.log_out().await.unwrap_err().code, "telegram_not_available");
        assert_eq!(service.avatar_jpeg().await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_runtime_build_error_reaches_the_caller() {
        let service = AccountService::new(
            Arc::new(|| Err(DomainError::simple("telegram_session_invalid", "bad session"))),
            None,
            None,
        );
        assert_eq!(service.status().await.unwrap_err().code, "telegram_session_invalid");
        assert_eq!(
            service.avatar_jpeg().await.unwrap_err().code,
            "telegram_session_invalid"
        );
    }
}
