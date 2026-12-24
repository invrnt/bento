//! Whole devices with shared spaces composed as in production (`compose_spaces`) over one fake Telegram cloud, with
//! the lost replies and crashes the lifecycle has to survive.
//!
//! Each [`Device`] has its own catalog and key store, a personal vault that really syncs with this person's other
//! devices, and one engine per mounted space. The cloud and every device follow one clock moved by hand. The test
//! binary also declares `sync_support` and `spaces_support`.
#![allow(dead_code)]

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use bento_adapters::db::engine::{Database, DbError};
use bento_adapters::fake_telegram::{FAKE_LOGIN_CODE, FakeTelegramCloud, FakeTelegramOptions};
use bento_adapters::media::catalog::SQLiteBlobRefCatalog;
use bento_adapters::repositories::SQLiteAssetRepository;
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_adapters::security::key_store::InMemoryKeyStore;
use bento_adapters::sync::{SQLiteSyncAdapters, SQLiteSyncAdaptersOptions, install_change_capture_with};
use bento_application::spaces::lifecycle::invites::{InviteView, RequestApproval};
use bento_application::spaces::lifecycle::{ReconcileReport, SharedSpaces};
use bento_application::spaces::space_vault::SpaceVaultSession;
use bento_application::sync::engine::{SyncEngine, SyncEngineDeps, SyncEngineOptions};
use bento_domain::account::TelegramAccount;
use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, ProcessingState};
use bento_domain::devices::{Device as DeviceRow, DevicePlatform};
use bento_domain::errors::{DomainError, TELEGRAM_NETWORK};
use bento_domain::security::{EncryptionMetadata, EncryptionMode};
use bento_domain::space_invites::SpaceOverview;
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceKind};
use bento_domain::storage::{BlobKind, BlobPart, BlobRef, StorageBackend};
use bento_domain::sync::{SyncMessageKind, SyncMessageRef};
use bento_domain::sync_codec::b64url_encode;
use bento_domain::sync_state::{LOOP, SPACE_SYNC_REQUESTED_AT};
use bento_domain::telegram::InboxItem;
use bento_domain::vault::{VaultHeader, VaultLayout};
use bento_infrastructure::runtime::{FakeTelegramRuntimeOptions, TelegramRuntime, create_fake_telegram_runtime};
use bento_infrastructure::spaces::{SpaceAdapters, SpacesComposition, SpacesRuntime, compose_spaces};
use bento_ports::device::TimeZonePort;
use bento_ports::key_store::KeyStorePort;
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::repositories::{AssetRepositoryPort, ClockPort};
use bento_ports::spaces::{
    ChannelParticipant, ChannelRole, JoinLinkInfo, JoinRequestResult, JoinRequester, SecretEntitiesPort, SpaceContext,
    SpaceRegistryPort, SpaceSessionPort, SpaceTransportPort, channel_not_listed,
};
use bento_ports::sync::SyncStateStorePort;
use bento_ports::telegram::{OnChannel, VaultTransportPort};
use bento_ports::vault::VaultSessionPort;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde_json::json;
use tokio::sync::Semaphore;

use crate::spaces_support::{PersonVault, display_name, phone};
use crate::sync_support::{FakeVaultSession, SyncClock, crypto, query_rows, sha256_hex, sign_header, test_policy};

pub const SITE: &str = "https://bento.example";

// Lost replies and crashes -------------------------------------------------------------------------------------

/// Where a call of the lifecycle service to Telegram or to the key store breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// Nothing happened.
    Before,
    /// It happened, and nobody knows.
    After,
}

#[derive(Default)]
struct FaultPlan {
    at: Option<(usize, Fault)>,
    down: bool,
}

/// Breaks one call, and every later one as after a crash, until [`Faults::heal`].
#[derive(Default)]
pub struct Faults {
    plan: Mutex<FaultPlan>,
    /// The account's chat list does not show the space's channels.
    pub unlisted: AtomicBool,
    /// Lists of a channel's participants asked for so far.
    pub participant_lists: AtomicUsize,
    /// Telegram refuses those lists (a flood wait).
    pub refuse_lists: AtomicBool,
    /// Channels this account's role was asked in.
    pub roles_asked: Mutex<Vec<i64>>,
    /// A channel whose list of participants Telegram does not answer until there are permits.
    pub unanswered: Mutex<Option<(i64, Arc<Semaphore>)>>,
}

impl Faults {
    /// Break the call number `at` from now (0 is the next one).
    pub fn plan(&self, at: usize, fault: Fault) {
        *self.plan.lock() = FaultPlan {
            at: Some((at, fault)),
            down: false,
        };
    }

    /// Everything works again. Returns whether the planned call was reached.
    pub fn heal(&self) -> bool {
        std::mem::take(&mut *self.plan.lock()).down
    }

    fn next(&self) -> Option<Fault> {
        let mut plan = self.plan.lock();
        if plan.down {
            return Some(Fault::Before);
        }
        let (at, fault) = plan.at?;
        if at > 0 {
            plan.at = Some((at - 1, fault));
            return None;
        }
        plan.down = true;
        Some(fault)
    }

    async fn run<T>(&self, call: impl Future<Output = Result<T, DomainError>>) -> Result<T, DomainError> {
        let lost = || DomainError::simple(TELEGRAM_NETWORK, "The connection was lost");
        let fault = self.next();
        if fault == Some(Fault::Before) {
            return Err(lost());
        }
        let result = call.await;
        if fault == Some(Fault::After) {
            return Err(lost());
        }
        result
    }
}

struct FaultyKeyStore {
    inner: Arc<InMemoryKeyStore>,
    faults: Arc<Faults>,
}

#[async_trait]
impl KeyStorePort for FaultyKeyStore {
    async fn get(&self, name: &str) -> Result<Option<Vec<u8>>, DomainError> {
        self.inner.get(name).await
    }

    async fn put(&self, name: &str, value: &[u8]) -> Result<(), DomainError> {
        self.faults.run(self.inner.put(name, value)).await
    }

    async fn delete(&self, name: &str) -> Result<(), DomainError> {
        self.faults.run(self.inner.delete(name)).await
    }
}

struct FaultyTelegram {
    inner: Arc<dyn SpaceTransportPort>,
    faults: Arc<Faults>,
}

#[async_trait]
impl SpaceTransportPort for FaultyTelegram {
    async fn create_space_channels(&self, space_id: &str) -> Result<VaultLayout, DomainError> {
        self.faults.run(self.inner.create_space_channels(space_id)).await
    }

    async fn export_join_link(
        &self,
        channel_id: i64,
        title: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<String, DomainError> {
        self.faults
            .run(self.inner.export_join_link(channel_id, title, expires_at))
            .await
    }

    async fn revoke_join_link(&self, channel_id: i64, link: &str) -> Result<(), DomainError> {
        self.faults.run(self.inner.revoke_join_link(channel_id, link)).await
    }

    async fn check_join_link(&self, hash: &str) -> Result<JoinLinkInfo, DomainError> {
        self.faults.run(self.inner.check_join_link(hash)).await
    }

    async fn request_join(&self, hash: &str) -> Result<JoinRequestResult, DomainError> {
        self.faults.run(self.inner.request_join(hash)).await
    }

    async fn list_join_requests(&self, channel_id: i64, link: &str) -> Result<Vec<JoinRequester>, DomainError> {
        self.faults.run(self.inner.list_join_requests(channel_id, link)).await
    }

    async fn decide_join_request(&self, channel_id: i64, user_id: i64, approve: bool) -> Result<bool, DomainError> {
        self.faults
            .run(self.inner.decide_join_request(channel_id, user_id, approve))
            .await
    }

    async fn promote_member(&self, channel_id: i64, user_id: i64) -> Result<bool, DomainError> {
        self.faults.run(self.inner.promote_member(channel_id, user_id)).await
    }

    async fn remove_member(&self, channel_id: i64, user_id: i64) -> Result<(), DomainError> {
        self.faults.run(self.inner.remove_member(channel_id, user_id)).await
    }

    async fn put_out_member(&self, channel_id: i64, user_id: i64, until: DateTime<Utc>) -> Result<(), DomainError> {
        self.faults
            .run(self.inner.put_out_member(channel_id, user_id, until))
            .await
    }

    async fn my_role(&self, channel_id: i64) -> Result<ChannelRole, DomainError> {
        self.faults.roles_asked.lock().push(channel_id);
        if self.faults.unlisted.load(Ordering::SeqCst) {
            return Err(channel_not_listed());
        }
        self.faults.run(self.inner.my_role(channel_id)).await
    }

    async fn participants(&self, channel_id: i64) -> Result<Vec<ChannelParticipant>, DomainError> {
        self.faults.participant_lists.fetch_add(1, Ordering::SeqCst);
        if self.faults.refuse_lists.load(Ordering::SeqCst) {
            return Err(DomainError::simple(TELEGRAM_NETWORK, "Telegram asks to wait"));
        }
        let unanswered = self.faults.unanswered.lock().clone();
        if let Some((_, answer)) = unanswered.filter(|(held, _)| *held == channel_id) {
            answer.acquire().await.unwrap().forget();
        }
        self.faults.run(self.inner.participants(channel_id)).await
    }

    async fn tidy_channel(&self, channel_id: i64) -> Result<(), DomainError> {
        self.faults.run(self.inner.tidy_channel(channel_id)).await
    }

    async fn leave_channel(&self, channel_id: i64) -> Result<(), DomainError> {
        self.faults.run(self.inner.leave_channel(channel_id)).await
    }

    async fn delete_channel(&self, channel_id: i64) -> Result<(), DomainError> {
        self.faults.run(self.inner.delete_channel(channel_id)).await
    }

    async fn profile_photo(&self, user_id: i64) -> Result<Option<Vec<u8>>, DomainError> {
        self.faults.run(self.inner.profile_photo(user_id)).await
    }
}

/// The transport of the lifecycle service (invitation documents, keys messages). The engines have their own.
struct FaultyTransport {
    inner: Arc<dyn VaultTransportPort>,
    faults: Arc<Faults>,
}

#[async_trait]
impl VaultTransportPort for FaultyTransport {
    async fn find_vaults(&self) -> Result<Vec<VaultLayout>, DomainError> {
        self.inner.find_vaults().await
    }

    async fn create_vault(&self, vault_id: &str, on_channel: Option<OnChannel>) -> Result<VaultLayout, DomainError> {
        self.inner.create_vault(vault_id, on_channel).await
    }

    async fn read_header_text(&self, layout: &VaultLayout) -> Result<Option<String>, DomainError> {
        self.inner.read_header_text(layout).await
    }

    async fn publish_header_text(&self, layout: &VaultLayout, text: &str) -> Result<i64, DomainError> {
        self.inner.publish_header_text(layout, text).await
    }

    async fn post_sync_document(
        &self,
        layout: &VaultLayout,
        kind: SyncMessageKind,
        payload: &[u8],
    ) -> Result<SyncMessageRef, DomainError> {
        self.faults
            .run(self.inner.post_sync_document(layout, kind, payload))
            .await
    }

    async fn post_sync_text(
        &self,
        layout: &VaultLayout,
        kind: SyncMessageKind,
        text: &str,
    ) -> Result<SyncMessageRef, DomainError> {
        self.inner.post_sync_text(layout, kind, text).await
    }

    async fn list_sync_messages(
        &self,
        layout: &VaultLayout,
        after_message_id: i64,
        limit: i64,
    ) -> Result<Vec<SyncMessageRef>, DomainError> {
        self.faults
            .run(self.inner.list_sync_messages(layout, after_message_id, limit))
            .await
    }

    async fn download_sync_document(
        &self,
        layout: &VaultLayout,
        message_id: i64,
        max_bytes: Option<i64>,
    ) -> Result<Vec<u8>, DomainError> {
        self.inner.download_sync_document(layout, message_id, max_bytes).await
    }

    async fn delete_sync_messages(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
        self.faults
            .run(self.inner.delete_sync_messages(layout, message_ids))
            .await
    }

    async fn wait_for_activity(&self, layout: &VaultLayout, timeout_seconds: f64) -> Result<bool, DomainError> {
        self.inner.wait_for_activity(layout, timeout_seconds).await
    }

    async fn list_inbox(
        &self,
        layout: &VaultLayout,
        after_message_id: i64,
        limit: i64,
    ) -> Result<Vec<InboxItem>, DomainError> {
        self.inner.list_inbox(layout, after_message_id, limit).await
    }

    async fn download_inbox_item(
        &self,
        layout: &VaultLayout,
        message_id: i64,
        destination: &Path,
    ) -> Result<PathBuf, DomainError> {
        self.inner.download_inbox_item(layout, message_id, destination).await
    }

    async fn react_inbox_item(&self, layout: &VaultLayout, message_id: i64, emoji: &str) -> Result<(), DomainError> {
        self.inner.react_inbox_item(layout, message_id, emoji).await
    }

    async fn delete_inbox_items(&self, layout: &VaultLayout, message_ids: &[i64]) -> Result<(), DomainError> {
        self.inner.delete_inbox_items(layout, message_ids).await
    }
}

// World --------------------------------------------------------------------------------------------------------

/// The fake cloud and the clock everything follows.
pub struct World {
    pub root: PathBuf,
    pub clock: Arc<SyncClock>,
    pub cloud: FakeTelegramCloud,
}

impl World {
    pub fn new(root: &Path) -> Self {
        let clock = SyncClock::new();
        Self {
            root: root.to_path_buf(),
            cloud: FakeTelegramCloud::with_clock(root.join("cloud"), cloud_clock(&clock)),
            clock,
        }
    }

    /// The first device of `user_id`, with a new personal vault.
    pub async fn person(&self, name: &str, user_id: i64) -> Device {
        let device = Device::sign_in(self, name, user_id).await;
        let vault_id = format!("vlt_{name}");
        let transport = &device.runtime.transport;
        let layout = transport.create_vault(&vault_id, None).await.unwrap();
        let keyring = crypto().generate_keyring(&vault_id).unwrap();
        let recovery = crypto()
            .wrap_for_recovery(&keyring, &crypto().generate_recovery_code())
            .unwrap();
        let header = VaultHeader {
            vault_id,
            created_at: self.clock.now(),
            layout: layout.clone(),
            current_epoch: keyring.current_epoch,
            recovery,
            snapshot: None,
            mac: None,
        };
        let text = sign_header(header, &keyring).to_json();
        transport.publish_header_text(&layout, &text).await.unwrap();
        device.vault.install(&layout, &keyring).await.unwrap();
        device.register().await;
        device.sync_personal().await;
        device
    }

    /// Another device of the same person, paired with `host` (or recovered: it gets the same vault keys).
    pub async fn second_device(&self, name: &str, host: &Device) -> Device {
        let device = Device::sign_in(self, name, host.user_id).await;
        let layout = host.vault.inner.layout().unwrap();
        let keyring = host.vault.inner.keyring().unwrap();
        device.vault.install(&layout, &keyring).await.unwrap();
        device.register().await;
        device.sync_personal().await;
        device
    }

    /// The channels of `space_id` that `user_id` is in.
    pub fn channels_of(&self, user_id: i64, space_id: &str) -> Vec<i64> {
        let chats = self.cloud.dialogs(Some(user_id)).unwrap();
        chats
            .iter()
            .filter(|chat| chat.about.contains(space_id))
            .map(|chat| chat.id)
            .collect()
    }
}

fn cloud_clock(clock: &Arc<SyncClock>) -> Arc<dyn Fn() -> f64 + Send + Sync> {
    let clock = clock.clone();
    Arc::new(move || clock.now_ms() as f64 / 1000.0)
}

// Device -------------------------------------------------------------------------------------------------------

pub struct Device {
    pub name: String,
    pub user_id: i64,
    pub dir: PathBuf,
    pub db: Database,
    pub clock: Arc<SyncClock>,
    pub runtime: TelegramRuntime,
    pub key_store: Arc<InMemoryKeyStore>,
    pub vault: Arc<PersonVault>,
    pub faults: Arc<Faults>,
    pub shared: SpacesRuntime,
    adapters: SpaceAdapters,
}

impl Device {
    async fn sign_in(world: &World, name: &str, user_id: i64) -> Self {
        let clock = world.clock.clone();
        let dir = world.root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Database::open(dir.join("bento.sqlite3")).unwrap();
        let now_ms = {
            let clock = clock.clone();
            Arc::new(move || clock.now_ms()) as Arc<dyn Fn() -> i64 + Send + Sync>
        };
        let now = {
            let clock = clock.clone();
            Arc::new(move || clock.now()) as Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>
        };
        install_change_capture_with(&db, now_ms.clone(), now.clone());
        let adapters: SpaceAdapters = {
            let (db, clock) = (db.clone(), clock.clone());
            Arc::new(move |space_id: &str| {
                SQLiteSyncAdapters::create(
                    db.clone(),
                    clock.clone(),
                    SQLiteSyncAdaptersOptions {
                        space_id: space_id.to_string(),
                        vector_dimensions: Some(8),
                        now_ms: now_ms.clone(),
                        now: now.clone(),
                        ..Default::default()
                    },
                )
            })
        };
        let key_store = Arc::new(InMemoryKeyStore::default());
        let runtime = create_fake_telegram_runtime(
            world.root.join("cloud"),
            key_store.clone(),
            FakeTelegramRuntimeOptions {
                options: Some(FakeTelegramOptions {
                    device_model: name.to_string(),
                    poll_interval_seconds: 0.01,
                    account: user_id.to_string(),
                    ..FakeTelegramOptions::default()
                }),
                clock: Some(cloud_clock(&clock)),
                ..Default::default()
            },
        );
        runtime.account.start_phone_login(phone(user_id)).await.unwrap();
        let status = runtime.account.submit_code(FAKE_LOGIN_CODE).await.unwrap();
        assert!(status.authorized(), "{name} signs in");

        let identity = crypto().generate_device_identity();
        let vault = Arc::new(PersonVault {
            inner: Arc::new(FakeVaultSession::new(runtime.clone(), identity)),
            account: TelegramAccount::new(user_id, display_name(user_id)),
        });
        let faults = Arc::new(Faults::default());
        let shared = compose(&dir, &db, &clock, &runtime, &key_store, &vault, &faults, &adapters);
        Self {
            name: name.to_string(),
            user_id,
            dir,
            db,
            clock,
            runtime,
            key_store,
            vault,
            faults,
            shared,
            adapters,
        }
    }

    /// The process starts again over what it stored, and everything outside works.
    pub fn restart(&mut self) {
        self.faults.heal();
        self.shared = compose(
            &self.dir,
            &self.db,
            &self.clock,
            &self.runtime,
            &self.key_store,
            &self.vault,
            &self.faults,
            &self.adapters,
        );
    }

    async fn register(&self) {
        let identity = &self.vault.inner.identity;
        self.devices()
            .save(&DeviceRow {
                id: identity.device_id.clone(),
                name: format!("{} · Linux", self.name),
                platform: DevicePlatform::Linux,
                public_key: b64url_encode(&identity.public_key),
                added_at: self.clock.now(),
                telegram_auth_hash: None,
                last_seen_at: None,
                removed_at: None,
                current: true,
                introduced_by: None,
                first_seen_at: None,
                reviewed_at: None,
            })
            .await
            .unwrap();
    }

    fn devices(&self) -> SQLiteDeviceRepository {
        SQLiteDeviceRepository::new(self.db.clone())
    }

    pub fn device_id(&self) -> String {
        self.vault.inner.identity.device_id.clone()
    }

    /// The service under test.
    pub fn spaces(&self) -> &SharedSpaces {
        &self.shared.spaces
    }

    /// Sync state of a space (`PERSONAL_SPACE_ID` included).
    pub fn state(&self, space_id: &str) -> Arc<dyn SyncStateStorePort> {
        (self.adapters)(space_id).state
    }

    pub async fn state_value(&self, space_id: &str, key: &str) -> Option<String> {
        self.state(space_id).get_value(key).await.unwrap()
    }

    pub async fn mounted(&self) -> Vec<String> {
        let spaces = self.shared.sessions.spaces().await.unwrap();
        spaces
            .into_iter()
            .filter(|space| space.kind == SpaceKind::Shared)
            .map(|space| space.space_id)
            .collect()
    }

    pub async fn is_mounted(&self, space_id: &str) -> bool {
        self.mounted().await.iter().any(|id| id == space_id)
    }

    pub async fn context(&self, space_id: &str) -> SpaceContext {
        self.shared.sessions.require(space_id).await.unwrap()
    }

    pub async fn epoch(&self, space_id: &str) -> i64 {
        self.context(space_id).await.keyring.current_epoch
    }

    pub async fn key_version(&self, space_id: &str) -> i64 {
        self.context(space_id).await.member.unwrap().keys().key_version
    }

    pub async fn overview(&self, space_id: &str) -> SpaceOverview {
        self.spaces().space(space_id).await.unwrap()
    }

    /// User ids of the active members, sorted.
    pub async fn members(&self, space_id: &str) -> Vec<i64> {
        let members = self.shared.repository.members(space_id, false).await.unwrap();
        let mut ids: Vec<i64> = members.into_iter().map(|member| member.user_id).collect();
        ids.sort_unstable();
        ids
    }

    // What the worker does

    /// The engine of `space_id`, new each time: nothing may depend on what only its memory knows.
    pub fn engine(&self, space_id: &str) -> SyncEngine {
        self.engine_with(space_id, true)
    }

    /// `spaces_on`: whether this device has shared spaces turned on.
    fn engine_with(&self, space_id: &str, spaces_on: bool) -> SyncEngine {
        let adapters = (self.adapters)(space_id);
        let personal = space_id == PERSONAL_SPACE_ID;
        let vault: Arc<dyn VaultSessionPort> = if personal {
            self.vault.clone()
        } else {
            Arc::new(SpaceVaultSession::new(
                self.shared.sessions.clone(),
                self.vault.clone(),
                space_id.to_string(),
            ))
        };
        let options = if personal {
            SyncEngineOptions {
                policy: test_policy(),
                device_removal: Some(self.vault.inner.clone()),
                secrets: spaces_on.then(|| self.shared.membership.clone() as Arc<dyn SecretEntitiesPort>),
                ..SyncEngineOptions::default()
            }
        } else {
            SyncEngineOptions {
                policy: test_policy(),
                shared: Some(self.shared.shared_sync()),
                ..SyncEngineOptions::default()
            }
        };
        SyncEngine::new(
            SyncEngineDeps {
                vault,
                transport: self.runtime.transport.clone(),
                crypto: crypto(),
                outbox: adapters.outbox.clone(),
                state: adapters.state.clone(),
                applier: adapters.applier.clone(),
                snapshots: adapters.snapshots.clone(),
                hlc: adapters.hlc.clone(),
                holds: adapters.holds.clone(),
                publisher: adapters.publisher.clone(),
                devices: Arc::new(self.devices()),
                clock: self.clock.clone(),
            },
            options,
        )
    }

    pub async fn sync_personal(&self) {
        let context = self.vault.require().await.unwrap();
        self.engine(PERSONAL_SPACE_ID).sync_once(context, true).await.unwrap();
    }

    /// [`Self::sync_personal`] with shared spaces turned off on this device.
    pub async fn sync_personal_without_spaces(&self) {
        let context = self.vault.require().await.unwrap();
        let engine = self.engine_with(PERSONAL_SPACE_ID, false);
        engine.sync_once(context, true).await.unwrap();
    }

    /// One cycle of the space's sync loop, which leaves its outcome where the real one does.
    pub async fn sync_space(&self, space_id: &str) -> Result<(), DomainError> {
        let Some(context) = self.shared.sessions.current(space_id).await? else {
            return Ok(());
        };
        let state = self.state(space_id);
        state.delete_value(SPACE_SYNC_REQUESTED_AT).await?;
        let result = self.engine(space_id).sync_once(context, true).await.map(|_| ());
        let error = result.as_ref().err().map(|error| json!({"code": error.code}));
        let status = json!({"state": "idle", "error": error});
        state.set_value(LOOP, &status.to_string()).await?;
        result
    }

    pub async fn reconcile(&self) -> ReconcileReport {
        self.spaces().reconcile().await.unwrap()
    }

    /// Everything this device does on its own in a while: personal sync, the supervisor's tick, each space's loop.
    pub async fn cycle(&self) -> ReconcileReport {
        self.clock.tick();
        self.sync_personal().await;
        self.reconcile().await;
        for space_id in self.mounted().await {
            // A failure is kept in the space's state, as the worker does.
            let _ = self.sync_space(&space_id).await;
        }
        let report = self.reconcile().await;
        assert!(self.spaces().purge_ended().await.unwrap(), "{} cleans up", self.name);
        report
    }

    // Library of a shared space

    /// Add an asset with its remote original (assets are published only with one).
    pub async fn add_asset(&self, space_id: &str, asset_id: &str) {
        let now = self.clock.now();
        let filename = format!("{asset_id}.jpg");
        let asset = Asset::new(
            asset_id,
            AssetKind::Image,
            AssetMode::Photos,
            None,
            filename.as_str(),
            AssetMetadata {
                taken_at: Some(now),
                ..AssetMetadata::new(filename.as_str(), "image/jpeg", 1234, sha256_hex(asset_id)).unwrap()
            },
            ProcessingState::Indexed,
            false,
            now,
            now,
        )
        .unwrap();
        let asset = Asset {
            space_id: space_id.to_string(),
            ..asset
        };
        SQLiteAssetRepository::new(self.db.clone()).add(&asset).await.unwrap();
        let blob_id = format!("blob_{asset_id}");
        let files_channel = self.count(&format!(
            "SELECT coalesce((SELECT files_channel_id FROM spaces WHERE id = '{space_id}'), -1001000000001)"
        ));
        let blob = BlobRef {
            sha256: Some(sha256_hex(asset_id)),
            encryption: EncryptionMetadata {
                key_epoch: Some(1),
                format_version: 2,
                ..EncryptionMetadata::new(EncryptionMode::AesGcmStream)
            },
            parts: vec![BlobPart {
                index: 0,
                channel_id: files_channel.to_string(),
                message_id: "7".into(),
                size_bytes: 1290,
            }],
            space_id: space_id.to_string(),
            ..BlobRef::new(
                blob_id.clone(),
                Some(asset_id.to_string()),
                StorageBackend::Telegram,
                BlobKind::Original,
                format!("vault/{blob_id}"),
                1290,
            )
            .unwrap()
        };
        SQLiteBlobRefCatalog::new(self.db.clone(), self.clock.clone())
            .add(&blob)
            .await
            .unwrap();
    }

    /// Trash or restore an asset.
    pub fn set_trashed(&self, asset_id: &str, deleted: bool) {
        use rusqlite::types::Value as SqlValue;
        let now = bento_adapters::sync::mapping::to_db_datetime(&self.clock.now());
        let deleted_at = if deleted {
            SqlValue::Text(now.clone())
        } else {
            SqlValue::Null
        };
        let updated = self
            .db
            .transaction(|session| {
                session.update_where(
                    "assets",
                    &[("deleted_at", deleted_at), ("updated_at", SqlValue::Text(now))],
                    "id = ?",
                    &[SqlValue::Text(asset_id.to_string())],
                )
            })
            .unwrap();
        assert_eq!(updated, 1, "{}: the asset exists", self.name);
    }

    /// Delete an asset for good.
    pub fn purge_asset(&self, asset_id: &str) {
        let deleted = self
            .db
            .transaction(|session| session.delete_where("assets", &format!("id = '{asset_id}'"), &[]))
            .unwrap();
        assert_eq!(deleted, 1);
    }

    pub fn has_asset(&self, asset_id: &str) -> bool {
        self.count(&format!("SELECT count(*) FROM assets WHERE id = '{asset_id}'")) == 1
    }

    pub fn is_trashed(&self, asset_id: &str) -> bool {
        self.count(&format!(
            "SELECT count(*) FROM assets WHERE id = '{asset_id}' AND deleted_at IS NOT NULL"
        )) == 1
    }

    pub fn added_by(&self, asset_id: &str) -> Option<i64> {
        let sql = format!("SELECT added_by_user_id FROM assets WHERE id = '{asset_id}'");
        query_rows(&self.db, &sql).first()?.first()?.as_i64()
    }

    pub fn count(&self, sql: &str) -> i64 {
        self.db
            .with_conn(|conn| conn.query_row(sql, [], |row| row.get(0)).map_err(DbError::from))
            .unwrap()
    }

    /// `table: rows` of everything about `space_id` in this device's catalog, and its key store names. What an ended
    /// space keeps on purpose (its row and its joins until dismissed, the queued clean-up) is left out.
    pub fn leftovers(&self, space_id: &str) -> Vec<String> {
        let tables = query_rows(
            &self.db,
            "SELECT m.name FROM sqlite_master m JOIN pragma_table_info(m.name) c \
             WHERE m.type = 'table' AND c.name = 'space_id' AND m.name NOT IN ('spaces', 'space_joins', 'jobs')",
        );
        let mut found = Vec::new();
        for table in tables.iter().filter_map(|row| row[0].as_str()) {
            let rows = self.count(&format!("SELECT count(*) FROM {table} WHERE space_id = '{space_id}'"));
            if rows > 0 {
                found.push(format!("{table}: {rows}"));
            }
        }
        let prefix = format!("space.{}", bento_domain::space_membership::key_store_id(space_id));
        found.extend(
            self.key_store
                .names()
                .into_iter()
                .filter(|name| name.starts_with(&prefix)),
        );
        found
    }
}

/// Everybody's days are those of Bogotá (UTC-5).
struct Bogota;

impl TimeZonePort for Bogota {
    fn current_zone(&self) -> Option<String> {
        Some("America/Bogota".to_string())
    }
}

#[allow(clippy::too_many_arguments)]
fn compose(
    dir: &Path,
    db: &Database,
    clock: &Arc<SyncClock>,
    runtime: &TelegramRuntime,
    key_store: &Arc<InMemoryKeyStore>,
    vault: &Arc<PersonVault>,
    faults: &Arc<Faults>,
    adapters: &SpaceAdapters,
) -> SpacesRuntime {
    compose_spaces(SpacesComposition {
        database: db.clone(),
        data_dir: dir.to_path_buf(),
        key_store: Arc::new(FaultyKeyStore {
            inner: key_store.clone(),
            faults: faults.clone(),
        }),
        vault: vault.clone(),
        transport: Arc::new(FaultyTransport {
            inner: runtime.transport.clone(),
            faults: faults.clone(),
        }),
        telegram: Arc::new(FaultyTelegram {
            inner: runtime.spaces.clone(),
            faults: faults.clone(),
        }),
        clock: clock.clone(),
        time_zone: Arc::new(Bogota),
        site_url: SITE.to_string(),
        adapters: adapters.clone(),
    })
}

// Journeys -----------------------------------------------------------------------------------------------------

/// Cycles of every device in turn until nothing is under way anywhere (at least three, for what one device posts to
/// reach the others and come back).
pub async fn settle(devices: &[&Device]) {
    for round in 0..16 {
        let mut pending = false;
        for device in devices {
            pending |= device.cycle().await.pending;
        }
        if round >= 2 && !pending {
            return;
        }
    }
}

/// `owner` creates a space and it reaches its channel.
pub async fn create_space(owner: &Device) -> String {
    let info = owner.spaces().create("Familia", "green", None).await.unwrap();
    settle(&[owner]).await;
    info.space_id
}

/// `owner` makes an invitation and `guest` asks to join with it.
pub async fn ask_to_join(owner: &Device, guest: &Device, space_id: &str) -> InviteView {
    let view = owner.spaces().create_invite(space_id).await.unwrap();
    guest.spaces().join(view.web_link.as_ref().unwrap()).await.unwrap();
    owner.reconcile().await;
    view
}

/// The approval of a request that came without keys.
pub fn without_keys(user_id: i64) -> RequestApproval {
    RequestApproval {
        user_id,
        sign_pub: None,
        emojis_match: false,
    }
}

/// The approval of what `owner` is shown of the request of `user_id` now, with the emojis compared.
pub async fn as_shown(owner: &Device, space_id: &str, invite_id: &str, user_id: i64) -> RequestApproval {
    let views = owner.spaces().invites(space_id).await.unwrap();
    let view = views.iter().find(|view| view.invite.id == invite_id);
    let keys = view.and_then(|view| {
        let mut keys = view.readmissions.iter().chain(&view.introduced);
        keys.find(|keys| keys.user_id == user_id)
    });
    RequestApproval {
        user_id,
        sign_pub: keys.map(|keys| keys.sign_pub.clone()),
        emojis_match: keys.is_some(),
    }
}

pub async fn approve(owner: &Device, guest: &Device, space_id: &str, invite_id: &str) {
    let approval = as_shown(owner, space_id, invite_id, guest.user_id).await;
    owner
        .spaces()
        .approve_request(space_id, invite_id, &approval)
        .await
        .unwrap();
}

/// The whole journey of `guest` into the space, until both see each other as members.
pub async fn admit(owner: &Device, guest: &Device, space_id: &str) {
    let view = ask_to_join(owner, guest, space_id).await;
    approve(owner, guest, space_id, &view.invite.id).await;
    settle(&[owner, guest]).await;
    for device in [owner, guest] {
        assert!(device.is_mounted(space_id).await, "{} has the space", device.name);
        assert!(
            device.members(space_id).await.contains(&guest.user_id),
            "{} sees {}",
            device.name,
            guest.name
        );
    }
}
