//! Tests of the Alembic port (`tests/integration/db/test_migration_00*.py`, `tests/integration/migrations/`).
//!
//! `tests/fixtures/alembic/<revision>.sql` is a catalog built by `alembic upgrade <revision>` on an empty file and
//! dumped as SQL (`generate_fixtures.py`). Each test loads one, optionally adds rows the way the Python tests do, and
//! upgrades it with the Rust steps; schemas are compared through `sqlite_master` and the table/index/foreign key
//! pragmas against the Python catalog at the next revision or at head.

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

/// A catalog at `revision` exactly as Python left it, at `<dir>/data/db/bento.sqlite3` (the app layout).
fn python_catalog(dir: &Path, revision: &str) -> PathBuf {
    let path = dir.join("data").join("db").join("bento.sqlite3");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch(&fixture_sql(revision)).unwrap();
    path
}

/// Plain `sqlite3.connect` (foreign keys off), as the Python tests seed rows.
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

fn python_schema(revision: &str) -> Vec<String> {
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
    assert_eq!(ALEMBIC_HEAD, "0016_folder_pin_position");
}

#[test]
fn a_new_catalog_matches_the_python_head_schema_and_seed_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bento.sqlite3");
    upgrade_file(&path);
    assert_same_schema(schema(&raw(&path)), python_schema(ALEMBIC_HEAD), "schema.sql");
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
fn every_step_yields_the_python_schema_of_its_revision() {
    for migration in MIGRATIONS {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(&fixture_sql(migration.from)).unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        (migration.apply)(&transaction).unwrap();
        transaction
            .execute("UPDATE alembic_version SET version_num = ?1", [migration.to])
            .unwrap();
        transaction.commit().unwrap();
        assert_same_schema(schema(&connection), python_schema(migration.to), migration.to);
        if migration.to != "0010_text_extraction_backfill" {
            // The comparison sees the change (0010 only queues a job).
            assert_ne!(
                python_schema(migration.from),
                python_schema(migration.to),
                "{}",
                migration.to
            );
        }
    }
}

#[test]
fn every_python_revision_upgrades_in_place_to_the_python_head_schema() {
    let head = python_schema(ALEMBIC_HEAD);
    for revision in revisions() {
        let dir = tempfile::tempdir().unwrap();
        let path = python_catalog(dir.path(), revision);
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
    let path = python_catalog(dir.path(), ALEMBIC_HEAD);
    raw(&path)
        .execute("UPDATE alembic_version SET version_num = '0017_from_a_newer_bento'", [])
        .unwrap();
    match Database::open(&path) {
        Err(DbError::SchemaRevision { found, expected }) => {
            assert_eq!(found.as_deref(), Some("0017_from_a_newer_bento"));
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
    let path = python_catalog(dir.path(), "0013_thumbnail_packs");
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

// ---- data (ports of the Python migration tests) ----------------------------------------------------------------

const ASSET_0001: &str = "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
     processing_state, favorite, created_at, updated_at) VALUES (?1, 'image', 'photos', ?2, ?2, 'image/jpeg', 10, ?3, \
     'indexed', 0, '2026-01-01 00:00:00', '2026-01-01 00:00:00')";

#[test]
fn table_copies_keep_rows_and_do_not_cascade_into_children() {
    // 0004 copies `blob_refs`, 0011 `assets`, 0014 `jobs`: with foreign keys on, dropping the old parent would null
    // `thumbnails.blob_ref_id` and delete `album_assets`, `asset_text`, ... rows.
    let dir = tempfile::tempdir().unwrap();
    let path = python_catalog(dir.path(), "0003_versioned_settings");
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
    let path = python_catalog(dir.path(), "0004_telegram_first");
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
    let path = python_catalog(dir.path(), "0005_asset_origin");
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

/// `_seed_0008` of test_migration_0009.py: two assets, two legacy vectors, the given settings, revision 3.
fn seed_0008(dir: &Path, settings: &[(&str, serde_json::Value)]) -> PathBuf {
    let path = python_catalog(dir, "0008_android_gaps");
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
    let path = python_catalog(dir.path(), "0009_smart_search");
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
    let path = python_catalog(dir.path(), "0009_smart_search");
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
    let path = python_catalog(dir.path(), "0013_thumbnail_packs");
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

/// `_seeded` of test_migration_0015.py.
fn seeded_0014(dir: &Path) -> PathBuf {
    let path = python_catalog(dir, "0014_job_abandoned_count");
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
    let path = python_catalog(dir.path(), "0015_spaces");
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
