//! Tests of `SQLiteSpaceCleanup`: one item of every kind in the personal space and in two shared spaces, then the
//! purge of one of them. Every id and text of a space carries its tag, so what a purge leaves behind is found by
//! reading every table, including the ones added after this test was written.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::types::Value;
use tempfile::TempDir;

use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_ports::spaces::SpaceCleanupPort;

use super::SQLiteSpaceCleanup;
use crate::search::sqlite_vec::{ROWS_TABLE, vec_table_name};
use crate::sync::capture::install_change_capture_with;
use crate::sync::test_support::{TestDb, fixed_now, set_capture, ticking_ms};

const GONE: &str = "spc_GONEAAAAAAAAAAAAAAAAAA";
const KEEP: &str = "spc_KEEPAAAAAAAAAAAAAAAAAA";
const EMBEDDING_SPACE: &str = "test:model/2";
/// Columns that tie a row to a space or to an asset.
const REFERENCES: &[&str] = &["space_id", "asset_id", "blob_ref_id", "cover_asset_id", "replaced_by"];
/// Its `space_id` is the embedding space in use.
const UNRELATED: &[&str] = &["smart_search_status"];

/// One row per table of the catalog. `{space}`, `{tag}` and `{n}` (a number of its own) are replaced.
const SEED: &str = r#"
INSERT OR IGNORE INTO spaces (id, kind, role, state, created_at, updated_at)
  VALUES ('{space}', 'shared', 'member', 'active', '{at}', '{at}');
INSERT INTO folders (id, name, created_at, updated_at, space_id) VALUES ('fld_{tag}', 'Folder {tag}', '{at}', '{at}', '{space}');
INSERT INTO folders (id, name, parent_id, created_at, updated_at, space_id)
  VALUES ('fld_{tag}_child', 'Child {tag}', 'fld_{tag}', '{at}', '{at}', '{space}');
INSERT INTO assets (id, kind, mode, folder_id, filename, original_filename, mime_type, size_bytes, sha256,
    processing_state, created_at, updated_at, space_id)
  VALUES ('asset_{tag}', 'pdf', 'drive', 'fld_{tag}_child', '{tag}.pdf', '{tag}.pdf', 'application/pdf', 3, 'sha_{tag}',
    'indexed', '{at}', '{at}', '{space}');
INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, processing_state,
    created_at, updated_at, space_id, replaced_by)
  VALUES ('asset_{tag}_old', 'pdf', 'drive', '{tag}.pdf', '{tag}.pdf', 'application/pdf', 3, 'sha_{tag}_old', 'indexed',
    '{at}', '{at}', '{space}', 'asset_{tag}');
INSERT INTO albums (id, title, created_at, updated_at, cover_asset_id, space_id)
  VALUES ('alb_{tag}', 'Album {tag}', '{at}', '{at}', 'asset_{tag}', '{space}');
INSERT INTO album_assets (album_id, asset_id, created_at) VALUES ('alb_{tag}', 'asset_{tag}', '{at}');
INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, sha256, created_at, format_version, space_id)
  VALUES ('local_original_{tag}', 'asset_{tag}', 'local', 'original', 'blobs/original/{tag}', 3, 'sha_{tag}', '{at}', 1, '{space}');
INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, sha256, created_at, format_version, space_id)
  VALUES ('remote_{tag}', 'asset_{tag}', 'telegram', 'thumbnail', 'vault/{tag}', 3, 'thumb_{tag}', '{at}', 2, '{space}');
INSERT INTO blob_refs (id, backend, kind, object_key, size_bytes, sha256, created_at, format_version, space_id)
  VALUES ('pack_blob_{tag}', 'telegram', 'thumbnail_pack', 'vault/pack_{tag}', 3, 'pack_{tag}', '{at}', 2, '{space}');
INSERT INTO blob_parts (blob_ref_id, part_index, channel_id, message_id, size_bytes) VALUES ('remote_{tag}', 0, '-1', '1', 3);
INSERT INTO cache_entries (blob_ref_id, path, size_bytes, last_accessed_at)
  VALUES ('remote_{tag}', '{data}/cache/blobs/remote_{tag}', 3, '{at}');
INSERT INTO thumbnails (id, asset_id, blob_ref_id, created_at) VALUES ('thumb_{tag}', 'asset_{tag}', 'remote_{tag}', '{at}');
INSERT INTO thumbnail_packs (id, blob_ref_id, entry_count, created_at, space_id)
  VALUES ('pack_{tag}', 'pack_blob_{tag}', 1, '{at}', '{space}');
INSERT INTO thumbnail_pack_entries (pack_id, asset_id, width, height, format, payload_offset, byte_offset, byte_length)
  VALUES ('pack_{tag}', 'asset_{tag}', 1, 1, 'webp', 0, 0, 1);
INSERT INTO asset_text (id, asset_id, source, text, created_at, updated_at)
  VALUES ('text_{tag}', 'asset_{tag}', 'ocr', 'Text {tag}', '{at}', '{at}');
INSERT INTO pdf_pages (id, asset_id, page_number, text, created_at) VALUES ('page_{tag}', 'asset_{tag}', 1, '{tag}', '{at}');
INSERT INTO ocr_blocks (id, asset_id, text, created_at) VALUES ('ocr_{tag}', 'asset_{tag}', '{tag}', '{at}');
INSERT INTO asset_ocr_checks (asset_id, checked_at) VALUES ('asset_{tag}', '{at}');
INSERT INTO asset_sources (asset_id, device_id, kind, label, added_at)
  VALUES ('asset_{tag}', 'dev_{n}', 'folder', 'Source {tag}', '{at}');
INSERT INTO playback_copies (asset_id, state, attempts, updated_at) VALUES ('asset_{tag}', 'skipped', 0, '{at}');
INSERT INTO asset_dhashes (asset_id, dhash, computed_at) VALUES ('asset_{tag}', {n}, '{at}');
INSERT INTO asset_faces (asset_id, model, record, face_count, updated_at) VALUES ('asset_{tag}', 'm', '{}', 0, '{at}');
INSERT INTO asset_pets (asset_id, model, record, pet_count, updated_at) VALUES ('asset_{tag}', 'm', '{}', 0, '{at}');
INSERT INTO face_labels (asset_id, idx, person_id, verdict) VALUES ('asset_{tag}', 0, 'person_{tag}', 'is');
INSERT INTO face_groups (asset_id, idx, group_id, quality, box) VALUES ('asset_{tag}', 0, 'grp_{tag}', 1.0, '[0,0,1,1]');
INSERT INTO asset_fts (asset_id, title, text, metadata) VALUES ('asset_{tag}', '{tag}', 'Text {tag}', '');
INSERT INTO asset_fts (asset_id, title, text, metadata) VALUES ('purged_{tag}', '{tag}', 'Text {tag}', '');
INSERT INTO asset_embeddings (id, asset_id, provider, vector_ref, dimensions, created_at, space_id)
  VALUES ('emb_{tag}', 'asset_{tag}', 'test', 'ref', 2, '{at}', 'test:model/2');
INSERT INTO asset_embedding_chunks (space_id, asset_id, chunk_no, vector, created_at)
  VALUES ('test:model/2', 'asset_{tag}', 0, x'0000803f00000040', '{at}');
INSERT INTO jobs (id, type, status, priority, payload, max_attempts, asset_id, created_at, updated_at)
  VALUES ('job_{tag}_asset', 'ocr', 'queued', 3, '{"asset_id": "asset_{tag}"}', 5, 'asset_{tag}', '{at}', '{at}');
INSERT INTO jobs (id, type, status, priority, payload, max_attempts, created_at, updated_at)
  VALUES ('job_{tag}_space', 'trash_purge', 'failed', 3, '{"space_id": "{space}"}', 5, '{at}', '{at}');
INSERT INTO jobs (id, type, status, priority, payload, max_attempts, created_at, updated_at)
  VALUES ('job_{tag}_blob', 'remote_upload', 'queued', 3, '{"blob_id": "pack_blob_{tag}"}', 5, '{at}', '{at}');
INSERT INTO jobs (id, type, status, priority, payload, max_attempts, created_at, updated_at)
  VALUES ('job_{tag}_scan', 'backup_scan', 'queued', 3, '{"source_id": "src_{tag}"}', 5, '{at}', '{at}');
INSERT INTO manifest_events (id, type, entity_type, entity_id, payload, created_at)
  VALUES ('evt_{tag}_a', 'asset_created', 'asset', 'asset_{tag}', '{}', '{at}');
INSERT INTO manifest_events (id, type, entity_type, entity_id, payload, created_at)
  VALUES ('evt_{tag}_b', 'blob_stored', 'blob', 'blob_replaced_{tag}', '{"asset_id": "asset_{tag}"}', '{at}');
INSERT INTO manifest_events (id, type, entity_type, entity_id, payload, created_at)
  VALUES ('evt_{tag}_f', 'folder_created', 'folder', 'fld_{tag}', '{}', '{at}');
INSERT INTO backup_sources (id, path, label, created_at, updated_at, space_id)
  VALUES ('src_{tag}', '/home/user/{tag}', '{tag}', '{at}', '{at}', '{space}');
INSERT INTO backup_files (source_id, relative_path, size_bytes, mtime_ns, asset_id, state, updated_at, space_id)
  VALUES ('src_{tag}', '{tag}.pdf', 3, 1, 'asset_{tag}', 'done', '{at}', nullif('{space}', 'personal'));
INSERT INTO upload_sessions (id, asset_id, blob_ref_id, source_path, blob_kind, epoch, file_salt, nonce_prefix,
    segment_size, plaintext_size, ciphertext_size, completed_parts, state, created_at, updated_at, space_id)
  VALUES ('upl_{tag}', NULL, 'pack_blob_{tag}', '{data}/outside_{tag}', 'original', 1, x'00', x'00', 1, 1, 1, '[]',
    'active', '{at}', '{at}', '{space}');
INSERT INTO content_imports (id, owner, folder_id, created_at, space_id) VALUES ('imp_{tag}', 'web', 'fld_{tag}', '{at}', '{space}');
INSERT INTO content_import_items (import_id, client_index, status, asset_id) VALUES ('imp_{tag}', 0, 'done', 'asset_{tag}');
INSERT INTO inbox_items (message_id, state, asset_id, created_at, updated_at) VALUES ({n}, 'imported', 'asset_{tag}', '{at}', '{at}');
INSERT INTO takeout_imports (id, status, sources, albums, total, imported, duplicates, failed, skipped, created_at, updated_at)
  VALUES ('tki_{n}', 'completed', '[]', '[]', 1, 1, 0, 0, 0, '{at}', '{at}');
INSERT INTO takeout_import_items (import_id, idx, source_index, path, rel_path, file_name, size_bytes, kind, favorited,
    albums, status, asset_id, attempts)
  VALUES ('tki_{n}', 0, 0, 'a', 'a', 'a', 1, 'image', 0, '[]', 'imported', 'asset_{tag}', 1);
INSERT INTO sync_outbox (op_id, hlc, entity, entity_id, kind, fields, size_bytes, created_at, space_id)
  VALUES ('op_{tag}', '1', 'asset', 'asset_{tag}', 'upsert', '{}', 2, '{at}', '{space}');
INSERT INTO sync_field_clocks (space_id, entity, entity_id, field, hlc) VALUES ('{space}', 'asset', 'asset_{tag}', 'filename', '1');
INSERT INTO sync_purged (space_id, entity, entity_id, hlc, purged_at) VALUES ('{space}', 'asset', 'purged_{tag}', '1', '{at}');
INSERT INTO trash_seen (entity, entity_id, space_id, deleted_at, seen_at) VALUES ('asset', 'trashed_{tag}', '{space}', '{at}', '{at}');
INSERT INTO space_likes (space_id, asset_id, user_id, liked, hlc) VALUES ('{space}', 'asset_{tag}', {n}, 1, '1');
INSERT INTO space_comments (space_id, id, asset_id, author_user_id, text, created_hlc, text_hlc)
  VALUES ('{space}', 'cmt_{tag}', 'asset_{tag}', {n}, 'Text {tag}', '1', '1');
INSERT INTO space_social_outbox (space_id, op, created_at) VALUES ('{space}', '{}', '{at}');
INSERT INTO sync_applied_batches (space_id, batch_id, message_id, applied_at) VALUES ('{space}', 'bat_{tag}', {n}, '{at}');
INSERT INTO space_sync_state (space_id, key, value, updated_at) VALUES ('{space}', 'last_applied_message_id', '{n}', '{at}');
INSERT INTO space_events (space_id, user_id, day, kind, last_at, sample_asset_ids)
  VALUES ('{space}', 1, '2026-01-01', 'added', '{at}', '["asset_{tag}"]');
INSERT INTO space_members (space_id, user_id, name, role, sign_pub, box_pub, key_version, added_at)
  VALUES ('{space}', 1, 'Member {tag}', 'member', 'a', 'b', 1, '{at}');
INSERT INTO space_invites (id, space_id, created_at, expires_at, state) VALUES ('inv_{tag}', '{space}', '{at}', '{at}', 'open');
INSERT INTO space_invite_requests (invite_id, user_id, name, is_contact, requested_at, state)
  VALUES ('inv_{tag}', 1, 'Guest {tag}', 0, '{at}', 'pending');
INSERT INTO space_joins (id, space_id, invite_id, name, state, created_at, expires_at, updated_at)
  VALUES ('join_{tag}', '{space}', 'inv_{tag}', '{tag}', 'completed', '{at}', '{at}', '{at}');
INSERT INTO asset_embedding_vec_rows (rowid, space_id, asset_id, chunk_no) VALUES ({n}, 'test:model/2', 'asset_{tag}', 0);
"#;

struct Fixture {
    db: TestDb,
    data: TempDir,
    cleanup: SQLiteSpaceCleanup,
}

impl Fixture {
    /// The personal space and two shared ones; `GONE` has ended.
    fn new() -> Self {
        let db = TestDb::new();
        let data = tempfile::tempdir().unwrap();
        db.exec(&format!(
            "CREATE TABLE {ROWS_TABLE} (rowid INTEGER PRIMARY KEY AUTOINCREMENT, space_id TEXT NOT NULL, \
             asset_id TEXT NOT NULL, chunk_no INTEGER NOT NULL, UNIQUE (space_id, asset_id, chunk_no)); \
             CREATE VIRTUAL TABLE {} USING vec0(embedding float[2]);",
            vec_table_name(EMBEDDING_SPACE)
        ));
        let cleanup = SQLiteSpaceCleanup::new(db.db.clone(), data.path().to_path_buf());
        let fixture = Self { db, data, cleanup };
        fixture.seed(PERSONAL_SPACE_ID, "MINE", 1);
        fixture.seed(KEEP, "KEEP", 2);
        fixture.seed(GONE, "GONE", 3);
        fixture.set_state(GONE, "left");
        fixture
    }

    fn root(&self) -> PathBuf {
        std::fs::canonicalize(self.data.path()).unwrap()
    }

    fn seed(&self, space: &str, tag: &str, number: i64) {
        let sql = SEED
            .replace("{space}", space)
            .replace("{tag}", tag)
            .replace("{n}", &number.to_string())
            .replace("{at}", "2026-01-01 10:00:00.000000")
            .replace("{data}", self.root().to_str().unwrap());
        self.db.exec(&sql);
        self.db.exec(&format!(
            "INSERT INTO {} (rowid, embedding) VALUES ({number}, '[1.0, 2.0]')",
            vec_table_name(EMBEDDING_SPACE)
        ));
        let prefix = if space == PERSONAL_SPACE_ID {
            String::new()
        } else {
            format!("{space}/")
        };
        self.db.exec(&format!(
            "INSERT INTO sync_state (key, value, updated_at) VALUES ('pending_index:{prefix}bat_{tag}', \
             '{{\"index\": {{\"asset_{tag}\": {{}}}}, \"purged\": [\"purged_{tag}\"]}}', '2026-01-01 10:00:00.000000')"
        ));
        for path in self.files(tag) {
            write(&path);
        }
    }

    /// The managed files of a space.
    fn files(&self, tag: &str) -> Vec<PathBuf> {
        let (root, cache) = (self.root(), self.root().join("cache"));
        vec![
            root.join("uploads/blobs/original").join(tag),
            cache.join("blobs").join(format!("remote_{tag}")),
            // Downloaded, never registered.
            cache.join("blobs").join(format!("pack_blob_{tag}")),
            cache.join("stream").join(format!("remote_{tag}")).join("0.chunk"),
            cache.join("media").join(format!("asset_{tag}")).join("preview.webp"),
            cache.join("ocr/pdf-pages").join(format!("asset_{tag}")).join("1.png"),
        ]
    }

    /// The file an upload session reads: the person's own, outside the managed directories.
    fn outside(&self, tag: &str) -> PathBuf {
        self.root().join(format!("outside_{tag}"))
    }

    /// `<name> <state> <error> <asset> <destination>`, and `pinned`, of the files of a backup folder.
    fn backup_files(&self, tag: &str) -> Vec<String> {
        self.db.strings(&format!(
            "SELECT relative_path || ' ' || state || ' ' || coalesce(error_code, '-') || ' ' || \
             coalesce(asset_id, '-') || ' ' || coalesce(space_id, 'personal') || CASE pinned WHEN 1 THEN ' pinned' ELSE '' \
             END FROM backup_files \
             WHERE source_id = 'src_{tag}' ORDER BY relative_path"
        ))
    }

    fn set_state(&self, space: &str, state: &str) {
        self.db
            .exec(&format!("UPDATE spaces SET state = '{state}' WHERE id = '{space}'"));
    }

    /// Every row of every table but the full-text and vector internals, as text.
    fn rows(&self) -> BTreeMap<String, Vec<String>> {
        let tables = self.db.strings(&format!(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
             AND name NOT LIKE 'asset\\_fts\\_%' ESCAPE '\\' AND name NOT LIKE '{}%'",
            vec_table_name(EMBEDDING_SPACE)
        ));
        tables
            .into_iter()
            .map(|table| {
                let rows = self.db.conn(|conn| {
                    let mut statement = conn.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
                    let columns = statement.column_count();
                    statement
                        .query_map([], |row| {
                            let values = (0..columns)
                                .map(|index| row.get::<_, Value>(index).map(|value| format!("{value:?}")))
                                .collect::<Result<Vec<_>, _>>()?;
                            Ok(values.join("|"))
                        })
                        .unwrap()
                        .collect::<Result<Vec<_>, _>>()
                        .unwrap()
                });
                (table, rows)
            })
            .collect()
    }

    fn references(&self, table: &str) -> bool {
        self.db
            .strings(&format!("SELECT name FROM pragma_table_info('{table}')"))
            .iter()
            .any(|column| REFERENCES.contains(&column.as_str()))
    }

    /// Nothing of `GONE` but its row, its joins and the person's own backup folders.
    fn assert_gone(&self) {
        for (table, rows) in self.rows() {
            if ["spaces", "space_joins", "backup_sources", "backup_files"].contains(&table.as_str()) {
                continue;
            }
            for row in rows {
                assert!(
                    !row.contains("GONE") || row.contains("space_unmount") || row.contains("backup_scan"),
                    "{table} still has {row}"
                );
            }
        }
        for path in self.files("GONE") {
            assert!(!path.exists(), "{}", path.display());
        }
    }
}

fn write(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"abc").unwrap();
}

#[tokio::test]
async fn purge_leaves_nothing_of_the_space_and_everything_of_the_others() {
    let fixture = Fixture::new();
    for tag in ["MINE", "KEEP", "GONE"] {
        write(&fixture.outside(tag));
    }
    fixture.db.exec(&format!(
        "INSERT INTO jobs (id, type, status, priority, payload, max_attempts, created_at, updated_at) VALUES \
         ('job_unmount', 'space_unmount', 'running', 0, '{{\"space_id\": \"{GONE}\"}}', 5, '2026-01-01', '2026-01-01')"
    ));
    let before = fixture.rows();
    for (table, rows) in &before {
        if fixture.references(table) && !UNRELATED.contains(&table.as_str()) {
            assert!(
                rows.iter().any(|row| row.contains("GONE")),
                "{table} names a space or an asset: seed it here and purge it in `cleanup.rs`"
            );
        }
    }
    assert!(fixture.cleanup.needs_cleanup(GONE).await.unwrap());

    fixture.cleanup.purge(GONE).await.unwrap();

    fixture.assert_gone();
    assert!(!fixture.cleanup.needs_cleanup(GONE).await.unwrap());
    let after = fixture.rows();
    for (table, rows) in &before {
        // Purged faces bump the People revision so grouping runs again.
        if table == "people_meta" {
            continue;
        }
        for row in rows.iter().filter(|row| !row.contains("GONE")) {
            assert!(after[table].contains(row), "{table} lost {row}");
        }
    }
    assert_eq!(after["spaces"], before["spaces"]);
    assert_eq!(after["space_joins"], before["space_joins"]);
    // The backup folder waits for a new destination, and so do the files that were only in the space.
    assert_eq!(after["backup_sources"], before["backup_sources"]);
    assert_eq!(
        fixture.backup_files("GONE"),
        [format!("GONE.pdf skipped space_ended - {GONE}")]
    );
    assert!(after["jobs"].iter().any(|row| row.contains("job_unmount")));
    // Rows of the person's own imports stay, without the asset.
    assert_eq!(after["inbox_items"].len(), 3);
    assert_eq!(after["takeout_import_items"].len(), 3);
    for tag in ["MINE", "KEEP"] {
        for path in fixture.files(tag) {
            assert!(path.is_file(), "{}", path.display());
        }
    }
    for tag in ["MINE", "KEEP", "GONE"] {
        assert!(fixture.outside(tag).is_file(), "the person's own file is never deleted");
    }
    assert_eq!(
        fixture
            .db
            .count(&format!("SELECT COUNT(*) FROM {}", vec_table_name(EMBEDDING_SPACE))),
        2
    );
    assert_eq!(
        fixture
            .db
            .count("SELECT COUNT(*) FROM asset_fts WHERE asset_fts MATCH 'GONE'"),
        0
    );
    assert_eq!(fixture.db.count("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
}

/// Only the personal space takes them without asking. A source that goes to another shared space by now never sends it
/// what was meant for this one.
#[tokio::test]
async fn files_of_an_ended_space_go_home_or_wait_for_a_choice() {
    for destination in ["personal", KEEP] {
        let fixture = Fixture::new();
        fixture.db.exec(&format!(
            "UPDATE backup_sources SET space_id = '{destination}' WHERE id = 'src_GONE'; \
             UPDATE assets SET deleted_at = '2026-01-02' WHERE id = 'asset_GONE_old'; \
             INSERT INTO backup_files (source_id, relative_path, size_bytes, mtime_ns, asset_id, state, error_code, \
             updated_at, space_id) VALUES \
             ('src_GONE', 'deleted.pdf', 3, 1, 'asset_GONE_old', 'done', NULL, '2026-01-01', '{GONE}'), \
             ('src_GONE', 'freed.pdf', 3, 1, NULL, 'freed', NULL, '2026-01-01', '{GONE}'), \
             ('src_GONE', 'mine.pdf', 3, 1, 'asset_MINE', 'done', NULL, '2026-01-01', NULL), \
             ('src_GONE', 'old.pdf', 3, 1, NULL, 'skipped', 'before_since', '2026-01-01', '{GONE}'), \
             ('src_GONE', 'waiting.pdf', 3, 1, NULL, 'failed', 'x', '2026-01-01', '{GONE}')"
        ));

        fixture.cleanup.purge(GONE).await.unwrap();

        let expected = if destination == "personal" {
            [
                "GONE.pdf pending - - personal pinned".to_owned(),
                // Somebody deleted it: the backup does not bring it back.
                "deleted.pdf skipped - - personal pinned".to_owned(),
                format!("freed.pdf freed - - {GONE}"),
                "mine.pdf done - asset_MINE personal".to_owned(),
                "old.pdf skipped before_since - personal".to_owned(),
                "waiting.pdf pending - - personal pinned".to_owned(),
            ]
        } else {
            [
                format!("GONE.pdf skipped space_ended - {GONE}"),
                format!("deleted.pdf skipped - - {GONE}"),
                format!("freed.pdf freed - - {GONE}"),
                "mine.pdf done - asset_MINE personal".to_owned(),
                format!("old.pdf skipped before_since - {GONE}"),
                format!("waiting.pdf skipped space_ended - {GONE}"),
            ]
        };
        assert_eq!(fixture.backup_files("GONE"), expected, "{destination}");
    }
}

#[tokio::test]
async fn uploads_that_never_left_this_device_are_counted_per_space() {
    let fixture = Fixture::new();
    assert_eq!(fixture.cleanup.pending_uploads(KEEP).await.unwrap(), 1);

    let telegram = |id: &str, kind: &str| {
        format!(
            "INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, created_at, format_version, \
             space_id) VALUES ('{id}', 'asset_KEEP', 'telegram', '{kind}', '{id}', 3, '2026-01-01', 2, '{KEEP}')"
        )
    };
    fixture.db.exec(&telegram("pre_KEEP", "preview"));
    assert_eq!(fixture.cleanup.pending_uploads(KEEP).await.unwrap(), 1);
    fixture.db.exec(&telegram("orig_KEEP", "original"));
    assert_eq!(fixture.cleanup.pending_uploads(KEEP).await.unwrap(), 0);

    // What is in the trash is not missed.
    assert_eq!(fixture.cleanup.pending_uploads(GONE).await.unwrap(), 1);
    fixture
        .db
        .exec("UPDATE assets SET deleted_at = '2026-01-02' WHERE id = 'asset_GONE'");
    assert_eq!(fixture.cleanup.pending_uploads(GONE).await.unwrap(), 0);
}

#[tokio::test]
async fn purge_emits_nothing() {
    let fixture = Fixture::new();
    set_capture(&fixture.db.db, "dev_test");
    fixture.db.exec(&format!(
        "INSERT INTO space_sync_state (space_id, key, value, updated_at) SELECT '{GONE}', key, value, updated_at \
         FROM sync_state WHERE key = 'capture'"
    ));
    install_change_capture_with(&fixture.db.db, ticking_ms(), fixed_now());
    let query = "SELECT op_id FROM sync_outbox WHERE op_id <> 'op_GONE' ORDER BY seq";
    let before = fixture.db.strings(query);
    fixture.cleanup.purge(GONE).await.unwrap();
    assert_eq!(fixture.db.strings(query), before);
    assert_eq!(fixture.db.count("SELECT COUNT(*) FROM sync_outbox"), 2);
}

#[tokio::test]
async fn purge_can_be_repeated_and_resumes_after_a_partial_one() {
    let fixture = Fixture::new();
    // Killed after deleting the files, before the rows that name them.
    for path in fixture.files("GONE") {
        std::fs::remove_file(path).unwrap();
    }
    fixture.cleanup.purge(GONE).await.unwrap();
    fixture.assert_gone();
    fixture.cleanup.purge(GONE).await.unwrap();

    // Only the last step was missing, and the row of the space is already gone.
    fixture.db.exec(&format!(
        "DELETE FROM spaces WHERE id = '{GONE}'; INSERT INTO space_sync_state (space_id, key, value, updated_at) \
         VALUES ('{GONE}', 'loop', '1', '2026-01-01 10:00:00.000000')"
    ));
    assert!(fixture.cleanup.needs_cleanup(GONE).await.unwrap());
    fixture.cleanup.purge(GONE).await.unwrap();
    assert!(!fixture.cleanup.needs_cleanup(GONE).await.unwrap());
}

#[tokio::test]
async fn local_files_another_space_uses_become_its_own() {
    let fixture = Fixture::new();
    let root = fixture.root();
    let (thumbnail, original) = (
        root.join("uploads/blobs/thumbnail/shared"),
        root.join("uploads/blobs/original/shared"),
    );
    write(&thumbnail);
    write(&original);
    // The bytes are the same in both spaces, so both use one row, last stored for the space that ends.
    fixture.db.exec(&format!(
        "INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, sha256, created_at, \
         format_version, space_id) VALUES \
         ('local_thumbnail_shared', 'asset_GONE', 'local', 'thumbnail', 'blobs/thumbnail/shared', 3, 'x', \
         '2026-01-01', 1, '{GONE}'), \
         ('local_original_shared', 'asset_GONE_old', 'local', 'original', 'blobs/original/shared', 3, 'sha_KEEP_old', \
         '2026-01-01', 1, '{GONE}'); \
         INSERT INTO thumbnails (id, asset_id, blob_ref_id, created_at) \
         VALUES ('thumb_shared', 'asset_MINE', 'local_thumbnail_shared', '2026-01-01');"
    ));
    // And a cached download two rows point at.
    let cached = root.join("cache/blobs/remote_KEEP");
    fixture.db.exec(
        "UPDATE cache_entries SET path = (SELECT path FROM cache_entries WHERE blob_ref_id = 'remote_KEEP') \
         WHERE blob_ref_id = 'remote_GONE'",
    );

    fixture.cleanup.purge(GONE).await.unwrap();

    fixture.assert_gone();
    assert!(thumbnail.is_file() && original.is_file() && cached.is_file());
    assert_eq!(
        fixture.db.strings(
            "SELECT id || ' ' || asset_id || ' ' || space_id FROM blob_refs WHERE id LIKE '%shared' ORDER BY id"
        ),
        vec![
            format!("local_original_shared asset_KEEP_old {KEEP}"),
            "local_thumbnail_shared asset_MINE personal".to_owned(),
        ]
    );
    assert_eq!(
        fixture
            .db
            .strings("SELECT blob_ref_id FROM thumbnails WHERE id = 'thumb_shared'"),
        vec!["local_thumbnail_shared"]
    );
}

#[tokio::test]
async fn purge_refuses_the_personal_space_and_mounted_ones() {
    let fixture = Fixture::new();
    let before = fixture.rows();
    for space in [PERSONAL_SPACE_ID, KEEP, "", "spc_short", "all"] {
        let error = fixture.cleanup.purge(space).await.unwrap_err();
        assert_eq!(error.code, "validation_failed", "{space}");
    }
    for state in ["active", "bootstrapping", "something_newer"] {
        fixture.set_state(GONE, state);
        assert_eq!(fixture.cleanup.purge(GONE).await.unwrap_err().code, "validation_failed");
    }
    fixture.set_state(GONE, "left");
    assert_eq!(fixture.rows(), before);
    assert!(!fixture.cleanup.needs_cleanup(PERSONAL_SPACE_ID).await.unwrap());
}

#[tokio::test]
async fn local_files_with_an_id_of_the_space_go_with_it() {
    let fixture = Fixture::new();
    let sha256 = "ab".repeat(32);
    let own = |space: &str| {
        fixture
            .root()
            .join(format!("uploads/blobs/original/{space}/ab/ab/{sha256}"))
    };
    let personal = fixture.root().join(format!("uploads/blobs/original/ab/ab/{sha256}"));
    // Left by a crash between the file and its row.
    let stray = fixture
        .root()
        .join(format!("uploads/blobs/thumbnail/{GONE}/ab/ab/{sha256}"));
    for path in [&own(GONE), &own(KEEP), &personal, &stray] {
        write(path);
    }
    fixture.db.exec(&format!(
        "UPDATE assets SET sha256 = '{sha256}'; \
         INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, sha256, created_at, \
         format_version, space_id) VALUES \
         ('local_original_{GONE}_{sha256}', 'asset_GONE', 'local', 'original', \
         'blobs/original/{GONE}/ab/ab/{sha256}', 3, '{sha256}', '2026-01-01', 1, '{GONE}'), \
         ('local_original_{KEEP}_{sha256}', 'asset_KEEP', 'local', 'original', \
         'blobs/original/{KEEP}/ab/ab/{sha256}', 3, '{sha256}', '2026-01-01', 1, '{KEEP}')"
    ));

    fixture.cleanup.purge(GONE).await.unwrap();

    fixture.assert_gone();
    assert!(!own(GONE).exists() && !stray.exists());
    assert!(own(KEEP).is_file() && personal.is_file());
    assert_eq!(
        fixture.db.strings(&format!(
            "SELECT id FROM blob_refs WHERE id LIKE 'local_original_%{sha256}'"
        )),
        [format!("local_original_{KEEP}_{sha256}")]
    );
}
