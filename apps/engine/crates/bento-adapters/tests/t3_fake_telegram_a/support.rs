use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use bento_adapters::fake_telegram::cloud::{Clock, FakeCloud};
use bento_adapters::fake_telegram::{
    FAKE_LOGIN_CODE, FakeRemotePartStore, FakeTelegramAccount, FakeTelegramChats, FakeTelegramCloud,
    FakeTelegramOptions, FakeTelegramSession, FakeVaultTransport, SEEDED_PEOPLE,
};
use bento_domain::errors::DomainError;
use bento_ports::key_store::KeyStorePort;

#[derive(Default)]
pub struct MemoryKeyStore {
    pub values: Mutex<HashMap<String, Vec<u8>>>,
}

impl MemoryKeyStore {
    pub fn value(&self, name: &str) -> Option<Vec<u8>> {
        self.values.lock().unwrap().get(name).cloned()
    }
}

#[async_trait]
impl KeyStorePort for MemoryKeyStore {
    async fn get(&self, name: &str) -> Result<Option<Vec<u8>>, DomainError> {
        Ok(self.values.lock().unwrap().get(name).cloned())
    }
    async fn put(&self, name: &str, value: &[u8]) -> Result<(), DomainError> {
        self.values.lock().unwrap().insert(name.to_owned(), value.to_vec());
        Ok(())
    }
    async fn delete(&self, name: &str) -> Result<(), DomainError> {
        self.values.lock().unwrap().remove(name);
        Ok(())
    }
}

/// A clock tests move by hand; starts at the current time.
#[derive(Clone)]
pub struct ManualClock(Arc<AtomicU64>);

impl ManualClock {
    pub fn new() -> Self {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64();
        Self(Arc::new(AtomicU64::new(now.to_bits())))
    }
    pub fn current(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::SeqCst))
    }
    pub fn advance(&self, seconds: f64) {
        self.0.store((self.current() + seconds).to_bits(), Ordering::SeqCst);
    }
    pub fn clock(&self) -> Clock {
        let inner = self.clone();
        Arc::new(move || inner.current())
    }
}

/// One simulated Bento instance: its own key store and session over a shared cloud directory.
pub struct Device {
    pub key_store: Arc<MemoryKeyStore>,
    pub account: FakeTelegramAccount,
    pub transport: FakeVaultTransport,
    pub parts: FakeRemotePartStore,
    pub chats: FakeTelegramChats,
}

pub fn cloud(directory: &Path, clock: Option<&ManualClock>) -> FakeTelegramCloud {
    match clock {
        Some(clock) => FakeTelegramCloud::with_clock(directory, clock.clock()),
        None => FakeTelegramCloud::new(directory),
    }
}

pub fn make_device(
    directory: &Path,
    clock: Option<&ManualClock>,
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
    let shared: Arc<dyn FakeCloud> = Arc::new(cloud(directory, clock));
    let key_store = Arc::new(MemoryKeyStore::default());
    let session = Arc::new(FakeTelegramSession::new(shared, key_store.clone(), options, None));
    Device {
        key_store,
        account: FakeTelegramAccount::new(session.clone()),
        transport: FakeVaultTransport::new(session.clone()),
        parts: FakeRemotePartStore::new(session.clone()),
        chats: FakeTelegramChats::new(session),
    }
}

/// The phone number of a seeded person.
#[allow(dead_code)]
pub fn phone_of(person: &str) -> String {
    SEEDED_PEOPLE
        .iter()
        .find(|seeded| seeded.short == person)
        .unwrap()
        .phone
        .clone()
}

/// Phone login with code `12345`; the default number is Ana's.
pub async fn sign_in(device: &Device) {
    device.account.start_phone_login("+57 300 000 0001").await.unwrap();
    let status = device.account.submit_code(FAKE_LOGIN_CODE).await.unwrap();
    assert!(status.authorized());
}
