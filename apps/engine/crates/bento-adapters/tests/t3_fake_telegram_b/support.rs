//! Shared fake Telegram test support (only what this binary needs).
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::Value;

use bento_adapters::fake_telegram::cloud::Clock;
use bento_adapters::fake_telegram::{
    DocumentUpload, FAKE_LOGIN_CODE, FakeCloud, FakeRemotePartStore, FakeTelegramAccount, FakeTelegramChats,
    FakeTelegramCloud, FakeTelegramOptions, FakeTelegramSession, FakeVaultTransport, PostMessageOptions,
};
use bento_domain::errors::DomainError;
use bento_ports::key_store::KeyStorePort;

pub const ANA: i64 = 777000001;
pub const CARLOS: i64 = 777000002;
pub const BETO: i64 = 777000003;
pub const DANI: i64 = 777000004;
pub const FAMILY_GROUP: i64 = -400000001;
pub const START: f64 = 1_790_000_000.0;

pub fn phone(user_id: i64) -> &'static str {
    match user_id {
        ANA => "+57 300 000 0001",
        CARLOS => "+57 300 000 0002",
        BETO => "+57 300 000 0003",
        DANI => "+57 300 000 0004",
        _ => panic!("no seeded phone for {user_id}"),
    }
}

/// A clock tests move by hand.
#[derive(Clone)]
pub struct ManualClock(Arc<AtomicU64>);

impl ManualClock {
    pub fn new(start: f64) -> Self {
        Self(Arc::new(AtomicU64::new(start.to_bits())))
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

pub fn reason(error: &DomainError) -> Option<&str> {
    error.details.get("reason").and_then(Value::as_str)
}

/// `raises_reason`: a `storage_unavailable` error whose `reason` is the RPC error name.
pub fn expect_reason<T: std::fmt::Debug>(result: Result<T, DomainError>, code: &str) {
    let error = result.unwrap_err();
    assert_eq!(error.code, "storage_unavailable", "{error:?}");
    assert_eq!(reason(&error), Some(code), "{error:?}");
}

pub fn expect_code<T: std::fmt::Debug>(result: Result<T, DomainError>, code: &str) {
    let error = result.unwrap_err();
    assert_eq!(error.code, code, "{error:?}");
}

pub fn text(value: &str) -> PostMessageOptions {
    PostMessageOptions {
        text: Some(value.to_owned()),
        ..PostMessageOptions::default()
    }
}

pub fn note(name: &str) -> PostMessageOptions {
    PostMessageOptions {
        document: Some(DocumentUpload::from_bytes(b"contenido cifrado".to_vec(), name)),
        ..PostMessageOptions::default()
    }
}

pub fn dialog_ids(cloud: &FakeTelegramCloud, actor: i64) -> HashSet<i64> {
    cloud
        .dialogs(Some(actor))
        .unwrap()
        .into_iter()
        .map(|chat| chat.id)
        .collect()
}

#[derive(Default)]
pub struct MemoryKeyStore {
    pub values: Mutex<HashMap<String, Vec<u8>>>,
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

/// One Bento instance on the fake backend (`create_fake_telegram_runtime`).
pub struct Device {
    pub session: Arc<FakeTelegramSession>,
    pub account: FakeTelegramAccount,
    pub chats: FakeTelegramChats,
    pub transport: FakeVaultTransport,
    pub parts: FakeRemotePartStore,
    pub key_store: Arc<MemoryKeyStore>,
}

pub fn device_with(
    directory: &Path,
    key_store: Arc<MemoryKeyStore>,
    options: FakeTelegramOptions,
    clock: Option<Clock>,
) -> Device {
    let cloud: Arc<dyn FakeCloud> = match clock {
        Some(clock) => Arc::new(FakeTelegramCloud::with_clock(directory, clock)),
        None => Arc::new(FakeTelegramCloud::new(directory)),
    };
    let session = Arc::new(FakeTelegramSession::new(cloud, key_store.clone(), options, None));
    Device {
        account: FakeTelegramAccount::new(Arc::clone(&session)),
        chats: FakeTelegramChats::new(Arc::clone(&session)),
        transport: FakeVaultTransport::new(Arc::clone(&session)),
        parts: FakeRemotePartStore::new(Arc::clone(&session)),
        session,
        key_store,
    }
}

pub fn test_options(name: &str, account: &str) -> FakeTelegramOptions {
    FakeTelegramOptions {
        device_model: name.to_owned(),
        platform: "linux".to_owned(),
        app_name: "Bento test".to_owned(),
        account: account.to_owned(),
        ..FakeTelegramOptions::default()
    }
}

/// A device of one fake account.
pub fn account_device(directory: &Path, name: &str, account: &str) -> Device {
    account_device_with(directory, name, account, |_| {})
}

pub fn account_device_with(
    directory: &Path,
    name: &str,
    account: &str,
    configure: impl FnOnce(&mut FakeTelegramOptions),
) -> Device {
    let mut options = test_options(name, account);
    configure(&mut options);
    device_with(directory, Arc::new(MemoryKeyStore::default()), options, None)
}

/// Phone login with code `12345`; the default number is Ana's.
pub async fn sign_in(device: &Device) {
    sign_in_as(device, ANA).await;
}

pub async fn sign_in_as(device: &Device, user_id: i64) {
    device.account.start_phone_login(phone(user_id)).await.unwrap();
    let status = device.account.submit_code(FAKE_LOGIN_CODE).await.unwrap();
    assert!(status.authorized());
    assert_eq!(status.account.unwrap().user_id, user_id);
}
