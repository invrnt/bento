//! Process-wide selection of the Telegram implementation for the configured storage backend.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bento_adapters::fake_telegram::account::FakeTelegramAccount;
use bento_adapters::fake_telegram::chats::FakeTelegramChats;
use bento_adapters::fake_telegram::cloud::{Clock, FakeCloud, FakeTelegramCloud};
use bento_adapters::fake_telegram::options::FakeTelegramOptions;
use bento_adapters::fake_telegram::parts::FakeRemotePartStore;
use bento_adapters::fake_telegram::remote::RemoteFakeTelegramCloud;
use bento_adapters::fake_telegram::session::{DeviceModelProvider, FakeTelegramSession};
use bento_adapters::fake_telegram::spaces::FakeSpaceTransport;
use bento_adapters::fake_telegram::transport::FakeVaultTransport;
use bento_adapters::security::vault_crypto::VaultCrypto;
use bento_application::devices::telegram_device_model;
use bento_application::vault::DeviceIdentityStore;
use bento_domain::errors::DomainError;
use bento_ports::key_store::KeyStorePort;
use bento_ports::spaces::SpaceTransportPort;
use bento_ports::telegram::{RemotePartStorePort, TelegramAccountPort, TelegramChatsPort, VaultTransportPort};
use futures::future::BoxFuture;
use once_cell::sync::Lazy;
use parking_lot::Mutex;

use crate::settings::{Settings, fake_telegram_directory};

pub const MTPROTO_RUNTIME_MODULE: &str = "bento.infrastructure.mtproto.runtime";

#[derive(Clone)]
pub struct TelegramRuntime {
    pub account: Arc<dyn TelegramAccountPort>,
    pub transport: Arc<dyn VaultTransportPort>,
    pub parts: Arc<dyn RemotePartStorePort>,
    pub chats: Arc<dyn TelegramChatsPort>,
    /// Channels, members and invitation links of shared spaces.
    pub spaces: Arc<dyn SpaceTransportPort>,
}

type CacheKey = Vec<String>;

/// One runtime per backend key. Grammers clients run on any tokio runtime
/// of the process, so one cache serves all.
/// Keyed per data directory too, so several apps of one process (in-process HTTP tests pairing two devices on one
/// fake cloud) each keep their own runtime and key store; a real process serves one data directory.
static CACHED: Lazy<Mutex<HashMap<CacheKey, TelegramRuntime>>> = Lazy::new(|| Mutex::new(HashMap::new()));

/// `None` for local storage. Cached per process: the first key store wins until `reset_telegram_runtime()`.
pub fn get_telegram_runtime(
    settings: &Settings,
    key_store: Arc<dyn KeyStorePort>,
) -> Result<Option<TelegramRuntime>, DomainError> {
    if settings.storage_backend == "local" {
        return Ok(None);
    }
    let key = cache_key(settings);
    let mut cached = CACHED.lock();
    if let Some(runtime) = cached.get(&key) {
        return Ok(Some(runtime.clone()));
    }
    let runtime = create_runtime(settings, key_store)?;
    cached.insert(key, runtime.clone());
    Ok(Some(runtime))
}

/// Forget the cached runtimes (tests, account reloads, settings changes).
pub fn reset_telegram_runtime() {
    CACHED.lock().clear();
}

#[derive(Clone, Default)]
pub struct FakeTelegramRuntimeOptions {
    pub options: Option<FakeTelegramOptions>,
    pub environ: Option<HashMap<String, String>>,
    pub clock: Option<Clock>,
    /// Makes the instance announce that name at sign-in (as MTProto does with `Bento (<suffix>)`).
    pub device_model: Option<DeviceModelProvider>,
    /// A `RemoteFakeTelegramCloud` (or any cloud) replacing the directory.
    pub remote_cloud: Option<Arc<dyn FakeCloud>>,
}

/// An uncached fake runtime; call twice with different key stores to simulate two devices in one process.
pub fn create_fake_telegram_runtime(
    directory: impl AsRef<Path>,
    key_store: Arc<dyn KeyStorePort>,
    options: FakeTelegramRuntimeOptions,
) -> TelegramRuntime {
    let resolved = options.options.unwrap_or_else(|| match &options.environ {
        Some(environ) => FakeTelegramOptions::from_environ(environ),
        None => FakeTelegramOptions::from_process_env(),
    });
    let cloud: Arc<dyn FakeCloud> = match options.remote_cloud {
        Some(cloud) => cloud,
        None => match options.clock {
            Some(clock) => Arc::new(FakeTelegramCloud::with_clock(directory.as_ref(), clock)),
            None => Arc::new(FakeTelegramCloud::new(directory.as_ref())),
        },
    };
    let session = Arc::new(FakeTelegramSession::new(
        cloud,
        key_store,
        resolved,
        options.device_model,
    ));
    TelegramRuntime {
        account: Arc::new(FakeTelegramAccount::new(session.clone())),
        transport: Arc::new(FakeVaultTransport::new(session.clone())),
        parts: Arc::new(FakeRemotePartStore::new(session.clone())),
        chats: Arc::new(FakeTelegramChats::new(session.clone())),
        spaces: Arc::new(FakeSpaceTransport::new(session)),
    }
}

/// Approve every pending QR login of the configured fake cloud (blocking; dev route and tests).
pub fn approve_fake_telegram_logins(settings: &Settings) -> Result<i64, DomainError> {
    fake_telegram_cloud(settings)?.approve_pending_logins()
}

/// The configured fake cloud: `fake-telegram-serve` at `fake_telegram_url`, else the shared directory.
///
/// Fails only when the HTTP client for a remote cloud cannot be built.
pub fn fake_telegram_cloud(settings: &Settings) -> Result<Arc<dyn FakeCloud>, DomainError> {
    let url = settings.fake_telegram_url.trim();
    if !url.is_empty() {
        let cache_dir = PathBuf::from(&settings.data_dir)
            .join("cache")
            .join("fake-telegram-remote");
        return Ok(Arc::new(RemoteFakeTelegramCloud::new(url, cache_dir)?));
    }
    Ok(Arc::new(FakeTelegramCloud::new(fake_telegram_directory(settings))))
}

fn create_runtime(settings: &Settings, key_store: Arc<dyn KeyStorePort>) -> Result<TelegramRuntime, DomainError> {
    if settings.storage_backend == "fake" {
        let mut options = FakeTelegramOptions::from_process_env();
        options.app_name = format!("{} {}", settings.app_name, settings.app_version);
        let remote = if settings.fake_telegram_url.trim().is_empty() {
            None
        } else {
            Some(fake_telegram_cloud(settings)?)
        };
        return Ok(create_fake_telegram_runtime(
            fake_telegram_directory(settings),
            key_store.clone(),
            FakeTelegramRuntimeOptions {
                options: Some(options),
                device_model: Some(bento_device_model(key_store)),
                remote_cloud: remote,
                ..Default::default()
            },
        ));
    }
    // MTProto is always linked; the factory returns `telegram_not_available` when the build has no Telegram application
    // credentials.
    crate::mtproto::runtime::create_mtproto_runtime(settings, key_store)
}

/// `Bento (<last 6 chars of device_id>)` for this device, creating its identity on first use.
pub fn bento_device_model(key_store: Arc<dyn KeyStorePort>) -> DeviceModelProvider {
    let identities = Arc::new(DeviceIdentityStore::new(key_store, Arc::new(VaultCrypto::default())));
    Arc::new(move || {
        let identities = identities.clone();
        Box::pin(async move {
            match identities.get().await {
                Ok(identity) => telegram_device_model(&identity.device_id),
                // The provider cannot fail; an unreadable identity announces the plain product name.
                Err(_) => "Bento".to_string(),
            }
        }) as BoxFuture<'static, String>
    })
}

/// Canonical form of `path`, stable whether or not it exists yet: the nearest existing ancestor is canonicalized and the
/// missing tail appended (macOS temp dirs sit behind the `/var` -> `/private/var` symlink).
fn resolved(path: &Path) -> String {
    let mut tail = Vec::new();
    let mut current = path;
    let base = loop {
        if let Ok(canonical) = current.canonicalize() {
            break canonical;
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_owned());
                current = parent;
            }
            _ => break path.to_path_buf(),
        }
    };
    let full = if base == path {
        base
    } else {
        tail.iter().rev().fold(base, |acc, name| acc.join(name))
    };
    full.to_string_lossy().into_owned()
}

fn cache_key(settings: &Settings) -> CacheKey {
    if settings.storage_backend == "fake" {
        let url = settings.fake_telegram_url.trim();
        if !url.is_empty() {
            return vec![
                "fake-remote".to_string(),
                url.to_string(),
                resolved(Path::new(&settings.data_dir)),
            ];
        }
        return vec![
            "fake".to_string(),
            resolved(&fake_telegram_directory(settings)),
            resolved(Path::new(&settings.data_dir)),
        ];
    }
    vec![
        settings.storage_backend.clone(),
        resolved(Path::new(&settings.data_dir)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn resolved_path_is_stable_before_and_after_the_directory_exists() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let missing = link.join("cloud").join("fake-telegram");
        let before = resolved(&missing);
        std::fs::create_dir_all(&missing).unwrap();
        assert_eq!(before, resolved(&missing));
        assert!(before.starts_with(&*real.canonicalize().unwrap().to_string_lossy()));
    }

    struct EmptyKeyStore;

    #[async_trait::async_trait]
    impl KeyStorePort for EmptyKeyStore {
        async fn get(&self, _name: &str) -> Result<Option<Vec<u8>>, DomainError> {
            Ok(None)
        }

        async fn put(&self, _name: &str, _value: &[u8]) -> Result<(), DomainError> {
            Ok(())
        }

        async fn delete(&self, _name: &str) -> Result<(), DomainError> {
            Ok(())
        }
    }

    #[test]
    fn local_storage_has_no_telegram_runtime_and_keys_follow_the_backend() {
        let dir = tempfile::tempdir().expect("tempdir");
        let local = Settings {
            storage_backend: "local".to_string(),
            data_dir: dir.path().display().to_string(),
            ..Settings::default()
        };
        let store: Arc<dyn KeyStorePort> = Arc::new(EmptyKeyStore);
        assert!(get_telegram_runtime(&local, store).expect("runtime").is_none());

        let fake = Settings {
            storage_backend: "fake".to_string(),
            ..local.clone()
        };
        assert_eq!(cache_key(&fake)[0], "fake");
        let remote = Settings {
            fake_telegram_url: "http://127.0.0.1:9/".to_string(),
            ..fake.clone()
        };
        assert_eq!(cache_key(&remote)[0], "fake-remote");
        let telegram = Settings {
            storage_backend: "telegram".to_string(),
            ..local
        };
        assert_eq!(cache_key(&telegram)[0], "telegram");
    }
}
