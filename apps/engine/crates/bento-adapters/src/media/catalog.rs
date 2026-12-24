//! Blob-ref and thumbnail catalogs, the local blob path resolver and
//! the source materializer.
//!
//! Writes go through `Session` helpers so sync change capture sees them;
//! `pin_cipher_header` runs on the raw connection, below capture, like any raw connection statement.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use bento_domain::errors::DomainError;
use bento_domain::security::EncryptionMode;
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
use bento_ports::blob_store::BlobStorePort;
use bento_ports::repositories::ClockPort;
use rusqlite::types::Value;

use crate::backup::sql::{IN_LIST, get_blob_ref, id_list, opt_int, query_blob_refs, upsert_blob_ref};
use crate::db::engine::Database;
use crate::db::models::format_datetime;
use crate::repositories::ids::new_id;
use crate::repositories::space_filter::{BLOB_OF_ITS_SPACE, ORIGINAL_OF_ITS_ASSET};
use crate::sync::files_channel::files_channel_id;

/// Refs of one asset looked at for one this version can read.
const MAX_REFS_TRIED: usize = 8;

/// Reads only the rows of those messages: the `+` keeps SQLite from going through every blob of the space instead.
fn used_by_other_assets_sql() -> String {
    format!(
        "SELECT DISTINCT CAST(p.message_id AS INTEGER) FROM blob_parts p JOIN blob_refs b ON b.id = p.blob_ref_id \
         WHERE p.message_id {IN_LIST} AND b.id <> ? AND +b.space_id = ? AND (b.asset_id IS NULL OR b.asset_id IS NOT ?)"
    )
}

#[derive(Clone)]
pub struct SQLiteBlobRefCatalog {
    database: Database,
    clock: Arc<dyn ClockPort>,
}

impl SQLiteBlobRefCatalog {
    pub fn new(database: Database, clock: Arc<dyn ClockPort>) -> Self {
        Self { database, clock }
    }

    pub async fn add(&self, blob_ref: &BlobRef) -> Result<(), DomainError> {
        let created_at = format_datetime(&self.clock.now());
        let blob_ref = blob_ref.clone();
        self.database
            .transaction_async(move |session| upsert_blob_ref(session, &blob_ref, &created_at))
            .await
            .map_err(DomainError::from)
    }

    pub async fn get(&self, blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
        let blob_id = blob_id.to_string();
        self.database
            .with_conn_async(move |conn| Ok(get_blob_ref(conn, &blob_id)?))
            .await
            .map_err(DomainError::from)
    }

    /// Backfill the header digest of a ref synced before the field existed; a set digest is never replaced.
    ///
    /// Runs on the connection, below the session helpers, so sync capture does not turn this local check into a
    /// `blob` op.
    pub async fn pin_cipher_header(&self, blob_id: &str, cipher_header_sha256: &str) -> Result<bool, DomainError> {
        let blob_id = blob_id.to_string();
        let digest = cipher_header_sha256.to_string();
        self.database
            .with_conn_async(move |conn| {
                let changed = conn.execute(
                    "UPDATE blob_refs SET cipher_header_sha256 = ?1 WHERE id = ?2 AND cipher_header_sha256 IS NULL",
                    rusqlite::params![digest, blob_id],
                )?;
                Ok(changed > 0)
            })
            .await
            .map_err(DomainError::from)
    }

    /// The Files channel this device recorded for the space.
    pub async fn files_channel_id(&self, space_id: &str) -> Result<Option<i64>, DomainError> {
        let space_id = space_id.to_string();
        self.database
            .with_conn_async(move |conn| Ok(files_channel_id(conn, &space_id)?))
            .await
            .map_err(DomainError::from)
    }

    /// Which of these messages, of the Files channel of the ref's space, a blob of another asset names as a part.
    pub async fn used_by_other_assets(
        &self,
        blob_ref: &BlobRef,
        message_ids: &[i64],
    ) -> Result<HashSet<i64>, DomainError> {
        let ids: Vec<String> = message_ids.iter().map(i64::to_string).collect();
        let params = vec![
            id_list(&ids),
            Value::Text(blob_ref.id.clone()),
            Value::Text(blob_ref.space_id.clone()),
            blob_ref.asset_id.clone().map_or(Value::Null, Value::Text),
        ];
        self.database
            .with_conn_async(move |conn| {
                let mut statement = conn.prepare(&used_by_other_assets_sql())?;
                let rows = statement.query_map(rusqlite::params_from_iter(params), |row| row.get::<_, i64>(0))?;
                Ok(rows.collect::<Result<HashSet<_>, _>>()?)
            })
            .await
            .map_err(DomainError::from)
    }

    pub async fn latest_for_asset(&self, asset_id: &str, kind: BlobKind) -> Result<Option<BlobRef>, DomainError> {
        let params = vec![
            Value::Text(asset_id.to_string()),
            Value::Text(kind.as_str().to_string()),
        ];
        self.database
            .with_conn_async(move |conn| {
                // The newest one this version can read.
                let refs = query_blob_refs(
                    conn,
                    &format!(
                        "FROM blob_refs JOIN assets ON assets.id = blob_refs.asset_id \
                         WHERE blob_refs.asset_id = ? AND blob_refs.kind = ? AND {BLOB_OF_ITS_SPACE} \
                         AND {ORIGINAL_OF_ITS_ASSET} \
                         ORDER BY blob_refs.created_at DESC, blob_refs.id DESC LIMIT {MAX_REFS_TRIED}"
                    ),
                    &params,
                )?;
                Ok(refs.into_iter().next())
            })
            .await
            .map_err(DomainError::from)
    }
}

#[derive(Clone)]
pub struct SQLiteThumbnailCatalog {
    database: Database,
    clock: Arc<dyn ClockPort>,
    blob_refs: SQLiteBlobRefCatalog,
}

impl SQLiteThumbnailCatalog {
    pub fn new(database: Database, clock: Arc<dyn ClockPort>, blob_refs: SQLiteBlobRefCatalog) -> Self {
        Self {
            database,
            clock,
            blob_refs,
        }
    }

    pub async fn add(
        &self,
        asset_id: &str,
        blob_ref: &BlobRef,
        width: Option<i64>,
        height: Option<i64>,
    ) -> Result<(), DomainError> {
        self.blob_refs.add(blob_ref).await?;
        let values = vec![
            ("id", Value::Text(new_id("thumb"))),
            ("asset_id", Value::Text(asset_id.to_string())),
            ("blob_ref_id", Value::Text(blob_ref.id.clone())),
            ("width", opt_int(width)),
            ("height", opt_int(height)),
            ("created_at", Value::Text(format_datetime(&self.clock.now()))),
        ];
        self.database
            .transaction_async(move |session| session.insert("thumbnails", &values))
            .await
            .map_err(DomainError::from)
    }

    pub async fn latest_thumbnail_blob(&self, asset_id: &str) -> Result<Option<BlobRef>, DomainError> {
        let params = vec![Value::Text(asset_id.to_string())];
        self.database
            .with_conn_async(move |conn| {
                // `width DESC`: NULL widths sort last.
                let refs = query_blob_refs(
                    conn,
                    &format!(
                        "FROM blob_refs JOIN thumbnails ON thumbnails.blob_ref_id = blob_refs.id \
                         JOIN assets ON assets.id = thumbnails.asset_id \
                         WHERE thumbnails.asset_id = ? AND {BLOB_OF_ITS_SPACE} \
                         ORDER BY thumbnails.width DESC, thumbnails.created_at DESC, thumbnails.id DESC \
                         LIMIT {MAX_REFS_TRIED}"
                    ),
                    &params,
                )?;
                Ok(refs.into_iter().next())
            })
            .await
            .map_err(DomainError::from)
    }
}

#[derive(Debug, Clone)]
pub struct LocalBlobPathResolver {
    root_dir: PathBuf,
}

impl LocalBlobPathResolver {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        Self {
            root_dir: root_dir.into(),
        }
    }

    pub fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        if blob_ref.backend != StorageBackend::Local {
            return Err(DomainError::storage_unavailable(blob_ref.backend.as_str()));
        }
        let object_path = Path::new(&blob_ref.object_key);
        if object_path.is_absolute()
            || object_path
                .components()
                .any(|part| matches!(part, Component::ParentDir | Component::Prefix(_)))
        {
            return Err(DomainError::validation_failed("Invalid blob object key", None));
        }
        let root = resolve_lenient(&self.root_dir);
        let path = resolve_lenient(&root.join(object_path));
        if !path.starts_with(&root) {
            return Err(DomainError::validation_failed("Invalid blob object key", None));
        }
        if !path.is_file() {
            return Err(DomainError::storage_unavailable(blob_ref.backend.as_str()));
        }
        Ok(path)
    }
}

/// `Path.resolve()` (non-strict): the canonical path when it exists, else the absolute path as given.
fn resolve_lenient(path: &Path) -> PathBuf {
    match std::fs::canonicalize(path) {
        Ok(resolved) => resolved,
        Err(_) => std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()),
    }
}

/// A materialized source file. A downloaded copy lives in a private directory removed on drop.
#[derive(Debug)]
pub struct MaterializedSource {
    path: PathBuf,
    private_dir: Option<PathBuf>,
}

impl MaterializedSource {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for MaterializedSource {
    fn drop(&mut self) {
        if let Some(dir) = self.private_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

#[derive(Clone)]
pub struct BlobSourceMaterializer {
    blob_store: Arc<dyn BlobStorePort>,
    local_resolver: LocalBlobPathResolver,
    temp_dir: PathBuf,
}

impl BlobSourceMaterializer {
    pub fn new(
        blob_store: Arc<dyn BlobStorePort>,
        local_resolver: LocalBlobPathResolver,
        temp_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            blob_store,
            local_resolver,
            temp_dir: temp_dir.into(),
        }
    }

    pub async fn materialize(&self, blob_ref: &BlobRef) -> Result<MaterializedSource, DomainError> {
        if blob_ref.backend == StorageBackend::Local && blob_ref.encryption.mode == EncryptionMode::None {
            return Ok(MaterializedSource {
                path: self.local_resolver.resolve(blob_ref)?,
                private_dir: None,
            });
        }
        // A private (0700) directory per download: nobody else can plant a file or symlink at the plaintext path
        // between choosing the name and writing it, as they could with a deleted-then-reused temp file name.
        let private_dir = make_private_dir(&self.temp_dir)
            .map_err(|error| super::runtime_error(format!("Cannot create a temporary directory: {error}")))?;
        let mut materialized = MaterializedSource {
            path: private_dir.join("source.tmp"),
            private_dir: Some(private_dir),
        };
        materialized.path = self.blob_store.download(blob_ref, &materialized.path).await?;
        Ok(materialized)
    }
}

/// `tempfile.mkdtemp(prefix="source-", dir=temp_dir)`.
fn make_private_dir(parent: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(parent)?;
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    loop {
        let candidate = parent.join(format!("source-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]));
        match builder.create(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bento-cat-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn local_ref(object_key: &str) -> BlobRef {
        BlobRef::new(
            "blob_1",
            Some("asset_1".into()),
            StorageBackend::Local,
            BlobKind::Original,
            object_key,
            3,
        )
        .unwrap()
    }

    /// Asked for every blob that is deleted: with a big library it must not go through all of them.
    #[test]
    fn the_blobs_that_share_a_message_are_found_by_the_message() {
        let (_dir, db) = crate::db::test_support::migrated_database();
        let params = [
            id_list(&["7", "8"]),
            Value::Text("blob_1".into()),
            Value::Text("personal".into()),
            Value::Text("asset_1".into()),
        ];
        let plan = crate::db::test_support::query_plan(&db, &used_by_other_assets_sql(), &params);
        assert!(plan.contains("ix_blob_parts_message_id (message_id=?)"), "{plan}");
        assert!(!plan.contains("ix_blob_refs_space_id"), "{plan}");
        assert!(!plan.contains("SCAN p") && !plan.contains("SCAN b"), "{plan}");
    }

    /// What a member files under an item before that item arrives is not its original either.
    #[tokio::test]
    async fn an_original_of_a_shared_item_has_the_content_the_item_names() {
        let (_dir, db) = crate::db::test_support::migrated_database();
        let (named, other) = ("a".repeat(64), "b".repeat(64));
        db.with_conn(|conn| {
            for (id, space) in [("mine", "personal"), ("ours", "spc_a")] {
                conn.execute(
                    "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
                     processing_state, created_at, updated_at, space_id) VALUES (?1, 'image', 'photos', 'a.jpg', \
                     'a.jpg', 'image/jpeg', 3, ?3, 'indexed', '2026-01-01', '2026-01-01', ?2)",
                    [id, space, named.as_str()],
                )?;
                for (name, sha256, at) in [("named", &named, "2026-01-01"), ("other", &other, "2026-01-02")] {
                    conn.execute(
                        "INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, sha256, created_at, \
                         format_version, space_id) VALUES (?1 || '_' || ?2, ?1, 'telegram', 'original', ?2, 3, ?3, ?4, 1, ?5)",
                        [id, name, sha256.as_str(), at, space],
                    )?;
                }
            }
            Ok(())
        })
        .unwrap();
        let catalog = SQLiteBlobRefCatalog::new(
            db,
            crate::db::test_support::FixedClock::new(crate::db::test_support::now()),
        );
        for (asset_id, expected) in [("ours", "ours_named"), ("mine", "mine_other")] {
            let found = catalog.latest_for_asset(asset_id, BlobKind::Original).await.unwrap();
            assert_eq!(found.unwrap().id, expected);
        }
    }

    #[test]
    fn resolver_returns_files_under_the_root_only() {
        let root = temp_root();
        std::fs::create_dir_all(root.join("ab")).unwrap();
        std::fs::write(root.join("ab").join("blob"), b"abc").unwrap();
        let resolver = LocalBlobPathResolver::new(&root);

        let path = resolver.resolve(&local_ref("ab/blob")).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"abc");

        assert_eq!(
            resolver.resolve(&local_ref("../escape")).unwrap_err().code,
            "validation_failed"
        );
        assert_eq!(
            resolver.resolve(&local_ref("/etc/passwd")).unwrap_err().code,
            "validation_failed"
        );
        assert_eq!(
            resolver.resolve(&local_ref("ab/missing")).unwrap_err().code,
            "storage_unavailable"
        );
        std::fs::remove_dir_all(root).ok();
    }

    #[cfg(unix)]
    #[test]
    fn resolver_rejects_symlinks_that_leave_the_root() {
        let root = temp_root();
        let outside = temp_root();
        std::fs::write(outside.join("secret"), b"x").unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), root.join("link")).unwrap();
        let error = LocalBlobPathResolver::new(&root)
            .resolve(&local_ref("link"))
            .unwrap_err();
        assert_eq!(error.code, "validation_failed");
        std::fs::remove_dir_all(root).ok();
        std::fs::remove_dir_all(outside).ok();
    }

    #[cfg(unix)]
    #[test]
    fn private_dirs_are_owner_only_and_removed_on_drop() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_root();
        let dir = make_private_dir(&root).unwrap();
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        let source = MaterializedSource {
            path: dir.join("source.tmp"),
            private_dir: Some(dir.clone()),
        };
        drop(source);
        assert!(!dir.exists());
        std::fs::remove_dir_all(root).ok();
    }
}

#[async_trait::async_trait]
impl bento_ports::media::BlobRefCatalogPort for SQLiteBlobRefCatalog {
    async fn add(&self, blob_ref: &BlobRef) -> Result<(), DomainError> {
        SQLiteBlobRefCatalog::add(self, blob_ref).await
    }

    async fn latest_for_asset(&self, asset_id: &str, kind: BlobKind) -> Result<Option<BlobRef>, DomainError> {
        SQLiteBlobRefCatalog::latest_for_asset(self, asset_id, kind).await
    }
}

#[async_trait::async_trait]
impl bento_ports::media::ThumbnailCatalogPort for SQLiteThumbnailCatalog {
    async fn add(
        &self,
        asset_id: &str,
        blob_ref: &BlobRef,
        width: Option<i64>,
        height: Option<i64>,
    ) -> Result<(), DomainError> {
        SQLiteThumbnailCatalog::add(self, asset_id, blob_ref, width, height).await
    }
}

impl bento_ports::media::BlobPathResolverPort for LocalBlobPathResolver {
    fn resolve(&self, blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        LocalBlobPathResolver::resolve(self, blob_ref)
    }
}
