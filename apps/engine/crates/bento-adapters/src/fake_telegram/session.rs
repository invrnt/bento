//! Port of `bento/adapters/fake_telegram/session.py`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use serde_json::Map;

use bento_domain::errors::DomainError;
use bento_ports::key_store::{KeyStorePort, TELEGRAM_SESSION};

use super::cloud::FakeCloud;
use super::model::{account_error, domain_error, flood_wait};
use super::options::FakeTelegramOptions;

pub const SESSION_PREFIX: &[u8] = b"bento-fake-session:v1:";
const TOUCH_INTERVAL: Duration = Duration::from_secs(60);

/// The name a new authorization announces (like `Bento (ab12cd)`), computed on demand.
pub type DeviceModelProvider = Arc<dyn Fn() -> BoxFuture<'static, String> + Send + Sync>;

/// One Bento instance: its authorization id lives in the key store under `telegram.session`.
///
/// The authorization belongs to one fake account; `actor()` is that account's user id, and `call_as` runs a cloud
/// operation as that account.
///
/// With a `device_model` provider the instance announces that name (like `Bento (ab12cd)`) when it signs in,
/// exactly as the MTProto client does, instead of `options.device_model`.
pub struct FakeTelegramSession {
    pub cloud: Arc<dyn FakeCloud>,
    pub options: FakeTelegramOptions,
    key_store: Arc<dyn KeyStorePort>,
    device_model: Option<DeviceModelProvider>,
    touched_at: Mutex<Option<Instant>>,
    actors: Mutex<HashMap<String, i64>>,
}

fn guard<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn not_authorized() -> DomainError {
    account_error(
        "telegram_not_authorized",
        "This device is not signed in to Telegram",
        Map::new(),
    )
}

impl FakeTelegramSession {
    pub fn new(
        cloud: Arc<dyn FakeCloud>,
        key_store: Arc<dyn KeyStorePort>,
        options: FakeTelegramOptions,
        device_model: Option<DeviceModelProvider>,
    ) -> Self {
        Self {
            cloud,
            options,
            key_store,
            device_model,
            touched_at: Mutex::new(None),
            actors: Mutex::new(HashMap::new()),
        }
    }

    /// The options a new authorization of this instance is recorded with.
    pub async fn announced_options(&self) -> FakeTelegramOptions {
        match &self.device_model {
            None => self.options.clone(),
            Some(provider) => FakeTelegramOptions {
                device_model: provider().await,
                ..self.options.clone()
            },
        }
    }

    pub async fn authorization_id(&self) -> Result<Option<String>, DomainError> {
        let Some(raw) = self.key_store.get(TELEGRAM_SESSION).await? else {
            return Ok(None);
        };
        if !raw.starts_with(SESSION_PREFIX) {
            return Ok(None);
        }
        let authorization_id = String::from_utf8_lossy(&raw[SESSION_PREFIX.len()..]).into_owned();
        let lookup = authorization_id.clone();
        let Some(record) = self.run(move |cloud| cloud.authorization(&lookup)).await? else {
            return Ok(None);
        };
        guard(&self.actors).insert(authorization_id.clone(), record.user_id);
        Ok(Some(authorization_id))
    }

    pub async fn require(&self) -> Result<String, DomainError> {
        self.raise_injected_fault().await?;
        let authorization_id = self.authorization_id().await?.ok_or_else(not_authorized)?;
        let due = guard(&self.touched_at).is_none_or(|touched| touched.elapsed() > TOUCH_INTERVAL);
        if due {
            *guard(&self.touched_at) = Some(Instant::now());
            let touched = authorization_id.clone();
            self.run(move |cloud| cloud.touch_authorization(&touched)).await?;
        }
        Ok(authorization_id)
    }

    /// The signed-in account's user id without the checks of `require` (status screens, avatar).
    pub async fn signed_in_user(&self) -> Result<Option<i64>, DomainError> {
        let authorization_id = self.authorization_id().await?;
        Ok(authorization_id.and_then(|id| guard(&self.actors).get(&id).copied()))
    }

    /// The user id of the signed-in account (fails like `require` when signed out).
    pub async fn actor(&self) -> Result<i64, DomainError> {
        let authorization_id = self.require().await?;
        if let Some(cached) = guard(&self.actors).get(&authorization_id).copied() {
            return Ok(cached);
        }
        let lookup = authorization_id.clone();
        let record = self
            .run(move |cloud| cloud.authorization(&lookup))
            .await?
            .ok_or_else(not_authorized)?;
        guard(&self.actors).insert(authorization_id, record.user_id);
        Ok(record.user_id)
    }

    async fn raise_injected_fault(&self) -> Result<(), DomainError> {
        let Some((kind, remaining)) = self.run(|cloud| cloud.active_fault()).await? else {
            return Ok(());
        };
        if kind == "flood_wait" {
            return Err(flood_wait((remaining.ceil() as i64).max(1)));
        }
        Err(account_error(
            "telegram_network",
            "Telegram could not be reached",
            Map::new(),
        ))
    }

    pub async fn store(&self, authorization_id: &str) -> Result<(), DomainError> {
        let mut value = SESSION_PREFIX.to_vec();
        value.extend_from_slice(authorization_id.as_bytes());
        self.key_store.put(TELEGRAM_SESSION, &value).await
    }

    pub async fn clear(&self) -> Result<(), DomainError> {
        self.key_store.delete(TELEGRAM_SESSION).await
    }

    /// Filesystem (or remote HTTP) work happens off the async runtime.
    pub async fn run<T, F>(&self, function: F) -> Result<T, DomainError>
    where
        T: Send + 'static,
        F: FnOnce(&dyn FakeCloud) -> Result<T, DomainError> + Send + 'static,
    {
        let cloud = Arc::clone(&self.cloud);
        tokio::task::spawn_blocking(move || function(cloud.as_ref()))
            .await
            .map_err(|error| {
                domain_error(
                    "fake_server_error",
                    &format!("fake cloud task failed: {error}"),
                    Map::new(),
                )
            })?
    }

    pub async fn call<T, F>(&self, function: F) -> Result<T, DomainError>
    where
        T: Send + 'static,
        F: FnOnce(&dyn FakeCloud) -> Result<T, DomainError> + Send + 'static,
    {
        self.require().await?;
        self.run(function).await
    }

    /// `call`, acting as the signed-in account (the `actor` argument of the cloud operations).
    pub async fn call_as<T, F>(&self, function: F) -> Result<T, DomainError>
    where
        T: Send + 'static,
        F: FnOnce(&dyn FakeCloud, i64) -> Result<T, DomainError> + Send + 'static,
    {
        let actor = self.actor().await?;
        self.run(move |cloud| function(cloud, actor)).await
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use async_trait::async_trait;

    /// `MemoryKeyStore` of the Python test support.
    #[derive(Default)]
    pub struct MemoryKeyStore {
        pub values: Mutex<HashMap<String, Vec<u8>>>,
    }

    #[async_trait]
    impl KeyStorePort for MemoryKeyStore {
        async fn get(&self, name: &str) -> Result<Option<Vec<u8>>, DomainError> {
            Ok(guard(&self.values).get(name).cloned())
        }
        async fn put(&self, name: &str, value: &[u8]) -> Result<(), DomainError> {
            guard(&self.values).insert(name.to_owned(), value.to_vec());
            Ok(())
        }
        async fn delete(&self, name: &str) -> Result<(), DomainError> {
            guard(&self.values).remove(name);
            Ok(())
        }
    }

    #[tokio::test]
    async fn sessions_from_other_backends_are_ignored_and_faults_fail_calls() {
        let directory = tempfile::tempdir().unwrap();
        let cloud: Arc<dyn FakeCloud> = Arc::new(super::super::cloud::FakeTelegramCloud::new(directory.path()));
        let key_store = Arc::new(MemoryKeyStore::default());
        key_store.put(TELEGRAM_SESSION, b"telethon-session").await.unwrap();
        let session = FakeTelegramSession::new(
            Arc::clone(&cloud),
            key_store.clone(),
            FakeTelegramOptions::default(),
            None,
        );
        assert_eq!(session.authorization_id().await.unwrap(), None);
        assert_eq!(session.require().await.unwrap_err().code, "telegram_not_authorized");
        let options = FakeTelegramOptions::default();
        let created = session
            .run(move |cloud| cloud.create_authorization(&options, None))
            .await
            .unwrap();
        session.store(&created.id).await.unwrap();
        assert_eq!(session.actor().await.unwrap(), super::super::people::DEFAULT_USER_ID);
        session
            .run(|cloud| cloud.inject_fault("flood_wait", 30.0))
            .await
            .unwrap();
        let error = session.require().await.unwrap_err();
        assert_eq!(error.code, "telegram_flood_wait");
        session.run(|cloud| cloud.inject_fault("network", 30.0)).await.unwrap();
        assert_eq!(session.require().await.unwrap_err().code, "telegram_network");
        session.run(|cloud| cloud.clear_fault()).await.unwrap();
        session.clear().await.unwrap();
        assert_eq!(session.signed_in_user().await.unwrap(), None);
    }
}
