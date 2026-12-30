//! Three people (Ana the owner, Carlos and Beto) sharing one space on one fake Telegram cloud: each has their own
//! Telegram account, SQLite catalog, key store and member keys, and a shared-space `SyncEngine` scoped to [`SPACE`]
//! (architecture `shared-spaces.md` § Keys, § Who may write what, § Snapshots, § Keys messages).
//!
//! Builds on `sync_support` (the test binary declares both modules): the shared clock, `VaultCrypto`, the personal
//! `FakeVaultSession` and the SQL helpers.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use bento_adapters::db::engine::{Database, DbError};
use bento_adapters::fake_telegram::{FAKE_LOGIN_CODE, FakeAdminRights, FakeTelegramCloud, FakeTelegramOptions};
use bento_adapters::media::catalog::SQLiteBlobRefCatalog;
use bento_adapters::repositories::SQLiteAssetRepository;
use bento_adapters::repositories::devices::SQLiteDeviceRepository;
use bento_adapters::security::key_store::InMemoryKeyStore;
use bento_adapters::security::space_crypto::SpaceCrypto;
use bento_adapters::spaces::SQLiteSpaceRepository;
use bento_adapters::sync::mapping::to_db_datetime;
use bento_adapters::sync::records::put_state;
use bento_adapters::sync::{SQLiteSyncAdapters, SQLiteSyncAdaptersOptions, install_change_capture_with};
use bento_application::spaces::keys::{SpaceWriter, SpaceWriterDeps};
use bento_application::spaces::{SharedSessionDeps, SpaceSessions, keyring_bytes};
use bento_application::sync::PullResult;
use bento_application::sync::engine::{SyncEngine, SyncEngineDeps, SyncEngineOptions};
use bento_application::sync::shared::SharedSpaceSync;
use bento_domain::account::TelegramAccount;
use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, ProcessingState};
use bento_domain::errors::DomainError;
use bento_domain::security::{DeviceIdentity, EncryptionMetadata, EncryptionMode, SealPurpose, VaultKeyring};
use bento_domain::space_crypto::{
    SIG_FIELD, document_signing_message, frame_signed, keys_grant_aad, parse_signed, rekey_proof_message,
};
use bento_domain::space_membership::{MemberKeys, OwnerKeys};
use bento_domain::space_rules::{KeysGrant, MemberRecord, Rekey, SpaceKeysMessage};
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceGrant, SpaceRole};
use bento_domain::storage::{BlobKind, BlobPart, BlobRef, StorageBackend};
use bento_domain::sync::{SyncBatch, SyncEntity, SyncMessageKind, SyncOpKind, SyncOperation};
use bento_domain::sync_state::{CAPTURE, LAST_SKIPPED, SKIPPED_MESSAGES, SKIPPED_OPS};
use bento_domain::vault::{VaultHeader, VaultLayout, VaultStatus, canonical_json};
use bento_infrastructure::runtime::{FakeTelegramRuntimeOptions, TelegramRuntime, create_fake_telegram_runtime};
use bento_ports::repositories::{AssetRepositoryPort, ClockPort};
use bento_ports::security::SpaceCryptoPort;
use bento_ports::spaces::SpaceRegistryPort;
use bento_ports::vault::{HeaderMutation, VaultContext, VaultSessionPort};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::sync_support::{FakeVaultSession, SyncClock, crypto, query_rows, sha256_hex, test_policy};

/// A well-formed shared space id (`spc_` + 22 base64url characters).
pub const SPACE: &str = "spc_FamiliaGomezRuiz2026AB";
pub const ANA: i64 = 777_000_001;
pub const CARLOS: i64 = 777_000_002;
pub const BETO: i64 = 777_000_003;

pub const FILES_TITLE: &str = "Bento · Compartido · Archivos";
pub const SYNC_TITLE: &str = "Bento · Compartido · Sync";
const ABOUT_LINE: &str = "Espacio compartido de Bento. No borres ni edites estos mensajes. bentocloud.app";

pub fn phone(user_id: i64) -> &'static str {
    match user_id {
        ANA => "+57 300 000 0001",
        CARLOS => "+57 300 000 0002",
        BETO => "+57 300 000 0003",
        _ => panic!("no seeded phone for {user_id}"),
    }
}

pub fn display_name(user_id: i64) -> &'static str {
    match user_id {
        ANA => "Ana Demo",
        CARLOS => "Carlos Ruiz",
        BETO => "Beto Gómez",
        _ => "Persona",
    }
}

pub fn space_crypto() -> Arc<SpaceCrypto> {
    static CRYPTO: once_cell::sync::Lazy<Arc<SpaceCrypto>> =
        once_cell::sync::Lazy::new(|| Arc::new(SpaceCrypto::default()));
    CRYPTO.clone()
}

// Personal vault session with this person's account -------------------------------------------------------------

/// `sync_support::FakeVaultSession` always reports Ana's account; `SpaceSessions` takes the signer's user id from
/// the personal context, so each person gets their own account here.
pub struct PersonVault {
    pub inner: Arc<FakeVaultSession>,
    pub account: TelegramAccount,
}

#[async_trait]
impl VaultSessionPort for PersonVault {
    async fn status(&self) -> Result<VaultStatus, DomainError> {
        self.inner.status().await
    }

    async fn current(&self) -> Result<Option<VaultContext>, DomainError> {
        Ok(self.inner.current().await?.map(|context| VaultContext {
            account: self.account.clone(),
            ..context
        }))
    }

    async fn require(&self) -> Result<VaultContext, DomainError> {
        self.current()
            .await?
            .ok_or_else(|| DomainError::validation_failed("The personal vault is not ready", None))
    }

    async fn device_identity(&self) -> Result<DeviceIdentity, DomainError> {
        self.inner.device_identity().await
    }

    async fn install(&self, layout: &VaultLayout, keyring: &VaultKeyring) -> Result<VaultStatus, DomainError> {
        self.inner.install(layout, keyring).await
    }

    async fn update_keyring(&self, keyring: &VaultKeyring) -> Result<(), DomainError> {
        self.inner.update_keyring(keyring).await
    }

    async fn read_header(&self) -> Result<Option<VaultHeader>, DomainError> {
        self.inner.read_header().await
    }

    async fn update_header(&self, mutate: HeaderMutation<'_>) -> Result<VaultHeader, DomainError> {
        self.inner.update_header(mutate).await
    }
}

// Person -------------------------------------------------------------------------------------------------------

/// One device of one person, with the shared space's engine and writer.
pub struct Person {
    pub name: String,
    pub user_id: i64,
    pub dir: PathBuf,
    pub db: Database,
    /// Scoped to [`SPACE`].
    pub adapters: SQLiteSyncAdapters,
    pub runtime: TelegramRuntime,
    pub vault: Arc<PersonVault>,
    pub key_store: Arc<InMemoryKeyStore>,
    pub sessions: Arc<SpaceSessions>,
    /// `spaces` table and member registry.
    pub spaces: Arc<SQLiteSpaceRepository>,
    pub crypto: Arc<SpaceCrypto>,
    pub engine: Arc<SyncEngine>,
    pub writer: SpaceWriter,
    pub clock: Arc<SyncClock>,
    /// This person's member keys at version 1 (what `install` stores).
    pub keys: MemberKeys,
}

/// A device of `user_id`, signed in with their phone, with a personal vault context (layout and keyring in memory
/// only) and the personal capture marker set, so change capture runs.
pub async fn make_person(root: &Path, cloud_dir: &Path, name: &str, user_id: i64, clock: &Arc<SyncClock>) -> Person {
    let dir = root.join(name);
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
    let adapters = SQLiteSyncAdapters::create(
        db.clone(),
        clock.clone(),
        SQLiteSyncAdaptersOptions {
            space_id: SPACE.to_string(),
            vector_dimensions: Some(8),
            now_ms,
            now,
            ..Default::default()
        },
    );
    let key_store = Arc::new(InMemoryKeyStore::default());
    let runtime = create_fake_telegram_runtime(
        cloud_dir,
        key_store.clone(),
        FakeTelegramRuntimeOptions {
            options: Some(FakeTelegramOptions {
                device_model: name.to_string(),
                poll_interval_seconds: 0.01,
                account: user_id.to_string(),
                ..FakeTelegramOptions::default()
            }),
            ..Default::default()
        },
    );
    runtime.account.start_phone_login(phone(user_id)).await.unwrap();
    let status = runtime.account.submit_code(FAKE_LOGIN_CODE).await.unwrap();
    assert!(status.authorized(), "{name} signs in");

    // The personal vault: in memory, never synced by these tests.
    let identity = crypto().generate_device_identity();
    let personal_id = format!("vlt_{name}");
    let personal_layout = VaultLayout {
        vault_id: personal_id.clone(),
        files_channel_id: -1,
        sync_channel_id: -2,
        inbox_channel_id: 0,
    };
    let inner = Arc::new(FakeVaultSession::new(runtime.clone(), identity.clone()));
    inner
        .install(&personal_layout, &crypto().generate_keyring(&personal_id).unwrap())
        .await
        .unwrap();
    let vault = Arc::new(PersonVault {
        inner,
        account: TelegramAccount::new(user_id, display_name(user_id)),
    });
    // Change capture needs the personal attach marker (device-wide `sync_state["capture"]`).
    let marker = json!({"vault_id": personal_id, "device_id": identity.device_id}).to_string();
    let at = clock.now();
    db.transaction(|session| {
        put_state(session.conn(), CAPTURE, &marker, &at, PERSONAL_SPACE_ID)
            .map_err(|error| DbError::invalid(error.message))
    })
    .unwrap();

    let spaces = Arc::new(SQLiteSpaceRepository::new(db.clone()));
    let sessions = Arc::new(SpaceSessions::with_shared(
        vault.clone(),
        SharedSessionDeps {
            key_store: key_store.clone(),
            spaces: spaces.clone(),
            registry: spaces.clone(),
            clock: clock.clone(),
        },
    ));
    let space_crypto = space_crypto();
    let engine = Arc::new(SyncEngine::new(
        SyncEngineDeps {
            vault: vault.clone(),
            transport: runtime.transport.clone(),
            crypto: crypto(),
            outbox: adapters.outbox.clone(),
            state: adapters.state.clone(),
            applier: adapters.applier.clone(),
            snapshots: adapters.snapshots.clone(),
            hlc: adapters.hlc.clone(),
            holds: adapters.holds.clone(),
            publisher: adapters.publisher.clone(),
            devices: Arc::new(SQLiteDeviceRepository::new(db.clone())),
            clock: clock.clone(),
        },
        SyncEngineOptions {
            policy: test_policy(),
            shared: Some(SharedSpaceSync {
                sessions: sessions.clone(),
                crypto: space_crypto.clone(),
                registry: spaces.clone(),
                spaces: spaces.clone(),
                on_membership_changed: None,
                social: Some(Arc::new(
                    bento_adapters::repositories::space_social::SQLiteSpaceSocial::new(db.clone()),
                )),
            }),
            ..SyncEngineOptions::default()
        },
    ));
    let writer = SpaceWriter::new(SpaceWriterDeps {
        crypto: space_crypto.clone(),
        vault_crypto: crypto(),
        transport: runtime.transport.clone(),
        registry: spaces.clone(),
        applier: adapters.applier.clone(),
        outbox: adapters.outbox.clone(),
        hlc: adapters.hlc.clone(),
        clock: clock.clone(),
        sessions: sessions.clone(),
        state: adapters.state.clone(),
        on_membership_changed: None,
    });
    let keys = space_crypto.generate_member_keys(1);
    Person {
        name: name.to_string(),
        user_id,
        dir,
        db,
        adapters,
        runtime,
        vault,
        key_store,
        sessions,
        spaces,
        crypto: space_crypto,
        engine,
        writer,
        clock: clock.clone(),
        keys,
    }
}

impl Person {
    pub fn device_id(&self) -> String {
        self.vault.inner.identity.device_id.clone()
    }

    pub fn sign_pub(&self) -> Vec<u8> {
        self.crypto.sign_public_key(&self.keys).unwrap()
    }

    pub fn box_pub(&self) -> Vec<u8> {
        self.crypto.box_public_key(&self.keys).unwrap()
    }

    pub fn assets(&self) -> Arc<SQLiteAssetRepository> {
        Arc::new(SQLiteAssetRepository::new(self.db.clone()))
    }

    /// The mounted space context (keyring and member keys from the key store).
    pub async fn context(&self) -> VaultContext {
        self.sessions.require(SPACE).await.unwrap()
    }

    pub async fn epoch(&self) -> i64 {
        self.context().await.keyring.current_epoch
    }

    pub async fn sync(&self) {
        self.engine.sync_once(self.context().await, true).await.unwrap();
    }

    pub async fn prepare(&self) -> VaultContext {
        self.engine.prepare(self.context().await).await.unwrap()
    }

    pub async fn push(&self) -> i64 {
        let context = self.prepare().await;
        self.engine.flush(&context, true, None).await.unwrap()
    }

    pub async fn pull(&self) -> PullResult {
        self.try_pull().await.unwrap()
    }

    pub async fn try_pull(&self) -> Result<PullResult, DomainError> {
        let context = self.prepare().await;
        Ok(self.engine.pull(context).await?.1)
    }

    /// The grant `install` takes for this person (same keyring for everybody).
    pub fn grant(
        &self,
        layout: &VaultLayout,
        keyring: &VaultKeyring,
        owner: &OwnerKeys,
        at: DateTime<Utc>,
    ) -> SpaceGrant {
        SpaceGrant {
            space_id: SPACE.to_string(),
            files_channel_id: layout.files_channel_id,
            sync_channel_id: layout.sync_channel_id,
            keyring: keyring.clone(),
            user_id: self.user_id,
            member: self.keys.clone(),
            role: if self.user_id == owner.user_id {
                SpaceRole::Owner
            } else {
                SpaceRole::Member
            },
            name: Some("Familia".into()),
            color: Some("green".into()),
            created_at: at,
            joined_at: at,
            owner: owner.clone(),
        }
    }

    // Library rows of the shared space

    pub fn new_asset(&self, asset_id: &str, filename: &str) -> Asset {
        let now = self.clock.now();
        let asset = Asset::new(
            asset_id,
            AssetKind::Image,
            AssetMode::Photos,
            None,
            filename,
            AssetMetadata {
                taken_at: Some(now),
                ..AssetMetadata::new(filename, "image/jpeg", 1234, sha256_hex(asset_id)).unwrap()
            },
            ProcessingState::Indexed,
            false,
            now,
            now,
        )
        .unwrap();
        Asset {
            space_id: SPACE.to_string(),
            ..asset
        }
    }

    /// Adds an asset of the shared space with its remote original (assets are published only with one), and checks
    /// change capture queued it in the space's outbox.
    pub async fn add_asset(&self, asset_id: &str, filename: &str) -> Asset {
        let asset = self.new_asset(asset_id, filename);
        self.assets().add(&asset).await.unwrap();
        let blob_id = format!("blob_{asset_id}");
        let files_channel = self.count(&format!("SELECT files_channel_id FROM spaces WHERE id = '{SPACE}'"));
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
            space_id: SPACE.to_string(),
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
        let queued = self.count(&format!(
            "SELECT count(*) FROM sync_outbox WHERE space_id = '{SPACE}' AND entity = 'asset' \
             AND entity_id = '{asset_id}'"
        ));
        assert!(
            queued >= 1,
            "{}: the asset op lands in the shared space's outbox",
            self.name
        );
        asset
    }

    /// Trash (`deleted = true`) or restore an asset with a captured update (the repository's `get` hides trashed
    /// assets, so a restore cannot go through it).
    pub async fn set_trashed(&self, asset_id: &str, deleted: bool) {
        use rusqlite::types::Value as SqlValue;
        let now = to_db_datetime(&self.clock.now());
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

    pub fn has_asset(&self, asset_id: &str) -> bool {
        self.count(&format!("SELECT count(*) FROM assets WHERE id = '{asset_id}'")) == 1
    }

    pub fn is_trashed(&self, asset_id: &str) -> bool {
        self.count(&format!(
            "SELECT count(*) FROM assets WHERE id = '{asset_id}' AND deleted_at IS NOT NULL"
        )) == 1
    }

    /// `(added_by_user_id, deleted_by_user_id)` of an asset, `None` when the row is missing.
    pub fn attribution(&self, asset_id: &str) -> Option<(Option<i64>, Option<i64>)> {
        let rows = query_rows(
            &self.db,
            &format!("SELECT added_by_user_id, deleted_by_user_id FROM assets WHERE id = '{asset_id}'"),
        );
        rows.into_iter().next().map(|row| (row[0].as_i64(), row[1].as_i64()))
    }

    /// Delete one row in a captured session (a purge op). `table` and `where_sql` are trusted.
    pub fn purge(&self, table: &str, where_sql: &str) {
        let deleted = self
            .db
            .transaction(|session| session.delete_where(table, where_sql, &[]))
            .unwrap();
        assert_eq!(deleted, 1, "{table} WHERE {where_sql}");
    }

    pub fn count(&self, sql: &str) -> i64 {
        self.db
            .with_conn(|conn| conn.query_row(sql, [], |row| row.get(0)).map_err(DbError::from))
            .unwrap()
    }

    // Space sync state and registry

    pub async fn state_int(&self, key: &str) -> i64 {
        self.adapters
            .state
            .get_value(key)
            .await
            .unwrap()
            .filter(|value| !value.is_empty())
            .map(|value| value.parse().unwrap())
            .unwrap_or(0)
    }

    pub async fn skipped_messages(&self) -> i64 {
        self.state_int(SKIPPED_MESSAGES).await
    }

    pub async fn skipped_ops(&self) -> i64 {
        self.state_int(SKIPPED_OPS).await
    }

    /// `reason` of `last_skipped`.
    pub async fn last_skipped_reason(&self) -> Option<String> {
        let raw = self.adapters.state.get_value(LAST_SKIPPED).await.unwrap()?;
        let value: Value = serde_json::from_str(&raw).unwrap();
        value.get("reason").and_then(Value::as_str).map(str::to_string)
    }

    /// User ids of the active members (neither removed nor left), sorted.
    pub async fn active_members(&self) -> Vec<i64> {
        let mut ids: Vec<i64> = self
            .spaces
            .members(SPACE, false)
            .await
            .unwrap()
            .into_iter()
            .filter(|member| member.removed_at.is_none() && member.left_at.is_none())
            .map(|member| member.user_id)
            .collect();
        ids.sort_unstable();
        ids
    }

    pub async fn member(&self, user_id: i64) -> Option<MemberRecord> {
        self.spaces.member(SPACE, user_id).await.unwrap()
    }

    pub async fn sync_messages(&self, layout: &VaultLayout, kind: SyncMessageKind) -> Vec<i64> {
        self.runtime
            .transport
            .list_sync_messages(layout, 0, 1000)
            .await
            .unwrap()
            .into_iter()
            .filter(|message| message.kind == kind)
            .map(|message| message.message_id)
            .collect()
    }

    pub async fn download(&self, layout: &VaultLayout, message_id: i64) -> Vec<u8> {
        self.runtime
            .transport
            .download_sync_document(layout, message_id, None)
            .await
            .unwrap()
    }
}

/// Push everything pending on every person, then pull on every person.
pub async fn exchange(people: &[&Person]) {
    for person in people {
        person.push().await;
    }
    for person in people {
        person.pull().await;
    }
}

// Telegram layout ----------------------------------------------------------------------------------------------

/// What the owner's `create` does on Telegram: two broadcast channels created by `owner`, the others invited and
/// promoted with `post_messages` only.
pub fn space_layout(cloud_dir: &Path, owner: i64, members: &[i64]) -> VaultLayout {
    let cloud = FakeTelegramCloud::new(cloud_dir);
    let channel = |title: &str, role: &str| {
        let about = format!("bento:v1:space-{role}:{SPACE}\n{ABOUT_LINE}");
        let chat = cloud.create_channel(title, &about, true, Some(owner)).unwrap();
        cloud.invite_to_channel(chat.id, members, Some(owner)).unwrap();
        let rights = FakeAdminRights {
            post: true,
            ..FakeAdminRights::default()
        };
        for member in members {
            cloud.edit_admin(chat.id, *member, Some(&rights), Some(owner)).unwrap();
        }
        chat.id
    };
    let files = channel(FILES_TITLE, "files");
    let sync = channel(SYNC_TITLE, "sync");
    VaultLayout {
        vault_id: SPACE.to_string(),
        files_channel_id: files,
        sync_channel_id: sync,
        inbox_channel_id: 0,
    }
}

// The family ---------------------------------------------------------------------------------------------------

pub struct Family {
    pub root: PathBuf,
    pub cloud_dir: PathBuf,
    pub clock: Arc<SyncClock>,
    pub layout: VaultLayout,
    /// The genesis keyring (epoch 1).
    pub keyring: VaultKeyring,
    pub owner: OwnerKeys,
    pub created_at: DateTime<Utc>,
    pub ana: Person,
    pub carlos: Person,
    pub beto: Person,
}

impl Family {
    pub fn people(&self) -> [&Person; 3] {
        [&self.ana, &self.carlos, &self.beto]
    }

    pub async fn exchange(&self) {
        exchange(&self.people()).await;
    }

    /// Another device of `person`, with the same member keys and the current keyring installed (what the personal
    /// `space_membership` entity delivers).
    pub async fn new_device_of(&self, person: &Person, name: &str) -> Person {
        let mut device = make_person(&self.root, &self.cloud_dir, name, person.user_id, &self.clock).await;
        device.keys = person.keys.clone();
        let keyring = person.context().await.keyring;
        device
            .sessions
            .install(&device.grant(&self.layout, &keyring, &self.owner, self.created_at))
            .await
            .unwrap();
        device
    }
}

/// Ana creates the space (channels, keyring, genesis), adds Carlos and Beto, and everybody syncs to convergence:
/// three active members on every device.
pub async fn setup_family(root: &Path) -> Family {
    setup_family_of(root, &[CARLOS, BETO]).await
}

/// [`setup_family`] with only `admitted` added by Ana (the others are signed in and in the channels, not mounted).
pub async fn setup_family_of(root: &Path, admitted: &[i64]) -> Family {
    let clock = SyncClock::new();
    let cloud_dir = root.join("cloud");
    let ana = make_person(root, &cloud_dir, "ana", ANA, &clock).await;
    let carlos = make_person(root, &cloud_dir, "carlos", CARLOS, &clock).await;
    let beto = make_person(root, &cloud_dir, "beto", BETO, &clock).await;
    let layout = space_layout(&cloud_dir, ANA, &[CARLOS, BETO]);
    let keyring = crypto().generate_keyring(SPACE).unwrap();
    let owner = OwnerKeys {
        user_id: ANA,
        key_version: 1,
        keys: BTreeMap::from([(1, ana.sign_pub())]),
    };
    let created_at = clock.now();
    let mounted = |person: &&Person| person.user_id == ANA || admitted.contains(&person.user_id);
    for person in [&ana, &carlos, &beto].into_iter().filter(mounted) {
        person
            .sessions
            .install(&person.grant(&layout, &keyring, &owner, created_at))
            .await
            .unwrap();
        // Attach first: capture on, initial publish (empty) done, bootstrap with no header.
        person.prepare().await;
    }

    let context = ana.context().await;
    let genesis = ana
        .writer
        .genesis_ops(
            &context,
            "Familia",
            "green",
            created_at,
            display_name(ANA),
            Some("anademo"),
        )
        .await
        .unwrap();
    ana.writer.record_ops(&context, &genesis).await.unwrap();
    let mut adds = Vec::new();
    for person in [&carlos, &beto].into_iter().filter(mounted) {
        adds.push(admission_op(&ana, person).await);
    }
    ana.writer.record_ops(&context, &adds).await.unwrap();

    let family = Family {
        root: root.to_path_buf(),
        cloud_dir,
        clock,
        layout,
        keyring,
        owner,
        created_at,
        ana,
        carlos,
        beto,
    };
    let people: Vec<&Person> = family.people().into_iter().filter(mounted).collect();
    let mut expected: Vec<i64> = people.iter().map(|person| person.user_id).collect();
    expected.sort_unstable();
    exchange(&people).await;
    for person in people {
        assert_eq!(
            person.active_members().await,
            expected,
            "{} sees the family",
            person.name
        );
        assert_eq!(person.skipped_messages().await, 0, "{} skipped nothing", person.name);
        assert_eq!(person.skipped_ops().await, 0, "{} refused nothing", person.name);
    }
    family
}

/// The owner's op that adds `person` with their version 1 keys.
pub async fn admission_op(owner: &Person, person: &Person) -> SyncOperation {
    let username = match person.user_id {
        CARLOS => "carlosruiz",
        _ => "betogomez",
    };
    owner
        .writer
        .add_member_op(
            &owner.context().await,
            person.user_id,
            display_name(person.user_id),
            Some(username),
            &person.sign_pub(),
            &person.box_pub(),
            1,
            owner.clock.now(),
        )
        .await
        .unwrap()
}

// Raw ops, forged batches and keys messages --------------------------------------------------------------------

pub fn hlc(clock: &SyncClock, device_id: &str) -> String {
    format!("{:016}-000000-{device_id}", clock.now_ms())
}

pub fn raw_op(
    entity: SyncEntity,
    entity_id: &str,
    kind: SyncOpKind,
    fields: Value,
    hlc: &str,
    device: &str,
) -> SyncOperation {
    SyncOperation {
        op_id: uuid::Uuid::new_v4().to_string(),
        hlc: hlc.to_string(),
        device_id: device.to_string(),
        entity,
        entity_id: entity_id.to_string(),
        kind,
        fields: fields.as_object().cloned().unwrap_or_default(),
    }
}

/// Synced fields of a new asset.
pub fn asset_fields(filename: &str, at: DateTime<Utc>) -> Value {
    let iso = at.to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
    json!({
        "kind": "image",
        "mode": "photos",
        "folder_id": null,
        "filename": filename,
        "original_filename": filename,
        "mime_type": "image/jpeg",
        "size_bytes": 10,
        "sha256": "a".repeat(64),
        "favorite": false,
        "created_at": iso,
        "deleted_at": null,
    })
}

/// A signed, sealed batch posted with `poster`'s Telegram account, bypassing its outbox. The frame claims
/// `(user_id, keys.key_version)` and is signed with `keys`, sealed under `keyring`; with `corrupt` one signature byte
/// is flipped after signing.
#[allow(clippy::too_many_arguments)]
pub async fn post_signed_batch(
    poster: &Person,
    layout: &VaultLayout,
    keyring: &VaultKeyring,
    user_id: i64,
    keys: &MemberKeys,
    operations: Vec<SyncOperation>,
    corrupt: bool,
) -> i64 {
    let batch = SyncBatch {
        batch_id: uuid::Uuid::new_v4().to_string(),
        device_id: poster.device_id(),
        ops: operations,
    };
    let aad = SPACE.as_bytes();
    let mut envelope = poster
        .crypto
        .seal_signed_json(
            keyring,
            SealPurpose::Sync,
            &Value::Object(batch.to_dict()),
            aad,
            SPACE,
            user_id,
            keys,
        )
        .unwrap();
    if corrupt {
        let vault = crypto();
        let plaintext = vault.open(keyring, SealPurpose::Sync, &envelope, aad).unwrap();
        let frame = parse_signed(&plaintext).unwrap();
        let mut signature = frame.signature.clone();
        signature[0] ^= 0x01;
        let framed = frame_signed(frame.user_id, frame.key_version, &signature, &frame.payload).unwrap();
        envelope = vault.seal(keyring, SealPurpose::Sync, &framed, aad).unwrap();
    }
    poster
        .runtime
        .transport
        .post_sync_document(layout, SyncMessageKind::Batch, &envelope)
        .await
        .unwrap()
        .message_id
}

/// A `space-keys` document built by hand: `keyring` granted to each `(user_id, key_version, box_pub)`, signed with
/// `sender_keys` as `(sender, sender_keys.key_version)`.
pub fn keys_document(
    sender: i64,
    sender_keys: &MemberKeys,
    keyring: &VaultKeyring,
    rekey: Option<&Rekey>,
    removed_user_ids: &[i64],
    grantees: &[(i64, i64, Vec<u8>)],
) -> Vec<u8> {
    let committed = &keyring.keys[&keyring.current_epoch];
    keys_document_committing(
        sender,
        sender_keys,
        keyring,
        committed,
        rekey,
        removed_user_ids,
        grantees,
    )
}

/// [`keys_document`] that commits to `committed` instead of the granted key: accepted by everyone, opened by nobody.
pub fn keys_document_committing(
    sender: i64,
    sender_keys: &MemberKeys,
    keyring: &VaultKeyring,
    committed: &[u8],
    rekey: Option<&Rekey>,
    removed_user_ids: &[i64],
    grantees: &[(i64, i64, Vec<u8>)],
) -> Vec<u8> {
    let crypto = space_crypto();
    let epoch = keyring.current_epoch;
    let plaintext = keyring_bytes(keyring);
    let aad = keys_grant_aad(SPACE, epoch);
    let grants: BTreeMap<i64, KeysGrant> = grantees
        .iter()
        .map(|(user_id, key_version, box_pub)| {
            let sealed = crypto.seal_for_member(box_pub, &plaintext, &aad).unwrap();
            (
                *user_id,
                KeysGrant {
                    key_version: *key_version,
                    sealed,
                },
            )
        })
        .collect();
    let mut document = SpaceKeysMessage::unsigned_document(
        SPACE,
        epoch,
        (sender, sender_keys.key_version),
        rekey,
        removed_user_ids,
        &grants,
        &bento_domain::space_crypto::key_commitment(SPACE, epoch, committed),
    );
    let signature = crypto.sign(sender_keys, &document_signing_message(&document)).unwrap();
    document.insert(
        SIG_FIELD.into(),
        Value::from(bento_domain::sync_codec::b64url_encode(&signature)),
    );
    let bytes = canonical_json(&Value::Object(document));
    // It must at least parse: the tests are about what receivers refuse, not about malformed documents.
    SpaceKeysMessage::parse(&bytes).unwrap();
    bytes
}

/// A re-key of `user_id` to `new_keys` with a valid proof.
pub fn rekey_for(user_id: i64, new_keys: &MemberKeys) -> Rekey {
    let crypto = space_crypto();
    let sign_pub = crypto.sign_public_key(new_keys).unwrap();
    let box_pub = crypto.box_public_key(new_keys).unwrap();
    let proof = crypto
        .sign(
            new_keys,
            &rekey_proof_message(SPACE, user_id, new_keys.key_version, &sign_pub, &box_pub),
        )
        .unwrap();
    Rekey {
        key_version: new_keys.key_version,
        sign_pub,
        box_pub,
        proof,
    }
}

pub async fn post_keys(poster: &Person, layout: &VaultLayout, document: &[u8]) -> i64 {
    poster
        .runtime
        .transport
        .post_sync_document(layout, SyncMessageKind::Keys, document)
        .await
        .unwrap()
        .message_id
}
