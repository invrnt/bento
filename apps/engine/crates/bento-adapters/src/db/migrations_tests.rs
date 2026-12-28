//! Tests of the Alembic revision steps.
//!
//! `tests/fixtures/alembic/<revision>.sql` is a catalog built by `alembic upgrade <revision>` on an empty file and
//! dumped as SQL, frozen since (`README.md` there). Each test loads one, optionally adds rows, and
//! upgrades it with the Rust steps; schemas are compared through `sqlite_master` and the table/index/foreign key
//! pragmas against the recorded catalog at the next revision or at head.

use std::path::{Path, PathBuf};

use rusqlite::Connection;
use rusqlite::types::Value;

use super::{BASE_REVISION, MIGRATIONS};
use crate::db::engine::{ALEMBIC_HEAD, Database, DbError, current_revision, head_revision};
use crate::db::models::parse_datetime;

const TS: &str = "2026-01-01 00:00:00.000000";

fn fixture_sql(revision: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/alembic")
        .join(format!("{revision}.sql"));
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("fixture {}: {error}", path.display()))
}

/// A catalog at `revision` exactly as the recorded fixture has it, at `<dir>/data/db/bento.sqlite3` (the app layout).
fn legacy_catalog(dir: &Path, revision: &str) -> PathBuf {
    let path = dir.join("data").join("db").join("bento.sqlite3");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch(&fixture_sql(revision)).unwrap();
    path
}

/// A plain connection (foreign keys off) for seeding rows.
fn raw(path: &Path) -> Connection {
    Connection::open(path).unwrap()
}

fn rows_text(connection: &Connection, sql: &str, param: Option<&str>) -> Vec<String> {
    let mut statement = connection.prepare(sql).unwrap();
    let columns = statement.column_count();
    let mut rows = match param {
        Some(param) => statement.query([param]).unwrap(),
        None => statement.query([]).unwrap(),
    };
    let mut found = Vec::new();
    while let Some(row) = rows.next().unwrap() {
        let values: Vec<String> = (0..columns)
            .map(|index| format!("{:?}", row.get::<_, Value>(index).unwrap()))
            .collect();
        found.push(values.join("|"));
    }
    found
}

/// Statement text without trailing spaces (a whitespace-trimming hook must not break the comparison).
fn normalize(sql: Option<String>) -> String {
    sql.unwrap_or_default()
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

/// `sqlite_master` plus `table_xinfo`, `index_list`, `foreign_key_list` and `index_xinfo`, in a stable order.
fn schema(connection: &Connection) -> Vec<String> {
    let mut statement = connection
        .prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name")
        .unwrap();
    let master: Vec<(String, String, String, Option<String>)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut out = Vec::new();
    for (kind, name, table, sql) in &master {
        out.push(format!("master {kind} {name} on {table}: {}", normalize(sql.clone())));
    }
    for (kind, name, _, _) in &master {
        if kind == "table" {
            for row in rows_text(connection, "SELECT * FROM pragma_table_xinfo(?1)", Some(name)) {
                out.push(format!("column {name}: {row}"));
            }
            for row in rows_text(
                connection,
                "SELECT name, \"unique\", origin, partial FROM pragma_index_list(?1) ORDER BY name",
                Some(name),
            ) {
                out.push(format!("index {name}: {row}"));
            }
            for row in rows_text(connection, "SELECT * FROM pragma_foreign_key_list(?1)", Some(name)) {
                out.push(format!("fk {name}: {row}"));
            }
        } else if kind == "index" {
            for row in rows_text(connection, "SELECT * FROM pragma_index_xinfo(?1)", Some(name)) {
                out.push(format!("index column {name}: {row}"));
            }
        }
    }
    out
}

fn legacy_schema(revision: &str) -> Vec<String> {
    let connection = Connection::open_in_memory().unwrap();
    connection.execute_batch(&fixture_sql(revision)).unwrap();
    schema(&connection)
}

fn assert_same_schema(actual: Vec<String>, expected: Vec<String>, context: &str) {
    if actual == expected {
        return;
    }
    let missing: Vec<_> = expected.iter().filter(|line| !actual.contains(line)).collect();
    let extra: Vec<_> = actual.iter().filter(|line| !expected.contains(line)).collect();
    panic!("{context}: schema differs\nmissing: {missing:#?}\nextra: {extra:#?}");
}

fn revision_of(path: &Path) -> Option<String> {
    current_revision(&raw(path)).unwrap()
}

fn scalar<T: rusqlite::types::FromSql>(path: &Path, sql: &str) -> T {
    raw(path).query_row(sql, [], |row| row.get(0)).unwrap()
}

fn strings(path: &Path, sql: &str) -> Vec<String> {
    let connection = raw(path);
    let mut statement = connection.prepare(sql).unwrap();
    statement
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn columns(path: &Path, table: &str) -> Vec<String> {
    let connection = raw(path);
    let mut statement = connection.prepare("SELECT name FROM pragma_table_info(?1)").unwrap();
    statement
        .query_map([table], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn upgrade_file(path: &Path) {
    Database::open(path).unwrap();
}

fn revisions() -> Vec<&'static str> {
    std::iter::once(BASE_REVISION)
        .chain(MIGRATIONS.iter().map(|migration| migration.to))
        .collect()
}

// ---- schema parity ---------------------------------------------------------------------------------------------

#[test]
fn the_steps_form_one_chain_from_0001_to_the_schema_sql_head() {
    let mut expected_from = BASE_REVISION;
    for migration in MIGRATIONS {
        assert_eq!(migration.from, expected_from);
        expected_from = migration.to;
    }
    assert_eq!(head_revision(), ALEMBIC_HEAD);
    assert_eq!(ALEMBIC_HEAD, "0021_asset_dhashes");
}

#[test]
fn a_new_catalog_matches_the_head_schema_and_seed_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bento.sqlite3");
    upgrade_file(&path);
    assert_same_schema(schema(&raw(&path)), legacy_schema(ALEMBIC_HEAD), "schema.sql");
    assert_eq!(revision_of(&path).as_deref(), Some(ALEMBIC_HEAD));
    let space: Vec<String> = rows_text(
        &raw(&path),
        "SELECT id, kind, name, color, role, owner_user_id, state, notify, joined_at, ended_at FROM spaces",
        None,
    );
    assert_eq!(
        space,
        vec![r#"Text("personal")|Text("personal")|Null|Null|Text("owner")|Null|Text("active")|Integer(1)|Null|Null"#]
    );
    let created: String = scalar(&path, "SELECT created_at FROM spaces");
    assert_eq!(created.len(), "2026-12-08 18:52:13.446748".len(), "{created}");
    assert!(parse_datetime(&created).is_some());
    assert_eq!(
        scalar::<i64>(&path, "SELECT revision FROM settings_meta WHERE id = 1"),
        0
    );
    assert_eq!(
        scalar::<String>(&path, "SELECT state FROM smart_search_status WHERE id = 1"),
        "off"
    );
}

#[test]
fn every_step_yields_the_recorded_schema_of_its_revision() {
    for migration in MIGRATIONS {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(&fixture_sql(migration.from)).unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        (migration.apply)(&transaction).unwrap();
        transaction
            .execute("UPDATE alembic_version SET version_num = ?1", [migration.to])
            .unwrap();
        transaction.commit().unwrap();
        assert_same_schema(schema(&connection), legacy_schema(migration.to), migration.to);
        if migration.to != "0010_text_extraction_backfill" {
            // The comparison sees the change (0010 only queues a job).
            assert_ne!(
                legacy_schema(migration.from),
                legacy_schema(migration.to),
                "{}",
                migration.to
            );
        }
    }
}

#[test]
fn every_legacy_revision_upgrades_in_place_to_the_head_schema() {
    let head = legacy_schema(ALEMBIC_HEAD);
    for revision in revisions() {
        let dir = tempfile::tempdir().unwrap();
        let path = legacy_catalog(dir.path(), revision);
        upgrade_file(&path);
        assert_eq!(revision_of(&path).as_deref(), Some(ALEMBIC_HEAD), "{revision}");
        assert_same_schema(schema(&raw(&path)), head.clone(), revision);
        assert_eq!(strings(&path, "SELECT id FROM spaces"), vec!["personal"], "{revision}");
        assert_eq!(
            scalar::<i64>(&path, "SELECT count(*) FROM settings_meta"),
            1,
            "{revision}"
        );
        assert_eq!(
            scalar::<i64>(&path, "SELECT count(*) FROM smart_search_status"),
            1,
            "{revision}"
        );
        // Foreign keys are back on for the connections that follow.
        Database::open(&path)
            .unwrap()
            .with_conn(|conn| {
                assert_eq!(
                    conn.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0))?,
                    1
                );
                Ok(())
            })
            .unwrap();
    }
}

#[test]
fn an_unknown_revision_or_unversioned_tables_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = legacy_catalog(dir.path(), ALEMBIC_HEAD);
    raw(&path)
        .execute("UPDATE alembic_version SET version_num = '0099_from_a_newer_bento'", [])
        .unwrap();
    match Database::open(&path) {
        Err(DbError::SchemaRevision { found, expected }) => {
            assert_eq!(found.as_deref(), Some("0099_from_a_newer_bento"));
            assert_eq!(expected, ALEMBIC_HEAD);
        }
        other => panic!("unexpected {other:?}"),
    }
    raw(&path).execute("DELETE FROM alembic_version", []).unwrap();
    assert!(matches!(
        Database::open(&path),
        Err(DbError::SchemaRevision { found: None, .. })
    ));
}

#[test]
fn an_unstamped_alembic_version_table_alone_counts_as_a_new_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bento.sqlite3");
    raw(&path)
        .execute_batch("CREATE TABLE alembic_version (version_num VARCHAR(32) NOT NULL, CONSTRAINT alembic_version_pkc PRIMARY KEY (version_num))")
        .unwrap();
    upgrade_file(&path);
    assert_eq!(revision_of(&path).as_deref(), Some(ALEMBIC_HEAD));
}

#[test]
fn a_failing_step_rolls_back_whole_and_keeps_the_last_good_revision() {
    let dir = tempfile::tempdir().unwrap();
    let path = legacy_catalog(dir.path(), "0013_thumbnail_packs");
    // 0015 creates this table after its new tables and column adds: the step must fail there and undo them.
    raw(&path)
        .execute_batch("CREATE TABLE _tmp_0015_sync_purged (x INTEGER)")
        .unwrap();
    assert!(matches!(Database::open(&path), Err(DbError::Sqlite(_))));
    assert_eq!(revision_of(&path).as_deref(), Some("0014_job_abandoned_count"));
    assert!(strings(&path, "SELECT name FROM sqlite_master WHERE name = 'spaces'").is_empty());
    assert!(!columns(&path, "folders").contains(&"space_id".to_string()));
    assert!(columns(&path, "jobs").contains(&"abandoned".to_string()));

    raw(&path).execute_batch("DROP TABLE _tmp_0015_sync_purged").unwrap();
    upgrade_file(&path);
    assert_eq!(revision_of(&path).as_deref(), Some(ALEMBIC_HEAD));
}

// ---- data  ----------------------------------------------------------------

const ASSET_0001: &str = "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
     processing_state, favorite, created_at, updated_at) VALUES (?1, 'image', 'photos', ?2, ?2, 'image/jpeg', 10, ?3, \
     'indexed', 0, '2026-01-01 00:00:00', '2026-01-01 00:00:00')";

#[test]
fn table_copies_keep_rows_and_do_not_cascade_into_children() {
    // 0004 copies `blob_refs`, 0011 `assets`, 0014 `jobs`: with foreign keys on, dropping the old parent would null
    // `thumbnails.blob_ref_id` and delete `album_assets`, `asset_text`, ... rows.
    let dir = tempfile::tempdir().unwrap();
    let path = legacy_catalog(dir.path(), "0003_versioned_settings");
    let connection = raw(&path);
    connection
        .execute(ASSET_0001, rusqlite::params!["asset_1", "a.jpg", "a".repeat(64)])
        .unwrap();
    connection
        .execute_batch(
            "INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, chat_id, message_id, file_id, \
             encryption_mode, created_at) VALUES ('blob_legacy', 'asset_1', 'telegram', 'original', 'raw/a', 12, '-100', \
             '7', 'file-1', 'aes_gcm', '2026-01-01 00:00:00');
             INSERT INTO thumbnails (id, asset_id, blob_ref_id, width, height, created_at)
             VALUES ('thumb_1', 'asset_1', 'blob_legacy', 64, 64, '2026-01-01 00:00:00');
             INSERT INTO albums (id, title, created_at, updated_at) VALUES ('alb_1', 'Viaje', '2026-01-01 00:00:00', '2026-01-01 00:00:00');
             INSERT INTO album_assets (album_id, asset_id, created_at) VALUES ('alb_1', 'asset_1', '2026-01-01 00:00:00');
             INSERT INTO asset_text (id, asset_id, source, text, created_at, updated_at)
             VALUES ('txt_1', 'asset_1', 'ocr', 'hola', '2026-01-01 00:00:00', '2026-01-01 00:00:00');
             INSERT INTO jobs (id, type, status, priority, payload, attempts, max_attempts, asset_id, created_at, updated_at)
             VALUES ('job_old', 'thumbnail', 'running', 1, '{}', 0, 3, 'asset_1', '2026-01-01 00:00:00', '2026-01-01 00:00:00');",
        )
        .unwrap();
    drop(connection);

    upgrade_file(&path);

    assert_eq!(
        rows_text(
            &raw(&path),
            "SELECT chat_id, message_id, file_id, encryption_mode, key_epoch, format_version FROM blob_refs",
            None
        ),
        vec![r#"Text("-100")|Text("7")|Text("file-1")|Text("aes_gcm")|Null|Integer(1)"#]
    );
    assert_eq!(
        strings(&path, "SELECT blob_ref_id FROM thumbnails"),
        vec!["blob_legacy"]
    );
    assert_eq!(strings(&path, "SELECT asset_id FROM album_assets"), vec!["asset_1"]);
    assert_eq!(strings(&path, "SELECT text FROM asset_text"), vec!["hola"]);
    assert_eq!(
        rows_text(&raw(&path), "SELECT asset_id, abandoned, status FROM jobs", None),
        vec![r#"Text("asset_1")|Integer(0)|Text("running")"#]
    );
    assert_eq!(
        rows_text(
            &raw(&path),
            "SELECT origin, placement, rotation, taken_local, space_id FROM assets",
            None
        ),
        vec![r#"Text("device")|Text("auto")|Integer(0)|Null|Text("personal")"#]
    );
}

#[test]
fn migration_0005_backfills_asset_origin() {
    let dir = tempfile::tempdir().unwrap();
    let path = legacy_catalog(dir.path(), "0004_telegram_first");
    let connection = raw(&path);
    connection
        .execute(ASSET_0001, rusqlite::params!["asset_own", "own.jpg", "a".repeat(64)])
        .unwrap();
    connection
        .execute(
            ASSET_0001,
            rusqlite::params!["asset_inbox", "forwarded.jpg", "b".repeat(64)],
        )
        .unwrap();
    connection
        .execute_batch(
            "INSERT INTO inbox_items (message_id, state, asset_id, created_at, updated_at)
             VALUES (7, 'done', 'asset_inbox', '2026-01-01 00:00:00', '2026-01-01 00:00:00');
             INSERT INTO inbox_items (message_id, state, asset_id, created_at, updated_at)
             VALUES (8, 'failed', NULL, '2026-01-01 00:00:00', '2026-01-01 00:00:00');",
        )
        .unwrap();
    drop(connection);

    upgrade_file(&path);

    assert_eq!(
        rows_text(&raw(&path), "SELECT id, origin FROM assets ORDER BY id", None),
        vec![
            r#"Text("asset_inbox")|Text("telegram_inbox")"#,
            r#"Text("asset_own")|Text("device")"#
        ]
    );
}

#[test]
fn migration_0006_counts_existing_devices_as_reviewed() {
    let dir = tempfile::tempdir().unwrap();
    let path = legacy_catalog(dir.path(), "0005_asset_origin");
    raw(&path)
        .execute(
            "INSERT INTO devices (id, name, platform, public_key, added_at, is_current)
             VALUES ('dev_old', 'Viejo', 'linux', 'a2V5', '2026-01-01 00:00:00', 0)",
            [],
        )
        .unwrap();

    upgrade_file(&path);

    assert_eq!(
        rows_text(
            &raw(&path),
            "SELECT introduced_by, first_seen_at, reviewed_at FROM devices WHERE id = 'dev_old'",
            None
        ),
        vec![r#"Null|Text("2026-01-01 00:00:00")|Text("2026-01-01 00:00:00")"#]
    );
}

const ASSET_0008: &str = "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
     processing_state, favorite, created_at, updated_at) VALUES (?1, 'pdf', 'drive', ?2, ?2, 'application/pdf', 10, ?3, \
     'indexed', 0, '2026-01-01 00:00:00', '2026-01-01 00:00:00')";

/// Seed for the 0009 step: two assets, two legacy vectors, the given settings, revision 3.
fn seed_0008(dir: &Path, settings: &[(&str, serde_json::Value)]) -> PathBuf {
    let path = legacy_catalog(dir, "0008_android_gaps");
    let connection = raw(&path);
    connection
        .execute(ASSET_0008, rusqlite::params!["asset_1", "receipt.pdf", "a".repeat(64)])
        .unwrap();
    connection
        .execute(ASSET_0008, rusqlite::params!["asset_2", "notes.pdf", "b".repeat(64)])
        .unwrap();
    let embedding = "INSERT INTO asset_embeddings (id, asset_id, provider, vector_ref, dimensions, created_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, '2026-01-01 00:00:00')";
    connection
        .execute(embedding, rusqlite::params!["emb_1", "asset_1", "jina", "vec:1", 768])
        .unwrap();
    connection
        .execute(embedding, rusqlite::params!["emb_2", "asset_2", "mock", "vec:2", 8])
        .unwrap();
    for (key, value) in settings {
        connection
            .execute(
                "INSERT INTO settings (key, value, updated_at) VALUES (?1, ?2, '2026-01-01 00:00:00')",
                rusqlite::params![key, serde_json::to_string(value).unwrap()],
            )
            .unwrap();
    }
    connection
        .execute("UPDATE settings_meta SET revision = 3 WHERE id = 1", [])
        .unwrap();
    path
}

fn settings_of(path: &Path) -> Vec<(String, serde_json::Value)> {
    let connection = raw(path);
    let mut statement = connection
        .prepare("SELECT key, value FROM settings ORDER BY key")
        .unwrap();
    statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                serde_json::from_str(&row.get::<_, String>(1)?).unwrap(),
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// The 0009 rewrite reads the process-wide model path env aliases: tests that depend on them hold this lock.
pub(super) static MODEL_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(super) fn model_env() -> std::sync::MutexGuard<'static, ()> {
    MODEL_ENV.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn model_file(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"GGUF").unwrap();
}

#[test]
fn migration_0009_backfills_legacy_spaces_and_keeps_legacy_vectors() {
    let dir = tempfile::tempdir().unwrap();
    let path = seed_0008(dir.path(), &[("embeddings_provider", "mock".into())]);

    upgrade_file(&path);

    assert_eq!(
        rows_text(
            &raw(&path),
            "SELECT id, asset_id, provider, vector_ref, dimensions, space_id FROM asset_embeddings ORDER BY id",
            None
        ),
        vec![
            r#"Text("emb_1")|Text("asset_1")|Text("jina")|Text("vec:1")|Integer(768)|Text("legacy:jina/768")"#,
            r#"Text("emb_2")|Text("asset_2")|Text("mock")|Text("vec:2")|Integer(8)|Text("legacy:mock/8")"#,
        ]
    );
    assert_eq!(
        scalar::<i64>(
            &path,
            "SELECT \"notnull\" FROM pragma_table_info('asset_embeddings') WHERE name = 'space_id'"
        ),
        1
    );
    assert!(
        strings(
            &path,
            "SELECT name FROM sqlite_master WHERE name LIKE 'asset_embedding_vec%'"
        )
        .is_empty()
    );
    assert_eq!(
        settings_of(&path),
        vec![("embeddings_provider".to_string(), "mock".into())]
    );
    assert_eq!(
        scalar::<i64>(&path, "SELECT revision FROM settings_meta WHERE id = 1"),
        3
    );
}

#[test]
fn migration_0009_rewrites_jina_to_custom_when_the_model_file_exists() {
    let _env = model_env();
    for relative in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("data").join("models").join("mine.gguf");
        model_file(&model);
        // Relative paths resolve against `data_dir.parent`, as the HTTP layer does.
        let stored = if relative {
            "./data/models/mine.gguf".to_string()
        } else {
            model.to_string_lossy().into_owned()
        };
        let path = seed_0008(
            dir.path(),
            &[
                ("embeddings_provider", "jina".into()),
                ("jina_model_path", stored.clone().into()),
                ("worker_concurrency", 1.into()),
            ],
        );

        upgrade_file(&path);

        assert_eq!(
            settings_of(&path),
            vec![
                ("custom_model_path".to_string(), stored.into()),
                ("embeddings_provider".to_string(), "custom".into()),
                ("worker_concurrency".to_string(), 1.into()),
            ],
            "relative={relative}"
        );
        assert_eq!(
            scalar::<i64>(&path, "SELECT revision FROM settings_meta WHERE id = 1"),
            4
        );
    }
}

#[test]
fn migration_0009_rewrites_jina_to_disabled_when_the_model_file_is_missing() {
    let _env = model_env();
    let dir = tempfile::tempdir().unwrap();
    let missing = dir
        .path()
        .join("data")
        .join("models")
        .join("gone.gguf")
        .to_string_lossy()
        .into_owned();
    let path = seed_0008(
        dir.path(),
        &[
            ("embeddings_provider", "jina".into()),
            ("jina_model_path", missing.clone().into()),
        ],
    );

    upgrade_file(&path);

    assert_eq!(
        settings_of(&path),
        vec![
            ("custom_model_path".to_string(), missing.into()),
            ("embeddings_provider".to_string(), "disabled".into())
        ]
    );
    assert_eq!(
        scalar::<i64>(&path, "SELECT revision FROM settings_meta WHERE id = 1"),
        4
    );
}

#[test]
fn migration_0009_uses_the_registry_default_path_when_no_path_row_exists() {
    let _env = model_env();
    let dir = tempfile::tempdir().unwrap();
    model_file(&dir.path().join("data").join("models").join("jina-v5-omni-nano.gguf"));
    let path = seed_0008(dir.path(), &[("embeddings_provider", "jina".into())]);

    upgrade_file(&path);

    assert_eq!(
        settings_of(&path),
        vec![("embeddings_provider".to_string(), "custom".into())]
    );
}

#[test]
fn migration_0009_renames_the_path_row_without_a_provider_row() {
    let _env = model_env();
    let dir = tempfile::tempdir().unwrap();
    let path = seed_0008(
        dir.path(),
        &[
            ("jina_model_path", "/models/a.gguf".into()),
            ("custom_model_path", "/models/b.gguf".into()),
        ],
    );

    upgrade_file(&path);

    // The new key wins when both exist; the old row is dropped and the revision bumped.
    assert_eq!(
        settings_of(&path),
        vec![("custom_model_path".to_string(), "/models/b.gguf".into())]
    );
    assert_eq!(
        scalar::<i64>(&path, "SELECT revision FROM settings_meta WHERE id = 1"),
        4
    );
}

const ASSET_0009: &str = "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
     processing_state, favorite, created_at, updated_at, origin, deleted_at) VALUES (?1, 'document', 'drive', ?1, ?1, ?2, \
     10, ?3, 'indexed', 0, '2026-01-01 00:00:00', '2026-01-01 00:00:00', ?4, ?5)";

fn asset_0009(path: &Path, id: &str, mime: &str, origin: Option<&str>, deleted: bool) {
    let sha = format!("{id:0<64}");
    raw(path)
        .execute(
            ASSET_0009,
            rusqlite::params![id, mime, &sha[..64], origin, deleted.then_some("2026-01-02 00:00:00")],
        )
        .unwrap();
}

#[test]
fn migration_0010_queues_one_text_only_reindex_for_a_library_with_documents() {
    let dir = tempfile::tempdir().unwrap();
    let path = legacy_catalog(dir.path(), "0009_smart_search");
    asset_0009(&path, "asset_txt", "text/plain; charset=utf-8", Some("device"), false);
    asset_0009(&path, "asset_pdf", "application/pdf", Some("device"), false);

    upgrade_file(&path);

    assert_eq!(
        rows_text(
            &raw(&path),
            "SELECT type, status, priority, payload, attempts, max_attempts, abandoned FROM jobs",
            None
        ),
        vec![
            r#"Text("reindex")|Text("queued")|Integer(2)|Text("{\"text_only\": true}")|Integer(0)|Integer(3)|Integer(0)"#
        ]
    );
    let id: String = scalar(&path, "SELECT id FROM jobs");
    assert!(
        id.starts_with("job_textbackfill_") && id.len() == "job_textbackfill_".len() + 32,
        "{id}"
    );
    let created: String = scalar(&path, "SELECT created_at FROM jobs");
    assert!(parse_datetime(&created).is_some() && created.len() == 26, "{created}");
}

#[test]
fn migration_0010_queues_nothing_without_own_live_documents() {
    let dir = tempfile::tempdir().unwrap();
    let path = legacy_catalog(dir.path(), "0009_smart_search");
    asset_0009(&path, "asset_img", "image/jpeg", Some("device"), false);
    asset_0009(&path, "asset_inbox", "text/plain", Some("telegram_inbox"), false);
    asset_0009(&path, "asset_peer", "application/pdf", None, false);
    asset_0009(&path, "asset_trash", "text/plain", Some("device"), true);

    upgrade_file(&path);

    assert_eq!(scalar::<i64>(&path, "SELECT count(*) FROM jobs"), 0);
}

#[test]
fn migration_0014_adds_a_zero_abandoned_count() {
    let dir = tempfile::tempdir().unwrap();
    let path = legacy_catalog(dir.path(), "0013_thumbnail_packs");
    raw(&path)
        .execute(
            "INSERT INTO jobs (id, type, status, priority, payload, attempts, max_attempts, created_at, updated_at) \
             VALUES ('job_old', 'thumbnail', 'running', 1, '{}', 0, 3, '2026-01-01 00:00:00', '2026-01-01 00:00:00')",
            [],
        )
        .unwrap();

    upgrade_file(&path);

    assert_eq!(
        rows_text(&raw(&path), "SELECT id, status, abandoned FROM jobs", None),
        vec![r#"Text("job_old")|Text("running")|Integer(0)"#]
    );
}

const MOVED_KEYS: [(&str, &str); 9] = [
    ("last_applied_message_id", "41"),
    ("epoch_floor", r#"{"epoch": 2, "message_id": 30}"#),
    ("bootstrap", r#"{"done": 1, "total": 4}"#),
    ("loop", r#"{"state": "idle"}"#),
    ("own_batch_message_ids", "[40]"),
    ("vault.layout", r#"{"vault_id": "vlt_x"}"#),
    ("vault.keyring_revision", "3"),
    ("vault.header_cleanup_after.vlt_x", "2026-02-01T00:00:00+00:00"),
    ("inbox.cursor.vlt_x", "12"),
];
const DEVICE_KEYS: [(&str, &str); 7] = [
    ("last_hlc", "1767268800000:0:dev_a"),
    ("capture", r#"{"vault_id": "vlt_x", "device_id": "dev_a"}"#),
    ("device_removed", "{}"),
    ("clock_skew", r#"{"skew_ms": 0}"#),
    ("pending_index:asset_1", "{}"),
    ("vaultish", "stays"),
    ("inbox.cursorless", "stays"),
];
const SPACE_TABLES: [&str; 9] = [
    "folders",
    "assets",
    "albums",
    "blob_refs",
    "thumbnail_packs",
    "upload_sessions",
    "backup_sources",
    "content_imports",
    "sync_outbox",
];
const COUNTS: [(&str, i64); 14] = [
    ("folders", 2),
    ("assets", 2),
    ("albums", 1),
    ("album_assets", 1),
    ("blob_refs", 1),
    ("blob_parts", 2),
    ("thumbnail_packs", 1),
    ("upload_sessions", 1),
    ("backup_sources", 1),
    ("content_imports", 1),
    ("sync_outbox", 2),
    ("sync_field_clocks", 2),
    ("sync_purged", 1),
    ("sync_applied_batches", 1),
];

/// Seed for the 0015 step.
fn seeded_0014(dir: &Path) -> PathBuf {
    let path = legacy_catalog(dir, "0014_job_abandoned_count");
    let connection = raw(&path);
    let sha = "a".repeat(64);
    let mut seed = vec![
        format!(
            "INSERT INTO folders (id, name, parent_id, created_at, updated_at) VALUES ('fld_root', 'Docs', NULL, '{TS}', '{TS}')"
        ),
        format!(
            "INSERT INTO folders (id, name, parent_id, created_at, updated_at) VALUES ('fld_sub', 'Sub', 'fld_root', '{TS}', '{TS}')"
        ),
    ];
    for (asset, folder) in [("asset_1", "NULL"), ("asset_2", "'fld_sub'")] {
        seed.push(format!(
            "INSERT INTO assets (id, kind, mode, folder_id, filename, original_filename, mime_type, size_bytes, sha256, \
             processing_state, favorite, created_at, updated_at) VALUES ('{asset}', 'image', 'photos', {folder}, \
             '{asset}.jpg', '{asset}.jpg', 'image/jpeg', 10, '{sha}', 'indexed', 0, '{TS}', '{TS}')"
        ));
    }
    seed.extend([
        format!("INSERT INTO albums (id, title, created_at, updated_at) VALUES ('alb_1', 'Viaje', '{TS}', '{TS}')"),
        format!("INSERT INTO album_assets (album_id, asset_id, created_at) VALUES ('alb_1', 'asset_1', '{TS}')"),
        format!(
            "INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, encryption_mode, created_at) \
             VALUES ('blob_1', 'asset_1', 'telegram', 'original', 'vault/blob_1', 10, 'none', '{TS}')"
        ),
        "INSERT INTO blob_parts (blob_ref_id, part_index, channel_id, message_id, size_bytes) \
         VALUES ('blob_1', 0, '-1001', '5', 6), ('blob_1', 1, '-1001', '6', 4)"
            .to_string(),
        format!("INSERT INTO thumbnail_packs (id, blob_ref_id, entry_count, created_at) VALUES ('pack_1', 'blob_1', 1, '{TS}')"),
        format!(
            "INSERT INTO upload_sessions (id, source_path, blob_kind, epoch, file_salt, nonce_prefix, segment_size, \
             plaintext_size, ciphertext_size, completed_parts, state, created_at, updated_at) VALUES ('up_1', '/tmp/a', \
             'original', 1, x'00', x'01', 64, 10, 26, '[]', 'active', '{TS}', '{TS}')"
        ),
        format!("INSERT INTO backup_sources (id, path, label, created_at, updated_at) VALUES ('src_1', '/p', 'P', '{TS}', '{TS}')"),
        format!("INSERT INTO content_imports (id, owner, created_at) VALUES ('imp_1', 'proc', '{TS}')"),
    ]);
    for index in 1..4 {
        seed.push(format!(
            "INSERT INTO sync_outbox (op_id, hlc, entity, entity_id, kind, fields, size_bytes, created_at) \
             VALUES ('op_{index}', 'h{index}', 'asset', 'asset_1', 'upsert', '{{}}', 2, '{TS}')"
        ));
    }
    seed.extend([
        "DELETE FROM sync_outbox WHERE seq = 3".to_string(),
        "INSERT INTO sync_field_clocks (entity, entity_id, field, hlc) \
         VALUES ('asset', 'asset_1', 'filename', 'h1'), ('asset', 'asset_1', 'favorite', 'h2')"
            .to_string(),
        format!(
            "INSERT INTO sync_purged (entity, entity_id, hlc, purged_at) VALUES ('asset', 'asset_old', 'h0', '{TS}')"
        ),
        format!("INSERT INTO sync_applied_batches (batch_id, message_id, applied_at) VALUES ('bat_1', 40, '{TS}')"),
    ]);
    for statement in seed {
        connection.execute(&statement, []).unwrap();
    }
    for (key, value) in MOVED_KEYS.iter().chain(DEVICE_KEYS.iter()) {
        connection
            .execute(
                "INSERT INTO sync_state (key, value, updated_at) VALUES (?1, ?2, ?3)",
                [key, value, &TS],
            )
            .unwrap();
    }
    path
}

fn primary_key(path: &Path, table: &str) -> Vec<String> {
    strings(
        path,
        &format!("SELECT name FROM pragma_table_info('{table}') WHERE pk > 0 ORDER BY pk"),
    )
}

#[test]
fn migration_0015_moves_every_existing_row_into_the_personal_space() {
    let dir = tempfile::tempdir().unwrap();
    let path = seeded_0014(dir.path());

    upgrade_file(&path);

    for (table, count) in COUNTS {
        assert_eq!(
            scalar::<i64>(&path, &format!("SELECT count(*) FROM {table}")),
            count,
            "{table}"
        );
    }
    for table in SPACE_TABLES
        .iter()
        .chain(["sync_field_clocks", "sync_purged", "sync_applied_batches"].iter())
    {
        assert_eq!(
            strings(&path, &format!("SELECT DISTINCT space_id FROM {table}")),
            vec!["personal"],
            "{table}"
        );
    }
    for table in ["folders", "assets", "albums"] {
        let authored = format!(
            "SELECT count(*) FROM {table} WHERE added_by_user_id IS NOT NULL OR deleted_by_user_id IS NOT NULL"
        );
        assert_eq!(scalar::<i64>(&path, &authored), 0);
    }
    assert_eq!(
        rows_text(
            &raw(&path),
            "SELECT id, kind, role, state, name, color, notify, created_at IS NOT NULL FROM spaces",
            None
        ),
        vec![r#"Text("personal")|Text("personal")|Text("owner")|Text("active")|Null|Null|Integer(1)|Integer(1)"#]
    );
    let mut moved = rows_text(
        &raw(&path),
        "SELECT space_id, key, value, updated_at FROM space_sync_state ORDER BY key",
        None,
    );
    let mut expected: Vec<String> = MOVED_KEYS
        .iter()
        .map(|(key, value)| format!("Text(\"personal\")|Text({key:?})|Text({value:?})|Text({TS:?})"))
        .collect();
    moved.sort();
    expected.sort();
    assert_eq!(moved, expected);
    let mut kept = strings(&path, "SELECT key FROM sync_state ORDER BY key");
    let mut device: Vec<String> = DEVICE_KEYS.iter().map(|(key, _)| key.to_string()).collect();
    kept.sort();
    device.sort();
    assert_eq!(kept, device);
    assert_eq!(
        strings(&path, "SELECT folder_id FROM assets WHERE id = 'asset_2'"),
        vec!["fld_sub"]
    );
    assert_eq!(
        strings(&path, "SELECT parent_id FROM folders WHERE id = 'fld_sub'"),
        vec!["fld_root"]
    );
    assert_eq!(
        primary_key(&path, "sync_field_clocks"),
        ["space_id", "entity", "entity_id", "field"]
    );
    assert_eq!(primary_key(&path, "sync_purged"), ["space_id", "entity", "entity_id"]);
    assert_eq!(primary_key(&path, "sync_applied_batches"), ["space_id", "batch_id"]);
}

#[test]
fn migration_0015_keeps_the_outbox_autoincrement() {
    let dir = tempfile::tempdir().unwrap();
    let path = seeded_0014(dir.path());

    upgrade_file(&path);

    let sql: String = scalar(&path, "SELECT sql FROM sqlite_master WHERE name = 'sync_outbox'");
    assert!(sql.contains("AUTOINCREMENT"));
    let connection = raw(&path);
    let insert = format!(
        "INSERT INTO sync_outbox (op_id, hlc, entity, entity_id, kind, fields, size_bytes, created_at) \
         VALUES (?1, 'h', 'asset', 'asset_1', 'upsert', '{{}}', 2, '{TS}')"
    );
    connection.execute(&insert, ["op_4"]).unwrap();
    assert_eq!(connection.last_insert_rowid(), 4); // seq 3 was deleted before the upgrade and is never reused
    connection
        .execute(
            &format!("INSERT INTO sync_applied_batches (space_id, batch_id, message_id, applied_at) VALUES ('spc_family', 'bat_1', 7, '{TS}')"),
            [],
        )
        .unwrap();
    assert_eq!(
        scalar::<i64>(
            &path,
            "SELECT count(*) FROM sync_applied_batches WHERE batch_id = 'bat_1'"
        ),
        2
    );
}

#[test]
fn migration_0016_adds_a_null_pin_position() {
    let dir = tempfile::tempdir().unwrap();
    let path = legacy_catalog(dir.path(), "0015_spaces");
    raw(&path)
        .execute(
            "INSERT INTO folders (id, name, parent_id, created_at, updated_at) \
             VALUES ('folder_old', 'Docs', NULL, '2026-01-01 00:00:00', '2026-01-01 00:00:00')",
            [],
        )
        .unwrap();

    upgrade_file(&path);

    assert_eq!(
        rows_text(&raw(&path), "SELECT name, pin_position FROM folders", None),
        vec![r#"Text("Docs")|Null"#]
    );
    raw(&path)
        .execute("UPDATE folders SET pin_position = 1.5 WHERE id = 'folder_old'", [])
        .unwrap();
    assert_eq!(scalar::<f64>(&path, "SELECT pin_position FROM folders"), 1.5);
    assert!(
        strings(
            &path,
            "SELECT name FROM sqlite_master WHERE name = 'ix_folders_pin_position'"
        )
        .len()
            == 1
    );
}

#[test]
fn migration_0017_adds_an_empty_playback_copies_table_that_follows_its_asset() {
    let dir = tempfile::tempdir().unwrap();
    let path = legacy_catalog(dir.path(), "0016_folder_pin_position");
    raw(&path)
        .execute(
            &format!(
                "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
                 processing_state, created_at, updated_at) VALUES ('asset_video', 'video', 'photos', 'clip.mp4', \
                 'clip.mp4', 'video/mp4', 10, '{sha}', 'ready', '{TS}', '{TS}')",
                sha = "a".repeat(64)
            ),
            [],
        )
        .unwrap();

    upgrade_file(&path);

    assert_eq!(scalar::<i64>(&path, "SELECT count(*) FROM playback_copies"), 0);
    let database = Database::open(&path).unwrap();
    database
        .with_conn(|conn| {
            conn.execute(
                &format!(
                    "INSERT INTO playback_copies (asset_id, state, updated_at) VALUES ('asset_video', 'ready', '{TS}')"
                ),
                [],
            )?;
            assert_eq!(
                conn.query_row("SELECT attempts FROM playback_copies", [], |row| row.get::<_, i64>(0))?,
                0
            );
            conn.execute("DELETE FROM assets WHERE id = 'asset_video'", [])?;
            assert_eq!(
                conn.query_row("SELECT count(*) FROM playback_copies", [], |row| row.get::<_, i64>(0))?,
                0
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn migration_0018_adds_empty_takeout_tables_whose_items_follow_their_import() {
    let dir = tempfile::tempdir().unwrap();
    let path = legacy_catalog(dir.path(), "0017_playback_copies");

    upgrade_file(&path);

    assert_eq!(scalar::<i64>(&path, "SELECT count(*) FROM takeout_imports"), 0);
    let database = Database::open(&path).unwrap();
    database
        .with_conn(|conn| {
            conn.execute(
                &format!(
                    "INSERT INTO takeout_imports (id, status, sources, albums, created_at, updated_at) \
                     VALUES ('tki_1', 'importing', '[]', '{{}}', '{TS}', '{TS}')"
                ),
                [],
            )?;
            conn.execute(
                "INSERT INTO takeout_import_items (import_id, idx, source_index, path, rel_path, file_name, \
                 size_bytes, kind, albums, status) VALUES ('tki_1', 0, 0, 'a.jpg', 'a.jpg', 'a.jpg', 1, 'photo', \
                 '[]', 'pending')",
                [],
            )?;
            assert_eq!(
                conn.query_row(
                    "SELECT imported + favorited + attempts + (reason IS NOT NULL) FROM takeout_imports, takeout_import_items",
                    [],
                    |row| { row.get::<_, i64>(0) }
                )?,
                0
            );
            conn.execute("DELETE FROM takeout_imports WHERE id = 'tki_1'", [])?;
            assert_eq!(
                conn.query_row("SELECT count(*) FROM takeout_import_items", [], |row| row
                    .get::<_, i64>(0))?,
                0
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn migration_0019_keeps_a_populated_library_and_its_backups_personal() {
    let dir = tempfile::tempdir().unwrap();
    let path = legacy_catalog(dir.path(), "0018_takeout_imports");
    let sha = "a".repeat(64);
    raw(&path)
        .execute_batch(&format!(
            "INSERT INTO folders (id, name, created_at, updated_at) VALUES ('folder_1', 'Docs', '{TS}', '{TS}');
             INSERT INTO assets (id, kind, mode, folder_id, filename, original_filename, mime_type, size_bytes, sha256, \
             processing_state, created_at, updated_at) VALUES ('asset_1', 'image', 'photos', 'folder_1', 'a.jpg', \
             'a.jpg', 'image/jpeg', 10, '{sha}', 'indexed', '{TS}', '{TS}');
             INSERT INTO backup_sources (id, path, label, created_at, updated_at) \
             VALUES ('bsrc_1', '/fotos', 'Fotos', '{TS}', '{TS}');
             INSERT INTO backup_files (source_id, relative_path, size_bytes, mtime_ns, sha256, asset_id, state, \
             updated_at, source_key) VALUES ('bsrc_1', 'a.jpg', 10, 1, '{sha}', 'asset_1', 'done', '{TS}', '7'), \
             ('bsrc_1', 'b.jpg', 10, 1, NULL, NULL, 'pending', '{TS}', '8');
             INSERT INTO jobs (id, type, status, priority, payload, max_attempts, created_at, updated_at) \
             VALUES ('job_1', 'backup_upload', 'queued', 6, '{{}}', 5, '{TS}', '{TS}')"
        ))
        .unwrap();
    let kept = |path: &Path| {
        rows_text(
            &raw(path),
            "SELECT source_id, relative_path, size_bytes, mtime_ns, sha256, asset_id, state, error_code, updated_at, \
             source_key FROM backup_files ORDER BY relative_path",
            None,
        )
    };
    let before = kept(&path);

    upgrade_file(&path);

    assert_eq!(kept(&path), before);
    assert_eq!(
        scalar::<i64>(
            &path,
            "SELECT count(*) FROM backup_files WHERE space_id IS NULL AND pinned = 0"
        ),
        2
    );
    for (table, rows) in [
        ("assets", 1),
        ("folders", 1),
        ("jobs", 1),
        ("space_transfers", 0),
        ("space_transfer_items", 0),
        ("space_transfer_folders", 0),
    ] {
        assert_eq!(
            scalar::<i64>(&path, &format!("SELECT count(*) FROM {table}")),
            rows,
            "{table}"
        );
    }
    // Items and folders follow their transfer.
    let database = Database::open(&path).unwrap();
    database
        .with_conn(|conn| {
            conn.execute_batch(&format!(
                "INSERT INTO space_transfers (id, mode, source_space_id, target_space_id, created_at, updated_at) \
                 VALUES ('trf_1', 'copy', 'personal', 'spc_a', '{TS}', '{TS}');
                 INSERT INTO space_transfer_items (transfer_id, idx, source_asset_id, copy_asset_id, status) \
                 VALUES ('trf_1', 0, 'asset_1', 'asset_2', 'pending');
                 INSERT INTO space_transfer_folders (transfer_id, idx, source_folder_id, target_folder_id) \
                 VALUES ('trf_1', 0, 'folder_1', 'folder_2');
                 DELETE FROM space_transfers;"
            ))?;
            for table in ["space_transfer_items", "space_transfer_folders"] {
                assert_eq!(
                    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get::<_, i64>(0))?,
                    0,
                    "{table}"
                );
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn migration_0020_counts_the_shared_trash_from_the_upgrade_and_leaves_the_personal_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = legacy_catalog(dir.path(), "0019_space_transfers");
    let sha = "a".repeat(64);
    raw(&path)
        .execute_batch(&format!(
            "INSERT INTO folders (id, name, created_at, updated_at, deleted_at, space_id, deleted_by_user_id) VALUES \
             ('folder_mine', 'Docs', '{TS}', '{TS}', '{TS}', 'personal', NULL), \
             ('folder_ours', 'Docs', '{TS}', '{TS}', '{TS}', 'spc_a', 7), \
             ('folder_live', 'Docs', '{TS}', '{TS}', NULL, 'spc_a', NULL);
             INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
             processing_state, created_at, updated_at, deleted_at, space_id) VALUES \
             ('asset_mine', 'image', 'photos', 'a.jpg', 'a.jpg', 'image/jpeg', 10, '{sha}', 'indexed', '{TS}', '{TS}', \
             '{TS}', 'personal'), \
             ('asset_ours', 'image', 'photos', 'a.jpg', 'a.jpg', 'image/jpeg', 10, '{sha}', 'indexed', '{TS}', '{TS}', \
             '{TS}', 'spc_a')"
        ))
        .unwrap();

    upgrade_file(&path);

    assert_eq!(
        strings(
            &path,
            "SELECT entity || ' ' || entity_id || ' ' || space_id || ' ' || coalesce(by_user_id, '') FROM trash_seen \
             ORDER BY entity"
        ),
        vec!["asset asset_ours spc_a ", "folder folder_ours spc_a 7"]
    );
    assert_eq!(strings(&path, "SELECT DISTINCT deleted_at FROM trash_seen"), vec![TS]);
    for seen_at in strings(&path, "SELECT seen_at FROM trash_seen") {
        assert!(seen_at.as_str() > "2026-02-01", "{seen_at}");
        assert!(parse_datetime(&seen_at).is_some());
    }
}

// ---- remaining migration assertions ----------------------------------------------------------------------------

/// Apply the Rust steps one by one until `target`, like `alembic upgrade <target>`.
fn upgrade_to(path: &Path, target: &str) {
    let connection = raw(path);
    let mut revision = revision_of(path).expect("a stamped catalog");
    while revision != target {
        let migration = MIGRATIONS
            .iter()
            .find(|migration| migration.from == revision)
            .unwrap_or_else(|| panic!("no step from {revision}"));
        let transaction = connection.unchecked_transaction().unwrap();
        (migration.apply)(&transaction).unwrap();
        transaction
            .execute("UPDATE alembic_version SET version_num = ?1", [migration.to])
            .unwrap();
        transaction.commit().unwrap();
        revision = migration.to.to_string();
    }
}

fn with_foreign_keys(path: &Path) -> Connection {
    let connection = raw(path);
    connection.execute_batch("PRAGMA foreign_keys = ON").unwrap();
    connection
}

#[test]
#[allow(unsafe_code)] // `set_var`: every test that reads the aliases holds `model_env`.
fn migration_0009_honours_the_model_path_env_alias() {
    let _env = model_env();
    let dir = tempfile::tempdir().unwrap();
    let model = dir.path().join("elsewhere").join("model.gguf");
    model_file(&model);
    let missing = dir.path().join("missing.gguf").to_string_lossy().into_owned();
    let path = seed_0008(
        dir.path(),
        &[
            ("embeddings_provider", "jina".into()),
            ("jina_model_path", missing.into()),
        ],
    );
    unsafe { std::env::set_var("JINA_MODEL_PATH", &model) };
    let result = std::panic::catch_unwind(|| upgrade_file(&path));
    unsafe { std::env::remove_var("JINA_MODEL_PATH") };
    result.unwrap();

    let settings = settings_of(&path);
    assert!(
        settings.contains(&("embeddings_provider".to_string(), "custom".into())),
        "{settings:?}"
    );
}

#[test]
fn migration_0009_leaves_other_providers_and_the_revision_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = seed_0008(
        dir.path(),
        &[
            ("embeddings_provider", "mock".into()),
            ("ocr_provider", "rapidocr".into()),
        ],
    );

    upgrade_file(&path);

    assert_eq!(
        settings_of(&path),
        vec![
            ("embeddings_provider".to_string(), "mock".into()),
            ("ocr_provider".to_string(), "rapidocr".into()),
        ]
    );
    assert_eq!(
        scalar::<i64>(&path, "SELECT revision FROM settings_meta WHERE id = 1"),
        3
    );
}

#[test]
fn migration_0009_new_tables_accept_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = seed_0008(dir.path(), &[]);

    upgrade_file(&path);

    assert_eq!(
        rows_text(
            &raw(&path),
            "SELECT state, space_id, bytes_done, bytes_total, waiting_network, was_ready, error_code, failed_step \
             FROM smart_search_status WHERE id = 1",
            None
        ),
        vec!["Text(\"off\")|Null|Integer(0)|Integer(0)|Integer(0)|Integer(0)|Null|Null"]
    );
    let space = "gemma:6ea3e3a309d12a4779cfda98b8c19800d2d5da71/512";
    let connection = with_foreign_keys(&path);
    connection
        .execute(
            "UPDATE smart_search_status SET state = 'downloading', space_id = ?1, bytes_total = 309855456, \
             bytes_done = 104857600, updated_at = ?2 WHERE id = 1",
            [space, TS],
        )
        .unwrap();
    let chunk = "INSERT INTO asset_embedding_chunks (space_id, asset_id, chunk_no, page, vector, created_at) \
                 VALUES (?1, 'asset_1', ?2, ?3, ?4, ?5)";
    connection
        .execute(chunk, rusqlite::params![space, 0, Some(1), vec![0u8; 2048], TS])
        .unwrap();
    connection
        .execute(chunk, rusqlite::params![space, 1, None::<i64>, vec![1u8; 2048], TS])
        .unwrap();
    connection
        .execute(
            "INSERT INTO embedding_spaces (id, model_id, revision, dims, modalities, state, created_at, activated_at) \
             VALUES (?1, 'embeddinggemma-2-q8_0', '6ea3e3a309d12a4779cfda98b8c19800d2d5da71', 512, '[\"text\"]', \
             'active', ?2, ?2)",
            [space, TS],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO model_installs (model_id, revision, file, bytes_total, sha256, state, updated_at) \
             VALUES ('embeddinggemma-2-q8_0', '6ea3e3a309d12a4779cfda98b8c19800d2d5da71', \
             'embeddinggemma-2-Q8_0.gguf', 309855456, ?1, 'downloading', ?2)",
            [&"c".repeat(64), TS],
        )
        .unwrap();

    assert_eq!(
        rows_text(
            &connection,
            "SELECT chunk_no, page, length(vector) FROM asset_embedding_chunks ORDER BY chunk_no",
            None
        ),
        vec!["Integer(0)|Integer(1)|Integer(2048)", "Integer(1)|Null|Integer(2048)"]
    );
    assert_eq!(scalar::<i64>(&path, "SELECT bytes_done FROM model_installs"), 0);
    // Only one active embedding space.
    assert!(
        connection
            .execute(
                "INSERT INTO embedding_spaces (id, model_id, revision, dims, modalities, state, created_at) \
                 VALUES ('other', 'm', 'r', 8, '[]', 'active', ?1)",
                [TS],
            )
            .is_err()
    );
}

#[test]
fn migration_0009_is_idempotent_with_the_startup_path() {
    let _env = model_env();
    let dir = tempfile::tempdir().unwrap();
    let model = dir.path().join("data").join("models").join("mine.gguf");
    model_file(&model);
    let stored = model.to_string_lossy().into_owned();
    let path = seed_0008(
        dir.path(),
        &[
            ("embeddings_provider", "jina".into()),
            ("jina_model_path", stored.clone().into()),
        ],
    );

    let mut connection = raw(&path);
    let first = crate::db::engine::upgrade(&mut connection).unwrap();
    assert!(first.ran);
    assert_eq!(first.from_revision.as_deref(), Some("0008_android_gaps"));
    assert_eq!(first.to_revision, ALEMBIC_HEAD);
    let after_first = (
        settings_of(&path),
        scalar::<i64>(&path, "SELECT revision FROM settings_meta WHERE id = 1"),
    );
    assert_eq!(
        after_first,
        (
            vec![
                ("custom_model_path".to_string(), stored.into()),
                ("embeddings_provider".to_string(), "custom".into()),
            ],
            4
        )
    );

    let second = crate::db::engine::upgrade(&mut connection).unwrap();
    assert!(!second.ran);
    assert_eq!(second.from_revision.as_deref(), Some(ALEMBIC_HEAD));
    drop(connection);
    upgrade_file(&path);
    assert_eq!(revision_of(&path).as_deref(), Some(ALEMBIC_HEAD));
    assert_eq!(
        (
            settings_of(&path),
            scalar::<i64>(&path, "SELECT revision FROM settings_meta WHERE id = 1"),
        ),
        after_first
    );
    assert_eq!(scalar::<i64>(&path, "SELECT count(*) FROM smart_search_status"), 1);
    assert_eq!(
        strings(&path, "SELECT space_id FROM asset_embeddings ORDER BY id"),
        vec!["legacy:jina/768", "legacy:mock/8"]
    );
}

#[test]
fn migration_0011_adds_photo_columns_tables_and_cascading_asset_sources() {
    let dir = tempfile::tempdir().unwrap();
    let path = legacy_catalog(dir.path(), "0010_text_extraction_backfill");
    raw(&path)
        .execute(ASSET_0001, rusqlite::params!["asset_old", "a.jpg", "a".repeat(64)])
        .unwrap();

    upgrade_to(&path, "0011_photo_backup");

    let asset_columns = columns(&path, "assets");
    for column in [
        "taken_offset_min",
        "taken_local",
        "taken_source",
        "width",
        "height",
        "duration_ms",
        "gps_lat",
        "gps_lon",
        "camera_make",
        "camera_model",
        "media_subtype",
        "motion_video_bytes",
        "thumbhash",
        "placement",
        "rotation",
        "replaced_by",
    ] {
        assert!(asset_columns.contains(&column.to_string()), "{column}");
    }
    let source_columns = columns(&path, "backup_sources");
    for column in ["since_ms", "bucket_kind", "one_shot"] {
        assert!(source_columns.contains(&column.to_string()), "{column}");
    }
    let tables = strings(&path, "SELECT name FROM sqlite_master WHERE type = 'table'");
    for table in ["asset_sources", "backup_seen_buckets", "media_store_cursor"] {
        assert!(tables.contains(&table.to_string()), "{table}");
    }
    let indexes = strings(&path, "SELECT name FROM sqlite_master WHERE type = 'index'");
    for index in ["ix_assets_timeline", "ix_assets_subtype", "ix_asset_sources_device_id"] {
        assert!(indexes.contains(&index.to_string()), "{index}");
    }
    assert!(!indexes.contains(&"ix_assets_taken_at".to_string()));
    assert_eq!(
        rows_text(
            &raw(&path),
            "SELECT placement, rotation, taken_local, replaced_by FROM assets WHERE id = 'asset_old'",
            None
        ),
        vec![r#"Text("auto")|Integer(0)|Null|Null"#]
    );
    let connection = with_foreign_keys(&path);
    connection
        .execute(
            "INSERT INTO asset_sources (asset_id, device_id, kind, added_at) \
             VALUES ('asset_old', 'dev_1', 'phone_folder', '2026-01-01 00:00:00')",
            [],
        )
        .unwrap();
    assert_eq!(
        connection
            .query_row("SELECT label FROM asset_sources", [], |row| row.get::<_, String>(0))
            .unwrap(),
        ""
    );
    connection
        .execute("DELETE FROM assets WHERE id = 'asset_old'", [])
        .unwrap();
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM asset_sources", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn migration_0012_creates_asset_ocr_checks_unique_and_cascading() {
    let dir = tempfile::tempdir().unwrap();
    let path = legacy_catalog(dir.path(), "0011_photo_backup");
    assert!(strings(&path, "SELECT name FROM sqlite_master WHERE name = 'asset_ocr_checks'").is_empty());
    raw(&path)
        .execute(ASSET_0001, rusqlite::params!["asset_old", "a.jpg", "a".repeat(64)])
        .unwrap();

    upgrade_to(&path, "0012_peer_indexing_ocr_checked");

    let mut ocr_columns = columns(&path, "asset_ocr_checks");
    ocr_columns.sort();
    assert_eq!(ocr_columns, ["asset_id", "checked_at"]);
    let connection = with_foreign_keys(&path);
    connection
        .execute(
            "INSERT INTO asset_ocr_checks (asset_id, checked_at) VALUES ('asset_old', '2026-01-02 00:00:00')",
            [],
        )
        .unwrap();
    assert_eq!(
        rows_text(
            &connection,
            "SELECT asset_id, checked_at FROM asset_ocr_checks WHERE asset_id = 'asset_old'",
            None
        ),
        vec![r#"Text("asset_old")|Text("2026-01-02 00:00:00")"#]
    );
    let again = "INSERT INTO asset_ocr_checks (asset_id, checked_at) VALUES (?1, '2026-01-03 00:00:00')";
    assert!(connection.execute(again, ["asset_old"]).is_err());
    assert!(connection.execute(again, ["asset_missing"]).is_err());
    connection
        .execute("DELETE FROM assets WHERE id = 'asset_old'", [])
        .unwrap();
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM asset_ocr_checks", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn migration_0015_outbox_never_reuses_a_seq_and_defaults_to_the_personal_space() {
    let dir = tempfile::tempdir().unwrap();
    let path = seeded_0014(dir.path());

    upgrade_file(&path);

    let connection = raw(&path);
    let insert = format!(
        "INSERT INTO sync_outbox (op_id, hlc, entity, entity_id, kind, fields, size_bytes, created_at) \
         VALUES (?1, 'h', 'asset', 'asset_1', 'upsert', '{{}}', 2, '{TS}')"
    );
    connection.execute(&insert, ["op_4"]).unwrap();
    assert_eq!(connection.last_insert_rowid(), 4);
    connection.execute("DELETE FROM sync_outbox WHERE seq = 4", []).unwrap();
    connection.execute(&insert, ["op_5"]).unwrap();
    assert_eq!(connection.last_insert_rowid(), 5);
    assert_eq!(
        scalar::<String>(&path, "SELECT space_id FROM sync_outbox WHERE op_id = 'op_5'"),
        "personal"
    );
}

#[test]
fn migration_0015_frozen_space_scoped_keys_match_the_domain() {
    use bento_domain::sync_state::{SPACE_SCOPED_KEYS, SPACE_SCOPED_PREFIXES};

    let script = include_str!("migrations/0015_spaces.sql");
    let line = script
        .lines()
        .find(|line| line.starts_with("INSERT INTO space_sync_state"))
        .expect("the space_sync_state copy");
    let list = line
        .split_once("key IN (")
        .and_then(|(_, rest)| rest.split_once(')'))
        .map(|(list, _)| list)
        .expect("a key list");
    let mut frozen: Vec<&str> = list.split(", ").map(|key| key.trim_matches('\'')).collect();
    frozen.sort_unstable();
    let mut domain: Vec<&str> = SPACE_SCOPED_KEYS.to_vec();
    domain.sort_unstable();
    assert_eq!(frozen, domain);
    // `owner.` and `space.` arrived after 0015: no older database holds them, so the frozen script moves nothing there.
    assert_eq!(SPACE_SCOPED_PREFIXES, ["vault.", "inbox.cursor.", "owner.", "space."]);
    assert!(line.contains("substr(key, 1, 6) = 'vault.'"));
    assert!(line.contains("substr(key, 1, 13) = 'inbox.cursor.'"));
}
