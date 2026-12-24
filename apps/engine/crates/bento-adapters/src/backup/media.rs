//! Phone-media backup adapters, streaming hash/staging and the SQL queries
//! behind dedupe and "Liberar espacio".

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use bento_domain::backup::{BackupFile, BackupFileState};
use bento_domain::errors::DomainError;
use bento_domain::file_io::IO_CHUNK_BYTES;
use bento_domain::filenames::sanitize_filename;
use bento_domain::spaces::SpaceScope;
use bento_domain::storage::{BlobKind, StorageBackend};
use chrono::{DateTime, Utc};
use rusqlite::types::Value;

use super::repositories::{FILE_COLUMNS, IN_CHUNK, query_files};
use super::sql::{DbExt, db_err, opt_time, placeholders, sql_err, text_values, to_db_time};
use crate::db::Database;
use crate::repositories::space_filter::{ORIGINAL_OF_ITS_ASSET, added_by_me, in_live_folder, in_scope};
use crate::storage::make_temp_file;

/// Reads a content stream once per call; staged copies land next to the blob store (same volume).
#[derive(Debug, Clone)]
pub struct LocalMediaStaging {
    staging_dir: PathBuf,
}

impl LocalMediaStaging {
    pub fn new(staging_dir: impl Into<PathBuf>) -> Self {
        Self {
            staging_dir: staging_dir.into(),
        }
    }

    pub fn stage(&self, stream: &mut dyn Read, filename: &str) -> io::Result<PathBuf> {
        Ok(self.stage_hashing(stream, filename)?.0)
    }

    /// Copy the stream into a staging file while hashing it: one read of the source.
    pub fn stage_hashing(&self, stream: &mut dyn Read, filename: &str) -> io::Result<(PathBuf, String)> {
        use sha2::{Digest, Sha256};

        std::fs::create_dir_all(&self.staging_dir)?;
        let sanitized = sanitize_filename(filename);
        let name = if sanitized.is_empty() {
            "media".to_owned()
        } else {
            sanitized
        };
        let suffix: String = file_suffix(&name).chars().take(16).collect();
        let (mut target, path) = make_temp_file(&self.staging_dir, "phone-", &suffix)?;
        let mut digest = Sha256::new();
        let mut buffer = vec![0_u8; IO_CHUNK_BYTES as usize];
        let copied = (|| -> io::Result<()> {
            loop {
                let read = match stream.read(&mut buffer) {
                    Ok(0) => return Ok(()),
                    Ok(read) => read,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => return Err(err),
                };
                digest.update(&buffer[..read]);
                target.write_all(&buffer[..read])?;
            }
        })();
        drop(target);
        if let Err(err) = copied {
            let _ = std::fs::remove_file(&path);
            return Err(err);
        }
        Ok((path, hex::encode(digest.finalize())))
    }
}

/// `PurePath(name).suffix`: the last `.ext` unless the dot leads the name or ends it.
fn file_suffix(name: &str) -> &str {
    let base = Path::new(name)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(name);
    match base.rfind('.') {
        Some(index) if index > 0 && index < base.len() - 1 => &base[index..],
        _ => "",
    }
}

pub struct SQLiteMediaBackupCatalog {
    db: Database,
}

/// Items of this person. One without an author counts only while its creation waits in this device's outbox: an owner's
/// snapshot, or a batch that could not be opened, may leave such rows of other people too.
fn own_original() -> String {
    format!(
        "({} OR (assets.added_by_user_id IS NULL AND (assets.space_id, assets.id) IN \
         (SELECT space_id, entity_id FROM sync_outbox WHERE entity = 'asset' \
         AND json_extract(fields, '$.created_at') IS NOT NULL)))",
        added_by_me("assets")
    )
}

impl SQLiteMediaBackupCatalog {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn done_media_files(&self, source_ids: &[String]) -> Result<Vec<BackupFile>, DomainError> {
        if source_ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "SELECT {FILE_COLUMNS} FROM backup_files WHERE source_id IN ({}) AND state = ? \
             AND source_key IS NOT NULL AND asset_id IS NOT NULL",
            placeholders(source_ids.len())
        );
        let mut params = text_values(source_ids);
        params.push(Value::Text(BackupFileState::Done.as_str().to_owned()));
        self.db.read(|conn| query_files(conn, &sql, &params))
    }

    /// Live assets of `scope` whose original is in the cloud: one of a space that ended does not vouch for a file, nor
    /// one inside a folder that is in the trash, nor one whose message was deleted from the cloud, nor one another
    /// member of a shared space added: only their word says what is in it.
    pub async fn verified_originals(
        &self,
        asset_ids: &[String],
        scope: &SpaceScope,
    ) -> Result<HashMap<String, String>, DomainError> {
        let mut verified = HashMap::new();
        let own_original = own_original();
        for chunk in asset_ids.chunks(IN_CHUNK) {
            let sql = format!(
                "SELECT assets.id, assets.sha256 FROM assets JOIN blob_refs ON blob_refs.asset_id = assets.id \
                 WHERE assets.id IN ({}) AND assets.deleted_at IS NULL AND blob_refs.kind = ? \
                 AND blob_refs.backend = ? AND blob_refs.remote_deleted_at IS NULL AND {} AND {} \
                 AND {ORIGINAL_OF_ITS_ASSET} AND {own_original}",
                placeholders(chunk.len()),
                in_scope("assets", "assets", scope),
                in_live_folder("assets")
            );
            let mut params = text_values(chunk);
            params.push(Value::Text(BlobKind::Original.as_str().to_owned()));
            params.push(Value::Text(StorageBackend::Telegram.as_str().to_owned()));
            verified.extend(self.db.read(|conn| {
                let mut statement = conn.prepare(&sql).map_err(sql_err)?;
                let rows = statement
                    .query_map(rusqlite::params_from_iter(params.iter()), |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })
                    .map_err(sql_err)?
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(sql_err)?;
                Ok(rows)
            })?);
        }
        Ok(verified)
    }

    pub async fn mark_freed(&self, source_ids: &[String], media_ids: &[String]) -> Result<i64, DomainError> {
        if source_ids.is_empty() || media_ids.is_empty() {
            return Ok(0);
        }
        let freed = [("state", Value::Text(BackupFileState::Freed.as_str().to_owned()))];
        self.db.write(|conn| {
            let mut changed = 0;
            for chunk in media_ids.chunks(IN_CHUNK) {
                let where_sql = format!(
                    "source_id IN ({}) AND source_key IN ({}) AND state = ?",
                    placeholders(source_ids.len()),
                    placeholders(chunk.len())
                );
                let mut params = text_values(source_ids);
                params.extend(text_values(chunk));
                params.push(Value::Text(BackupFileState::Done.as_str().to_owned()));
                changed += conn
                    .update_where("backup_files", &freed, &where_sql, &params)
                    .map_err(db_err)?;
            }
            Ok(changed as i64)
        })
    }

    pub async fn summary(&self, since: DateTime<Utc>) -> Result<(i64, Option<DateTime<Utc>>), DomainError> {
        let since = to_db_time(&since);
        self.db.read(|conn| {
            let today: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM backup_files WHERE state = ?1 AND updated_at >= ?2",
                    rusqlite::params![BackupFileState::Done.as_str(), since],
                    |row| row.get(0),
                )
                .map_err(sql_err)?;
            let last = conn
                .query_row(
                    "SELECT MAX(updated_at) AS updated_at FROM backup_files WHERE state = ?",
                    [BackupFileState::Done.as_str()],
                    |row| opt_time(row, "updated_at"),
                )
                .map_err(sql_err)?;
            Ok((today, last))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn staging_hashes_while_copying_and_keeps_a_short_suffix() {
        let tmp = tempfile::tempdir().unwrap();
        let staging = LocalMediaStaging::new(tmp.path().join("staging"));
        let content = b"phone photo bytes".to_vec();
        let (path, digest) = staging.stage_hashing(&mut content.as_slice(), "IMG_0001.HEIC").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), content);
        assert_eq!(digest, hex::encode(Sha256::digest(&content)));
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("phone-") && name.ends_with(".HEIC"));
        assert!(path.starts_with(tmp.path().join("staging")));
    }

    #[test]
    fn staging_never_lets_the_filename_escape_the_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let staging = LocalMediaStaging::new(tmp.path().join("staging"));
        let path = staging
            .stage(&mut &b"x"[..], "../../etc/passwd.averyveryverylongextension")
            .unwrap();
        assert_eq!(path.parent().unwrap(), tmp.path().join("staging"));
        assert!(path.file_name().unwrap().to_string_lossy().len() <= "phone-".len() + 16 + 16);
    }

    struct Failing;

    impl Read for Failing {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("stream closed"))
        }
    }

    #[test]
    fn staging_removes_the_partial_file_on_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let staging = LocalMediaStaging::new(tmp.path().join("staging"));
        assert!(staging.stage(&mut Failing, "a.jpg").is_err());
        assert_eq!(std::fs::read_dir(tmp.path().join("staging")).unwrap().count(), 0);
    }

    #[test]
    fn suffix_follows_pathlib() {
        assert_eq!(file_suffix("a.tar.gz"), ".gz");
        assert_eq!(file_suffix(".bashrc"), "");
        assert_eq!(file_suffix("media"), "");
        assert_eq!(file_suffix("a."), "");
    }

    /// "Free up space" deletes what this names: only live items of the personal space or of a mounted one count.
    #[tokio::test]
    async fn only_live_originals_of_mounted_spaces_vouch_for_a_file() {
        let (_dir, db) = crate::db::test_support::migrated_database();
        db.with_conn(|conn| {
            conn.execute_batch(
                "INSERT INTO folders (id, name, created_at, updated_at, deleted_at) \
                 VALUES ('gone', 'x', '2026-01-01', '2026-01-01', '2026-01-02')",
            )?;
            for (id, space, folder, deleted, backend) in [
                ("mine", "personal", None, None, "telegram"),
                ("lost", "personal", None, None, "telegram"),
                ("family", "spc_a", None, None, "telegram"),
                ("nobody", "spc_a", None, None, "telegram"),
                ("renamed", "spc_a", None, None, "telegram"),
                ("other_bytes", "spc_a", None, None, "telegram"),
                ("theirs", "spc_a", None, None, "telegram"),
                ("sent", "spc_a", None, None, "telegram"),
                ("ended", "spc_b", None, None, "telegram"),
                ("trashed", "personal", None, Some("2026-01-02"), "telegram"),
                ("in_trash", "personal", Some("gone"), None, "telegram"),
                ("here", "personal", None, None, "local"),
            ] {
                conn.execute(
                    "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
                     processing_state, created_at, updated_at, space_id, folder_id, deleted_at) VALUES (?1, 'image', \
                     'photos', 'a.jpg', 'a.jpg', 'image/jpeg', 3, ?1, 'indexed', '2026-01-01', '2026-01-01', ?2, ?3, ?4)",
                    rusqlite::params![id, space, folder, deleted],
                )?;
                conn.execute(
                    "INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, sha256, created_at, \
                     format_version, space_id) VALUES ('b_' || ?1, ?1, ?2, 'original', ?1, 3, ?1, '2026-01-01', 1, ?3)",
                    [id, backend, space],
                )?;
            }
            conn.execute(
                "UPDATE blob_refs SET remote_deleted_at = '2026-01-02' WHERE id = 'b_lost'",
                [],
            )?;
            conn.execute_batch(
                "UPDATE assets SET added_by_user_id = 2 WHERE id = 'theirs'; \
                 UPDATE assets SET added_by_user_id = 1 WHERE id IN ('sent', 'other_bytes'); \
                 UPDATE blob_refs SET sha256 = 'x' WHERE id = 'b_other_bytes'; \
                 INSERT INTO sync_outbox (op_id, hlc, entity, entity_id, kind, fields, size_bytes, created_at, space_id) \
                 VALUES ('op_1', '1', 'asset', 'family', 'upsert', '{\"created_at\": \"2026-01-01\"}', 1, '2026-01-01', \
                 'spc_a'), ('op_2', '2', 'asset', 'renamed', 'upsert', '{\"filename\": \"b\"}', 1, '2026-01-01', 'spc_a'), \
                 ('op_3', '3', 'asset', 'nobody', 'upsert', '{\"created_at\": \"2026-01-01\"}', 1, '2026-01-01', 'spc_c'); \
                 INSERT INTO space_sync_state (space_id, key, value, updated_at) \
                 VALUES ('personal', 'vault.layout', '{\"account_user_id\": 1}', '2026-01-01');",
            )?;
            Ok(())
        })
        .unwrap();
        let catalog = SQLiteMediaBackupCatalog::new(db);
        let ids: Vec<String> = [
            "mine",
            "lost",
            "family",
            "nobody",
            "renamed",
            "other_bytes",
            "theirs",
            "sent",
            "ended",
            "trashed",
            "in_trash",
            "here",
        ]
        .map(str::to_owned)
        .to_vec();
        let found = |scope: SpaceScope| {
            let (catalog, ids) = (&catalog, &ids);
            async move {
                let mut found: Vec<String> = catalog
                    .verified_originals(ids, &scope)
                    .await
                    .unwrap()
                    .into_keys()
                    .collect();
                found.sort();
                found
            }
        };
        assert_eq!(found(SpaceScope::default()).await, ["mine"]);
        // What another member says is in the cloud does not free a file of this person. Nor does an item without an
        // author, unless this device still has its creation to send.
        assert_eq!(
            found(SpaceScope::all(["spc_a".to_owned()])).await,
            ["family", "mine", "sent"]
        );
    }
}
