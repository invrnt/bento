//! A client factory that records every client it builds, so tests can assert that nothing was built (and so
//! nothing could have connected).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use parking_lot::Mutex;

use bento_adapters::security::InMemoryKeyStore;
use bento_adapters::telegram_mtproto::client::{ClientOptions, MtprotoClient};
use bento_adapters::telegram_mtproto::session::{ClientFactory, MtprotoSession};
use bento_domain::errors::DomainError;
use bento_ports::key_store::KeyStorePort;

pub fn options() -> ClientOptions {
    ClientOptions {
        api_id: 42,
        api_hash: "0123abcd".to_string(),
        device_model: "Bento (a1b2c3)".to_string(),
        system_version: "Linux 6.8".to_string(),
        app_version: "0.1.0".to_string(),
        use_ipv6: false,
    }
}

#[derive(Default)]
pub struct RecordingFactory {
    pub built: Mutex<Vec<String>>,
    pub count: AtomicUsize,
}

impl RecordingFactory {
    pub fn built_count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl ClientFactory for RecordingFactory {
    async fn create(&self, session_string: &str) -> Result<MtprotoClient, DomainError> {
        self.count.fetch_add(1, Ordering::SeqCst);
        self.built.lock().push(session_string.to_string());
        MtprotoClient::new(session_string, options())
            .map_err(|_| DomainError::telegram_account("telegram_not_authorized", "bad session", None))
    }
}

pub struct World {
    pub factory: Arc<RecordingFactory>,
    pub store: Arc<InMemoryKeyStore>,
    pub session: Arc<MtprotoSession>,
}

pub fn world() -> World {
    let factory = Arc::new(RecordingFactory::default());
    let store = Arc::new(InMemoryKeyStore::default());
    let key_store: Arc<dyn KeyStorePort> = store.clone();
    let session = Arc::new(MtprotoSession::new(factory.clone(), key_store, None, None));
    World {
        factory,
        store,
        session,
    }
}
