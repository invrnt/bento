//! `create_mtproto_runtime`: the Telegram ports of this process on the real Telegram (MTProto via grammers).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Instant;

use chrono::{SecondsFormat, Utc};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use tokio::sync::OnceCell;

use bento_adapters::db::clock::SystemClock;
use bento_adapters::security::VaultCrypto;
use bento_adapters::storage::telegram_vault_blob_store::{
    FastLanePartDownloader, PartBatchUploader, PartLocator, PartSliceUploader, PartStoreCapabilities,
};
use bento_adapters::sync::store::SQLiteSyncStateStore;
use bento_adapters::telegram_mtproto::account::MtprotoTelegramAccount;
use bento_adapters::telegram_mtproto::chats::MtprotoTelegramChats;
use bento_adapters::telegram_mtproto::parts::MtprotoRemotePartStore;
use bento_adapters::telegram_mtproto::session::{
    ANDROID_UPLOAD_CONNECTIONS, CallPolicy, MtprotoSession, TransferLimiter, UPLOAD_CONNECTIONS, UPLOAD_POOL_IDLE,
};
use bento_adapters::telegram_mtproto::spaces::MtprotoSpaceTransport;
use bento_adapters::telegram_mtproto::transport::MtprotoVaultTransport;
use bento_application::devices::telegram_device_model;
use bento_application::vault::DeviceIdentityStore;
use bento_domain::account::{FLOOD_WAIT_REQUEST_KEY, FLOOD_WAIT_UNTIL_KEY};
use bento_domain::errors::DomainError;
use bento_domain::settings::SettingSource;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_ports::key_store::KeyStorePort;
use bento_ports::telegram::{RemotePartStorePort, TelegramAccountPort};

use super::client::{IdentityProvider, MtprotoClientFactory};
use super::config::{ClientIdentity, load_credentials, system_version};
use super::flood::{FloodWaitOptions, FloodWaitPolicy, LongWaitRecorder};
use super::transfer::{LimitKbps, TokenBucket, TransferLimits};
use crate::runtime::TelegramRuntime;
use crate::settings::{Settings, settings_database_path};

pub const BANDWIDTH_KEY: &str = "backup_bandwidth_limit_kbps";
pub const LIVE_SETTING_TTL_SECONDS: f64 = 5.0;

/// MTProto runtimes created by this process, by the address of their account and part store (`Arc` data
/// pointers): the ports are trait objects, so this is how `reload_telegram_session` finds the session and the blob
/// store finds the part store's optional capabilities.
struct Registered {
    account: usize,
    parts: usize,
    session: Weak<MtprotoSession>,
    store: Weak<MtprotoRemotePartStore>,
}

static REGISTERED: Lazy<Mutex<Vec<Registered>>> = Lazy::new(|| Mutex::new(Vec::new()));

fn address<T: ?Sized>(value: &Arc<T>) -> usize {
    Arc::as_ptr(value) as *const () as usize
}

/// `telegram_not_available` when the build has no Telegram application credentials. Nothing touches the key
/// store, the database or the network before the first call.
pub fn create_mtproto_runtime(
    settings: &Settings,
    key_store: Arc<dyn KeyStorePort>,
) -> Result<TelegramRuntime, DomainError> {
    let credentials = load_credentials(settings)?;
    let identities = Arc::new(DeviceIdentityStore::new(
        Arc::clone(&key_store),
        Arc::new(VaultCrypto::default()),
    ));
    let app_version = settings.app_version.clone();
    let identity: IdentityProvider = Arc::new(move || {
        let (identities, app_version) = (Arc::clone(&identities), app_version.clone());
        Box::pin(async move {
            let device = identities.get().await?;
            Ok(ClientIdentity {
                device_model: telegram_device_model(&device.device_id),
                system_version: system_version(),
                app_version,
            })
        })
    });

    let policy: Arc<dyn CallPolicy> = Arc::new(FloodWaitPolicy::new(FloodWaitOptions {
        on_long_wait: Some(long_wait_recorder(settings.clone())),
        ..FloodWaitOptions::default()
    }));
    let transfers: Arc<dyn TransferLimiter> = Arc::new(TransferLimits::new(
        settings.telegram_parallel_transfers,
        Some(TokenBucket::new(live_bandwidth_limit(
            settings,
            LIVE_SETTING_TTL_SECONDS,
        ))),
    ));
    let upload_connections = if bento_domain::settings_registry::is_phone(&settings.platform) {
        ANDROID_UPLOAD_CONNECTIONS
    } else {
        UPLOAD_CONNECTIONS
    };
    let session = Arc::new(
        MtprotoSession::new(
            Arc::new(MtprotoClientFactory::new(credentials, identity)),
            key_store,
            Some(policy),
            Some(transfers),
        )
        .with_upload_connections(upload_connections, UPLOAD_POOL_IDLE),
    );
    let store = Arc::new(MtprotoRemotePartStore::new(Arc::clone(&session)));
    let account: Arc<dyn TelegramAccountPort> = Arc::new(MtprotoTelegramAccount::new(Arc::clone(&session)));
    let parts: Arc<dyn RemotePartStorePort> = store.clone();
    {
        let mut registered = REGISTERED.lock();
        registered.retain(|entry| entry.session.strong_count() > 0);
        registered.push(Registered {
            account: address(&account),
            parts: address(&parts),
            session: Arc::downgrade(&session),
            store: Arc::downgrade(&store),
        });
    }
    Ok(TelegramRuntime {
        account,
        transport: Arc::new(MtprotoVaultTransport::new(Arc::clone(&session))),
        parts,
        chats: Arc::new(MtprotoTelegramChats::new(Arc::clone(&session))),
        spaces: Arc::new(MtprotoSpaceTransport::new(session)),
    })
}

/// Record a long flood wait in `sync_state` so status can say "Telegram pidió esperar N min" (the database is
/// opened on the first long wait).
fn long_wait_recorder(settings: Settings) -> LongWaitRecorder {
    let state: Arc<OnceCell<SQLiteSyncStateStore>> = Arc::new(OnceCell::new());
    let settings = Arc::new(settings);
    Arc::new(move |seconds, request| {
        let (state, settings) = (Arc::clone(&state), Arc::clone(&settings));
        Box::pin(async move {
            let store = state
                .get_or_try_init(|| async {
                    let database = crate::db::engine::create_app_session_factory(&settings)?;
                    Ok::<_, DomainError>(SQLiteSyncStateStore::for_space(database, PERSONAL_SPACE_ID))
                })
                .await?;
            let clock = SystemClock;
            let until = clock.now() + chrono::Duration::seconds(seconds);
            store.set_value(FLOOD_WAIT_UNTIL_KEY, &isoformat(until)).await?;
            // Which request Telegram throttled, for diagnostics (a TL type name, no payload).
            let detail = format!(
                "{} {seconds}s {}",
                request.as_deref().unwrap_or("unknown"),
                isoformat(clock.now())
            );
            store.set_value(FLOOD_WAIT_REQUEST_KEY, &detail).await
        })
    })
}

/// ISO-8601 of a UTC instant (`2026-12-08T10:00:00.123456+00:00`).
fn isoformat(value: chrono::DateTime<Utc>) -> String {
    let format = if value.timestamp_subsec_micros() == 0 {
        SecondsFormat::Secs
    } else {
        SecondsFormat::Micros
    };
    value.to_rfc3339_opts(format, false)
}

/// Disconnect the MTProto client so the next call uses the session stored now (`account_reload`).
pub async fn reload_telegram_session(runtime: &TelegramRuntime) -> Result<(), DomainError> {
    let account = address(&runtime.account);
    let session = REGISTERED
        .lock()
        .iter()
        .find(|entry| entry.account == account)
        .and_then(|entry| entry.session.upgrade());
    if let Some(session) = session {
        session.reload().await;
    }
    Ok(())
}

/// The optional capabilities (albums, lost-send lookup, thumbnail fast lane) of a runtime's part store; none for
/// part stores this module did not create (the fake cloud).
pub fn part_store_capabilities(parts: &Arc<dyn RemotePartStorePort>) -> PartStoreCapabilities {
    let address = address(parts);
    let store = REGISTERED
        .lock()
        .iter()
        .find(|entry| entry.parts == address)
        .and_then(|entry| entry.store.upgrade());
    match store {
        Some(store) => PartStoreCapabilities {
            batch: Some(store.clone() as Arc<dyn PartBatchUploader>),
            locator: Some(store.clone() as Arc<dyn PartLocator>),
            fast_lane: Some(store.clone() as Arc<dyn FastLanePartDownloader>),
            slice: Some(store as Arc<dyn PartSliceUploader>),
        },
        None => PartStoreCapabilities::default(),
    }
}

/// `backup_bandwidth_limit_kbps` as saved now (environment/policy values are fixed for the process).
pub fn live_bandwidth_limit(settings: &Settings, ttl_seconds: f64) -> LimitKbps {
    let default = settings.backup_bandwidth_limit_kbps;
    let fixed = settings
        .effective_snapshot()
        .and_then(|snapshot| snapshot.values.get(BANDWIDTH_KEY))
        .is_some_and(|effective| matches!(effective.source, SettingSource::Environment | SettingSource::Policy));
    if fixed {
        return Arc::new(move || default);
    }
    let path = settings_database_path(settings);
    let cached: Mutex<(i64, Option<Instant>)> = Mutex::new((default, None));
    Arc::new(move || {
        let mut cached = cached.lock();
        let stale = cached.1.is_none_or(|read| read.elapsed().as_secs_f64() >= ttl_seconds);
        if stale {
            cached.1 = Some(Instant::now());
            cached.0 = saved_int(&path, BANDWIDTH_KEY, default);
        }
        cached.0
    })
}

fn saved_int(path: &Path, key: &str, default: i64) -> i64 {
    if !path.is_file() {
        return default;
    }
    let row: Option<String> = match read_setting(path, key) {
        Ok(row) => row,
        Err(_) => return default,
    };
    let Some(raw) = row else { return default };
    let parsed = match serde_json::from_str::<serde_json::Value>(&raw) {
        Ok(serde_json::Value::Number(number)) => number.as_i64().or_else(|| {
            number
                .as_f64()
                .filter(|value| value.is_finite())
                .map(|value| value as i64)
        }),
        Ok(serde_json::Value::Bool(value)) => Some(i64::from(value)),
        Ok(serde_json::Value::String(text)) => text.trim().parse::<i64>().ok(),
        _ => None,
    };
    parsed.map_or(default, |value| value.max(0))
}

fn read_setting(path: &Path, key: &str) -> rusqlite::Result<Option<String>> {
    let connection = Connection::open_with_flags(
        PathBuf::from(path),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection
        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0))
        .optional()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bandwidth_limit_is_read_live_from_saved_settings() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings {
            data_dir: dir.path().display().to_string(),
            backup_bandwidth_limit_kbps: 0,
            ..Settings::default()
        };
        let read = live_bandwidth_limit(&settings, 0.0);
        assert_eq!(read(), 0);
        std::fs::create_dir(dir.path().join("db")).unwrap();
        let connection = Connection::open(dir.path().join("db").join("bento.sqlite3")).unwrap();
        connection
            .execute(
                "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT, updated_at TEXT)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO settings VALUES (?1, ?2, '')",
                ["backup_bandwidth_limit_kbps", "512"],
            )
            .unwrap();
        drop(connection);

        assert_eq!(read(), 512);
    }

    #[test]
    fn saved_values_decode_as_ints_of_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT)", [])
            .unwrap();
        for (key, value) in [("a", "-5"), ("b", "\"64\""), ("c", "null"), ("d", "2.9")] {
            connection
                .execute("INSERT INTO settings VALUES (?1, ?2)", [key, value])
                .unwrap();
        }
        drop(connection);
        assert_eq!(saved_int(&path, "a", 7), 0);
        assert_eq!(saved_int(&path, "b", 7), 64);
        assert_eq!(saved_int(&path, "c", 7), 7);
        assert_eq!(saved_int(&path, "d", 7), 2);
        assert_eq!(saved_int(&path, "missing", 7), 7);
        assert_eq!(saved_int(&dir.path().join("absent.sqlite3"), "a", 7), 7);
    }

    #[test]
    fn utc_isoformat_keeps_the_utc_offset() {
        let value = chrono::DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap();
        assert_eq!(isoformat(value), "2023-11-14T22:13:20+00:00");
        let value = chrono::DateTime::<Utc>::from_timestamp(1_700_000_000, 123_456_000).unwrap();
        assert_eq!(isoformat(value), "2023-11-14T22:13:20.123456+00:00");
    }

    #[tokio::test]
    async fn mtproto_runtime_needs_credentials_and_connects_lazily() {
        use bento_adapters::security::InMemoryKeyStore;

        let dir = tempfile::tempdir().unwrap();
        let store: Arc<dyn KeyStorePort> = Arc::new(InMemoryKeyStore::default());
        let base = Settings {
            data_dir: dir.path().display().to_string(),
            storage_backend: "telegram".to_string(),
            ..Settings::default()
        };
        let error = create_mtproto_runtime(&base, Arc::clone(&store)).err().unwrap();
        assert_eq!(error.code, "telegram_not_available");

        let configured = Settings {
            telegram_api_id: Some("1".to_string()),
            telegram_api_hash: Some("h".to_string()),
            ..base
        };
        let runtime = create_mtproto_runtime(&configured, Arc::clone(&store)).unwrap();
        assert!(part_store_capabilities(&runtime.parts).batch.is_some());
        assert!(store.get("device.identity").await.unwrap().is_none()); // nothing happens before the first call
        reload_telegram_session(&runtime).await.unwrap();
    }
}
