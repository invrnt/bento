//! Composition of shared spaces (`docs/architecture/shared-spaces.md`): the one wiring used by the process
//! ([`get_shared_spaces`]) and by tests that run whole engines ([`compose_spaces`]).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{Map, Value};
use tokio::sync::Notify;

use bento_adapters::db::clock::SystemClock;
use bento_adapters::db::engine::Database;
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_adapters::repositories::space_social::SQLiteSpaceSocial;
use bento_adapters::security::space_crypto::SpaceCrypto;
use bento_adapters::spaces::{SQLiteSpaceCleanup, SQLiteSpaceInvites, SQLiteSpaceNews, SQLiteSpaceRepository};
use bento_adapters::sync::{SQLiteSyncAdapters, SQLiteSyncAdaptersOptions};
use bento_application::devices::DeviceRemovedPort;
use bento_application::spaces::keys::{SpaceWriter, SpaceWriterDeps};
use bento_application::spaces::lifecycle::{SharedSpaces, SharedSpacesDeps, SpaceParts, SpacePartsPort};
use bento_application::spaces::membership::{SpaceMembership, SpaceMembershipDeps};
use bento_application::spaces::social::{SpaceSocial, SpaceSocialDeps};
use bento_application::spaces::{SharedSessionDeps, SpaceSessions};
use bento_application::sync::shared::SharedSpaceSync;
use bento_domain::errors::{DomainError, TELEGRAM_NOT_AVAILABLE};
use bento_domain::jobs::{JobPriority, JobType};
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceKind, with_space};
use bento_ports::device::TimeZonePort;
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};
use bento_ports::key_store::KeyStorePort;
use bento_ports::repositories::ClockPort;
use bento_ports::security::VaultCryptoPort;
use bento_ports::spaces::SpaceTransportPort;
use bento_ports::telegram::VaultTransportPort;
use bento_ports::vault::VaultSessionPort;

use crate::mtproto::wiring;
use crate::services;
use crate::settings::Settings;

/// Builds the sync adapters of one space (`PERSONAL_SPACE_ID` or a shared one) over the composition's database.
pub type SpaceAdapters = Arc<dyn Fn(&str) -> SQLiteSyncAdapters + Send + Sync>;

/// What shared spaces are built from.
#[derive(Clone)]
pub struct SpacesComposition {
    pub database: Database,
    pub data_dir: PathBuf,
    pub key_store: Arc<dyn KeyStorePort>,
    /// The personal vault session.
    pub vault: Arc<dyn VaultSessionPort>,
    pub transport: Arc<dyn VaultTransportPort>,
    pub telegram: Arc<dyn SpaceTransportPort>,
    pub clock: Arc<dyn ClockPort>,
    pub time_zone: Arc<dyn TimeZonePort>,
    /// `public_site_url`; may be empty.
    pub site_url: String,
    pub adapters: SpaceAdapters,
}

/// Shared spaces of one process. The API and the worker must use the same one: `SharedSpaces` and `SpaceSessions`
/// serialize their work with in-process locks.
#[derive(Clone)]
pub struct SpacesRuntime {
    pub spaces: Arc<SharedSpaces>,
    pub sessions: Arc<SpaceSessions>,
    /// `SecretEntitiesPort` of the personal engine.
    pub membership: Arc<SpaceMembership>,
    /// The `spaces` table and the member registry.
    pub repository: Arc<SQLiteSpaceRepository>,
    pub invites: Arc<SQLiteSpaceInvites>,
    pub crypto: Arc<SpaceCrypto>,
    /// Likes and comments of every shared space.
    pub social: Arc<SQLiteSpaceSocial>,
    /// What a person does with them (the API).
    pub social_actions: Arc<SpaceSocial>,
    /// Notify it (`notify_one`) after changing something, so the worker's supervisor looks at the spaces now.
    pub wake: Arc<Notify>,
}

impl SpacesRuntime {
    /// `SyncEngineOptions.shared` of a shared space's engine.
    pub fn shared_sync(&self) -> SharedSpaceSync {
        SharedSpaceSync {
            sessions: self.sessions.clone(),
            crypto: self.crypto.clone(),
            registry: self.repository.clone(),
            spaces: self.repository.clone(),
            on_membership_changed: Some(self.membership.clone()),
            social: Some(self.social.clone()),
        }
    }
}

/// `SpacePartsPort` over [`SpaceAdapters`].
struct ComposedParts {
    adapters: SpaceAdapters,
    crypto: Arc<SpaceCrypto>,
    vault_crypto: Arc<dyn VaultCryptoPort>,
    transport: Arc<dyn VaultTransportPort>,
    repository: Arc<SQLiteSpaceRepository>,
    sessions: Arc<SpaceSessions>,
    membership: Arc<SpaceMembership>,
    clock: Arc<dyn ClockPort>,
}

impl SpacePartsPort for ComposedParts {
    fn parts(&self, space_id: &str) -> Result<SpaceParts, DomainError> {
        let adapters = (self.adapters)(space_id);
        Ok(SpaceParts {
            writer: SpaceWriter::new(SpaceWriterDeps {
                crypto: self.crypto.clone(),
                vault_crypto: self.vault_crypto.clone(),
                transport: self.transport.clone(),
                registry: self.repository.clone(),
                applier: adapters.applier.clone(),
                outbox: adapters.outbox.clone(),
                hlc: adapters.hlc.clone(),
                clock: self.clock.clone(),
                sessions: self.sessions.clone(),
                state: adapters.state.clone(),
                on_membership_changed: Some(self.membership.clone()),
            }),
            state: adapters.state,
            outbox: adapters.outbox,
        })
    }
}

/// Wire shared spaces. Reads no database, key store or network: that starts with the first call on the result.
pub fn compose_spaces(composition: SpacesComposition) -> SpacesRuntime {
    let SpacesComposition {
        database,
        data_dir,
        key_store,
        vault,
        transport,
        telegram,
        clock,
        time_zone,
        site_url,
        adapters,
    } = composition;
    let repository = Arc::new(SQLiteSpaceRepository::new(database.clone()));
    let invites = Arc::new(SQLiteSpaceInvites::new(database.clone()));
    let social = Arc::new(SQLiteSpaceSocial::new(database.clone()));
    let crypto = Arc::new(SpaceCrypto::default());
    let vault_crypto = wiring::vault_crypto();
    let sessions = Arc::new(SpaceSessions::with_shared(
        vault,
        SharedSessionDeps {
            key_store: key_store.clone(),
            spaces: repository.clone(),
            registry: repository.clone(),
            clock: clock.clone(),
        },
    ));
    let personal = adapters(PERSONAL_SPACE_ID);
    let membership = Arc::new(SpaceMembership::new(SpaceMembershipDeps {
        key_store: key_store.clone(),
        sessions: sessions.clone(),
        spaces: repository.clone(),
        registry: repository.clone(),
        invites: invites.clone(),
        devices: Arc::new(SQLiteDeviceRepository::new(database.clone())),
        state: personal.state.clone(),
        outbox: personal.outbox.clone(),
        hlc: personal.hlc.clone(),
        clock: clock.clone(),
    }));
    let parts = Arc::new(ComposedParts {
        adapters,
        crypto: crypto.clone(),
        vault_crypto: vault_crypto.clone(),
        transport: transport.clone(),
        repository: repository.clone(),
        sessions: sessions.clone(),
        membership: membership.clone(),
        clock: clock.clone(),
    });
    let social_actions = Arc::new(SpaceSocial::new(SpaceSocialDeps {
        social: social.clone(),
        sessions: sessions.clone(),
        registry: repository.clone(),
        parts: parts.clone(),
        hlc: personal.hlc.clone(),
        clock: clock.clone(),
    }));
    let spaces = Arc::new(SharedSpaces::new(SharedSpacesDeps {
        sessions: sessions.clone(),
        spaces: repository.clone(),
        registry: repository.clone(),
        invites: invites.clone(),
        cleanup: Arc::new(SQLiteSpaceCleanup::new(database.clone(), data_dir)),
        news: Arc::new(SQLiteSpaceNews::new(database)),
        telegram,
        transport,
        crypto: crypto.clone(),
        vault_crypto,
        key_store,
        membership: membership.clone(),
        parts,
        state: personal.state,
        clock,
        time_zone,
        site_url,
    }));
    SpacesRuntime {
        spaces,
        sessions,
        membership,
        repository,
        invites,
        crypto,
        social,
        social_actions,
        wake: Arc::new(Notify::new()),
    }
}

/// Attempts of the jobs that wake the worker's supervisor up.
pub const SPACE_JOB_ATTEMPTS: i64 = 5;
/// `space_rekey` payload: the removed device.
pub const DEVICE_ID_PARAM: &str = "device_id";
/// `space_rekey` payload: `true` when what to do could not be written down, so the handler has to.
pub const UNRECORDED_PARAM: &str = "unrecorded";

/// `DeviceRemovedPort`: this person's keys change in every shared space. The lifecycle service writes it down; one
/// `space_rekey` job per space makes sure a worker looks at it, also after a restart.
pub struct SpacesDeviceRemoved {
    runtime: Arc<SpacesRuntime>,
    jobs: Arc<dyn JobQueuePort>,
}

impl SpacesDeviceRemoved {
    pub fn new(runtime: Arc<SpacesRuntime>, jobs: Arc<dyn JobQueuePort>) -> Self {
        Self { runtime, jobs }
    }
}

#[async_trait]
impl DeviceRemovedPort for SpacesDeviceRemoved {
    async fn device_removed(&self, device_id: &str) -> Result<(), DomainError> {
        let recorded = self.runtime.spaces.device_removed(device_id).await;
        if let Err(error) = &recorded {
            tracing::warn!("New keys for the shared spaces were not written down: {}", error.code);
        }
        let mounted = self.runtime.sessions.spaces().await?;
        for space in mounted.iter().filter(|space| space.kind == SpaceKind::Shared) {
            let mut payload = with_space(&Map::new(), &space.space_id);
            payload.insert(DEVICE_ID_PARAM.to_owned(), Value::from(device_id));
            if recorded.is_err() {
                payload.insert(UNRECORDED_PARAM.to_owned(), Value::Bool(true));
            }
            let options = EnqueueOptions {
                max_attempts: SPACE_JOB_ATTEMPTS,
                ..EnqueueOptions::default()
            };
            self.jobs
                .enqueue(JobType::SpaceRekey, JobPriority::BlobAsset as i64, payload, options)
                .await?;
        }
        self.runtime.wake.notify_one();
        Ok(())
    }
}

static SHARED_SPACES: Lazy<Mutex<HashMap<wiring::CacheKey, Arc<SpacesRuntime>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// Shared spaces need their setting and Telegram.
pub fn shared_spaces_on(settings: &Settings) -> bool {
    settings.spaces_enabled && settings.storage_backend != "local"
}

/// The shared spaces of this process; `None` while `spaces_enabled` is off or storage is local (nothing is opened
/// then), and in a build without Telegram credentials. Fails when the app database, the key store or Telegram is
/// unavailable.
pub fn get_shared_spaces(settings: &Settings) -> Result<Option<Arc<SpacesRuntime>>, DomainError> {
    if !shared_spaces_on(settings) {
        return Ok(None);
    }
    // Opened first: the cache key holds the canonical data directory, which this may create.
    let database = wiring::try_session_factory(settings)?;
    let cache_key = wiring::cache_key(settings);
    if let Some(runtime) = SHARED_SPACES.lock().get(&cache_key) {
        return Ok(Some(Arc::clone(runtime)));
    }
    let telegram = match wiring::telegram_runtime(settings) {
        Ok(Some(telegram)) => telegram,
        Ok(None) => return Ok(None),
        Err(error) if error.code == TELEGRAM_NOT_AVAILABLE => return Ok(None),
        Err(error) => return Err(error),
    };
    let clock: Arc<dyn ClockPort> = Arc::new(SystemClock);
    let adapters: SpaceAdapters = {
        let (database, clock) = (database.clone(), clock.clone());
        let dimensions = settings.embedding_dimensions;
        Arc::new(move |space_id: &str| {
            SQLiteSyncAdapters::create(
                database.clone(),
                clock.clone(),
                SQLiteSyncAdaptersOptions {
                    space_id: space_id.to_owned(),
                    vector_dimensions: Some(dimensions),
                    ..Default::default()
                },
            )
        })
    };
    let runtime = Arc::new(compose_spaces(SpacesComposition {
        database,
        data_dir: PathBuf::from(&settings.data_dir),
        key_store: wiring::key_store(settings)?,
        vault: wiring::vault_session(settings),
        transport: telegram.transport.clone(),
        telegram: telegram.spaces.clone(),
        clock,
        time_zone: services::get_time_zone(settings),
        site_url: settings.public_site_url.clone(),
        adapters,
    }));
    Ok(Some(Arc::clone(
        SHARED_SPACES.lock().entry(cache_key).or_insert(runtime),
    )))
}

/// Forget the cached runtimes (with the other caches: `services::reset_services`).
pub(crate) fn reset() {
    SHARED_SPACES.lock().clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_adapters::jobs::SQLiteJobQueue;
    use bento_domain::spaces::SPACE_ID_PARAM;
    use bento_domain::spaces::{SpaceRole, SpaceRow, SpaceState};
    use bento_ports::jobs::ClaimOptions;
    use bento_ports::spaces::SpaceRepositoryPort;
    use chrono::Utc;

    const SPACE: &str = "spc_FamiliaGomezRuiz2026AB";

    fn settings(dir: &std::path::Path, backend: &str, enabled: bool) -> Settings {
        Settings {
            data_dir: dir.join("data").display().to_string(),
            fake_telegram_dir: dir.join("cloud").display().to_string(),
            storage_backend: backend.to_owned(),
            spaces_enabled: enabled,
            ..Settings::default()
        }
    }

    /// A row a build with shared spaces on left in the database, which every process migrates before it opens it.
    async fn save_space(settings: &Settings) {
        crate::db::run_migrations(settings).expect("migrations");
        let database = wiring::try_session_factory(settings).unwrap();
        let now = Utc::now();
        SQLiteSpaceRepository::new(database)
            .upsert(&SpaceRow {
                space_id: SPACE.to_owned(),
                kind: SpaceKind::Shared,
                role: SpaceRole::Owner,
                name: Some("Familia".to_owned()),
                color: Some("green".to_owned()),
                files_channel_id: Some(-10),
                sync_channel_id: Some(-11),
                owner_user_id: None,
                state: SpaceState::Active,
                created_at: now,
                joined_at: Some(now),
                ended_at: None,
                notify: true,
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn with_the_flag_off_there_is_only_the_personal_space() {
        let dir = tempfile::tempdir().unwrap();
        let off = settings(dir.path(), "fake", false);
        save_space(&off).await;
        assert!(get_shared_spaces(&off).unwrap().is_none());
        let mounted = wiring::space_sessions(&off).spaces().await.unwrap();
        assert_eq!(mounted.len(), 1);
        assert_eq!(mounted[0].space_id, PERSONAL_SPACE_ID);
        assert!(
            !dir.path().join("data").join("secure").exists(),
            "no key store was opened"
        );

        let local = settings(dir.path(), "local", true);
        assert!(
            get_shared_spaces(&local).unwrap().is_none(),
            "nothing to share without Telegram"
        );
        let without_credentials = settings(dir.path(), "telegram", true);
        assert!(get_shared_spaces(&without_credentials).unwrap().is_none());
    }

    #[tokio::test]
    async fn with_the_flag_on_the_process_has_one_runtime_and_one_set_of_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let on = settings(dir.path(), "fake", true);
        save_space(&on).await;
        let runtime = get_shared_spaces(&on).unwrap().unwrap();
        assert!(Arc::ptr_eq(&runtime, &get_shared_spaces(&on).unwrap().unwrap()));
        let sessions = wiring::space_sessions(&on);
        assert!(Arc::ptr_eq(&sessions, &runtime.sessions));
        let mounted: Vec<String> = sessions
            .spaces()
            .await
            .unwrap()
            .into_iter()
            .map(|space| space.space_id)
            .collect();
        assert_eq!(mounted, [PERSONAL_SPACE_ID, SPACE]);
    }

    #[tokio::test]
    async fn a_removed_device_queues_a_rekey_of_every_mounted_shared_space() {
        let dir = tempfile::tempdir().unwrap();
        let on = settings(dir.path(), "fake", true);
        save_space(&on).await;
        let runtime = get_shared_spaces(&on).unwrap().unwrap();
        let database = wiring::try_session_factory(&on).unwrap();
        let jobs = Arc::new(SQLiteJobQueue::new(database, Arc::new(SystemClock)));
        let hook = SpacesDeviceRemoved::new(runtime.clone(), jobs.clone());

        hook.device_removed("dev_gone").await.unwrap();
        let job = jobs.claim_next("w", ClaimOptions::default()).await.unwrap().unwrap();
        assert_eq!(job.type_, JobType::SpaceRekey);
        assert_eq!(job.payload[SPACE_ID_PARAM], SPACE);
        assert_eq!(job.payload[DEVICE_ID_PARAM], "dev_gone");
        assert!(jobs.claim_next("w", ClaimOptions::default()).await.unwrap().is_none());
        runtime.wake.notified().await;
    }
}
