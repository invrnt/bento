//! The Alembic revisions as ordered Rust steps.
//!
//! Every step upgrades a catalog from one Alembic revision to the next with the same SQL `alembic upgrade` runs on
//! SQLite, batch-mode table copies included. The SQL of each step lives in `migrations/<revision>.sql`, captured from
//! a real `alembic upgrade` once and frozen (`tests/fixtures/alembic/README.md`), so table text in `sqlite_master`
//! matches a catalog migrated by earlier Bento versions byte for byte. Statements that depend on the rows (loops,
//! `now()`, UUIDs, the 0009 settings rewrite) are `-- rust: <hook>` lines in the script and run as Rust code at that
//! point.
//!
//! `0001_initial_sqlite_schema` has no step: a new catalog is created from `schema.sql` at head, and a catalog at
//! 0001 or later is upgraded step by step. The runner (`engine::upgrade`) wraps each step in a transaction and
//! moves `alembic_version` with it, in the format earlier Bento versions read.

use std::path::{Path, PathBuf};

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value as Json;

use bento_domain::smart_search::{legacy_space_id, migrate_embeddings_provider};

use crate::db::engine::{DbError, Migration};
use crate::db::models::format_datetime;

/// Alembic revisions after `0001_initial_sqlite_schema`, in order. Each `from` is the previous `to`.
pub const MIGRATIONS: &[Migration] = &[
    step(
        "0001_initial_sqlite_schema",
        "0002_blob_encryption_metadata",
        apply_0002,
    ),
    step("0002_blob_encryption_metadata", "0003_versioned_settings", apply_0003),
    step("0003_versioned_settings", "0004_telegram_first", apply_0004),
    step("0004_telegram_first", "0005_asset_origin", apply_0005),
    step("0005_asset_origin", "0006_sync_trust", apply_0006),
    step("0006_sync_trust", "0007_android_device", apply_0007),
    step("0007_android_device", "0008_android_gaps", apply_0008),
    step("0008_android_gaps", "0009_smart_search", apply_0009),
    step("0009_smart_search", "0010_text_extraction_backfill", apply_0010),
    step("0010_text_extraction_backfill", "0011_photo_backup", apply_0011),
    step("0011_photo_backup", "0012_peer_indexing_ocr_checked", apply_0012),
    step("0012_peer_indexing_ocr_checked", "0013_thumbnail_packs", apply_0013),
    step("0013_thumbnail_packs", "0014_job_abandoned_count", apply_0014),
    step("0014_job_abandoned_count", "0015_spaces", apply_0015),
    step("0015_spaces", "0016_folder_pin_position", apply_0016),
    step("0016_folder_pin_position", "0017_playback_copies", apply_0017),
    step("0017_playback_copies", "0018_takeout_imports", apply_0018),
    step("0018_takeout_imports", "0019_space_transfers", apply_0019),
    step("0019_space_transfers", "0020_trash_seen", apply_0020),
    step("0020_trash_seen", "0021_asset_dhashes", apply_0021),
    step("0021_asset_dhashes", "0022_people", apply_0022),
    step("0022_people", "0023_space_social", apply_0023),
    step("0023_space_social", "0024_pets", apply_0024),
];

/// Data repairs that run after the Alembic head, in order, once per catalog. `PRAGMA user_version` (unused by
/// Alembic) counts the ones a catalog has had; a new catalog starts with all of them done. Append only.
pub const DATA_REPAIRS: &[(&str, Hook)] = &[("exif_listed_text_tags", repair_exif_listed_text_tags)];

fn repair_exif_listed_text_tags(connection: &Connection) -> Result<(), DbError> {
    let repaired = crate::db::exif_repair::repair_listed_exif_text(connection)?;
    tracing::info!(repaired, "repaired EXIF text tags stored as lists");
    Ok(())
}

/// The number of [`DATA_REPAIRS`] the catalog has had.
pub fn data_repairs_done(connection: &Connection) -> Result<usize, DbError> {
    let done: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    Ok(usize::try_from(done).unwrap_or(0))
}

/// Mark every [`DATA_REPAIRS`] as done (a new catalog has nothing to repair).
pub(crate) fn mark_data_repairs_done(connection: &Connection) -> Result<(), DbError> {
    connection.pragma_update(None, "user_version", DATA_REPAIRS.len() as i64)?;
    Ok(())
}

/// Run the pending [`DATA_REPAIRS`] of a catalog at head, each in one IMMEDIATE transaction that also bumps
/// `user_version`. A failing repair is logged and retried on the next start rather than blocking the app.
pub fn run_data_repairs(connection: &mut Connection) -> Result<(), DbError> {
    loop {
        if data_repairs_done(connection)? >= DATA_REPAIRS.len() {
            return Ok(());
        }
        let transaction = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let done = data_repairs_done(&transaction)?;
        let Some((name, repair)) = DATA_REPAIRS.get(done) else {
            return Ok(());
        };
        if let Err(error) = repair(&transaction) {
            tracing::warn!(repair = name, %error, "catalog data repair failed; it runs again on the next start");
            return Ok(());
        }
        transaction.pragma_update(None, "user_version", (done + 1) as i64)?;
        transaction.commit()?;
        tracing::info!(repair = name, "catalog data repair done");
    }
}

/// The oldest revision a catalog can be upgraded from.
pub const BASE_REVISION: &str = "0001_initial_sqlite_schema";

const fn step(from: &'static str, to: &'static str, apply: fn(&Connection) -> Result<(), DbError>) -> Migration {
    Migration { from, to, apply }
}

type Hook = fn(&Connection) -> Result<(), DbError>;

/// Run `script`, calling the named hook where a `-- rust: <name>` line stands.
fn run_script(connection: &Connection, script: &str, hooks: &[(&str, Hook)]) -> Result<(), DbError> {
    let mut pending = String::new();
    for line in script.lines() {
        if let Some(name) = line.strip_prefix("-- rust: ") {
            connection.execute_batch(&pending)?;
            pending.clear();
            let hook = hooks
                .iter()
                .find(|(hook_name, _)| *hook_name == name.trim())
                .ok_or_else(|| DbError::invalid(format!("migration hook {name} is not defined")))?;
            (hook.1)(connection)?;
        } else {
            pending.push_str(line);
            pending.push('\n');
        }
    }
    connection.execute_batch(&pending)?;
    Ok(())
}

fn apply_0002(connection: &Connection) -> Result<(), DbError> {
    run_script(
        connection,
        include_str!("migrations/0002_blob_encryption_metadata.sql"),
        &[],
    )
}

fn apply_0003(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0003_versioned_settings.sql"), &[])
}

fn apply_0004(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0004_telegram_first.sql"), &[])
}

fn apply_0005(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0005_asset_origin.sql"), &[])
}

fn apply_0006(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0006_sync_trust.sql"), &[])
}

fn apply_0007(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0007_android_device.sql"), &[])
}

fn apply_0008(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0008_android_gaps.sql"), &[])
}

fn apply_0009(connection: &Connection) -> Result<(), DbError> {
    run_script(
        connection,
        include_str!("migrations/0009_smart_search.sql"),
        &[
            ("backfill_legacy_space_ids", backfill_legacy_space_ids),
            ("rewrite_embedding_settings", rewrite_embedding_settings),
        ],
    )
}

fn apply_0010(connection: &Connection) -> Result<(), DbError> {
    run_script(
        connection,
        include_str!("migrations/0010_text_extraction_backfill.sql"),
        &[("queue_text_backfill", queue_text_backfill)],
    )
}

fn apply_0011(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0011_photo_backup.sql"), &[])
}

fn apply_0012(connection: &Connection) -> Result<(), DbError> {
    run_script(
        connection,
        include_str!("migrations/0012_peer_indexing_ocr_checked.sql"),
        &[],
    )
}

fn apply_0013(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0013_thumbnail_packs.sql"), &[])
}

fn apply_0014(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0014_job_abandoned_count.sql"), &[])
}

fn apply_0015(connection: &Connection) -> Result<(), DbError> {
    run_script(
        connection,
        include_str!("migrations/0015_spaces.sql"),
        &[("insert_personal_space", insert_personal_space)],
    )
}

fn apply_0016(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0016_folder_pin_position.sql"), &[])
}

fn apply_0017(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0017_playback_copies.sql"), &[])
}

fn apply_0018(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0018_takeout_imports.sql"), &[])
}

fn apply_0019(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0019_space_transfers.sql"), &[])
}

fn apply_0020(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0020_trash_seen.sql"), &[])
}

fn apply_0021(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0021_asset_dhashes.sql"), &[])
}

fn apply_0022(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0022_people.sql"), &[])
}

fn apply_0023(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0023_space_social.sql"), &[])
}

fn apply_0024(connection: &Connection) -> Result<(), DbError> {
    run_script(connection, include_str!("migrations/0024_pets.sql"), &[])
}

// ---- 0009_smart_search ----------------------------------------------------------------------------------------

const PROVIDER_KEY: &str = "embeddings_provider";
const OLD_PATH_KEY: &str = "jina_model_path";
const NEW_PATH_KEY: &str = "custom_model_path";
/// Snapshot of the 0008-era registry entry for `jina_model_path` (env aliases in precedence order, default).
const OLD_PATH_ENV_ALIASES: [&str; 2] = ["JINA_MODEL_PATH", "BENTO_EMBEDDING_MODEL_PATH"];
const OLD_PATH_DEFAULT: &str = "./data/models/jina-v5-omni-nano.gguf";

/// Vectors written before 0009 become `legacy:<provider>/<dims>`.
fn backfill_legacy_space_ids(connection: &Connection) -> Result<(), DbError> {
    let rows = {
        let mut statement = connection.prepare("SELECT id, provider, dimensions FROM asset_embeddings")?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };
    let mut update = connection.prepare("UPDATE asset_embeddings SET space_id = ?1 WHERE id = ?2")?;
    for (id, provider, dimensions) in rows {
        update.execute(params![
            legacy_space_id(provider.as_deref().unwrap_or(""), dimensions),
            id
        ])?;
    }
    Ok(())
}

/// `jina_model_path` becomes `custom_model_path`; `embeddings_provider = jina` becomes `custom` when the configured
/// model file exists, else `disabled`. A change bumps `settings_meta.revision`.
fn rewrite_embedding_settings(connection: &Connection) -> Result<(), DbError> {
    let values: Vec<(String, String)> = {
        let mut statement = connection.prepare("SELECT key, value FROM settings")?;
        let rows = statement
            .query_map([], |row| Ok((sql_text(row.get(0)?), sql_text(row.get(1)?))))?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };
    let lookup = |key: &str| {
        values
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    };
    let mut changed = false;
    if lookup(OLD_PATH_KEY).is_some() {
        if lookup(NEW_PATH_KEY).is_none() {
            connection.execute(
                "UPDATE settings SET key = ?1, updated_at = CURRENT_TIMESTAMP WHERE key = ?2",
                params![NEW_PATH_KEY, OLD_PATH_KEY],
            )?;
        } else {
            connection.execute("DELETE FROM settings WHERE key = ?1", params![OLD_PATH_KEY])?;
        }
        changed = true;
    }
    if let Some(raw) = lookup(PROVIDER_KEY) {
        let current = display_str(&decode(&raw));
        let stored_path = lookup(NEW_PATH_KEY).or_else(|| lookup(OLD_PATH_KEY));
        let exists = current == "jina" && model_file_exists(connection, &configured_model_path(stored_path.as_deref()));
        let migrated = migrate_embeddings_provider(&current, exists);
        if migrated != current {
            connection.execute(
                "UPDATE settings SET value = ?1, updated_at = CURRENT_TIMESTAMP WHERE key = ?2",
                params![serde_json::to_string(&migrated)?, PROVIDER_KEY],
            )?;
            changed = true;
        }
    }
    if changed {
        // Clients holding the old revision must reload before they can save over the rewritten rows.
        connection.execute(
            "UPDATE settings_meta SET revision = revision + 1, updated_at = CURRENT_TIMESTAMP WHERE id = 1",
            [],
        )?;
    }
    Ok(())
}

/// Display text of a column value (`None` for NULL, `True`/`False` never occur).
fn sql_text(value: rusqlite::types::Value) -> String {
    use rusqlite::types::Value;
    match value {
        Value::Text(text) => text,
        Value::Integer(number) => number.to_string(),
        Value::Real(number) => format!("{number:?}"),
        Value::Null => "None".to_string(),
        Value::Blob(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
    }
}

/// `serialize_setting_value` is compact JSON; a value that is not JSON reads as the raw string.
fn decode(raw: &str) -> Json {
    serde_json::from_str(raw).unwrap_or_else(|_| Json::String(raw.to_string()))
}

/// Display text of a decoded JSON value (`None`, `True`, `False` for null and booleans).
fn display_str(value: &Json) -> String {
    match value {
        Json::String(text) => text.clone(),
        Json::Null => "None".to_string(),
        Json::Bool(true) => "True".to_string(),
        Json::Bool(false) => "False".to_string(),
        other => other.to_string(),
    }
}

/// Truthiness of a decoded JSON value (null, false, zero and empty values are false).
fn truthy(value: &Json) -> bool {
    match value {
        Json::Null => false,
        Json::Bool(flag) => *flag,
        Json::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Json::String(text) => !text.is_empty(),
        Json::Array(items) => !items.is_empty(),
        Json::Object(map) => !map.is_empty(),
    }
}

/// The path the 0008-era app would have used: env alias, then the stored row, then the registry default.
fn configured_model_path(stored: Option<&str>) -> String {
    for alias in OLD_PATH_ENV_ALIASES {
        let raw = std::env::var(alias).unwrap_or_default();
        if !raw.trim().is_empty() {
            return raw.trim().to_string();
        }
    }
    if let Some(stored) = stored {
        let decoded = decode(stored);
        let value = if truthy(&decoded) {
            display_str(&decoded)
        } else {
            String::new()
        };
        if !value.trim().is_empty() {
            return value.trim().to_string();
        }
    }
    OLD_PATH_DEFAULT.to_string()
}

/// `Path(configured).expanduser()`: a leading `~` is the home directory.
fn expand_user(configured: &str) -> PathBuf {
    if configured == "~" || configured.starts_with("~/") || configured.starts_with("~\\") {
        if let Some(home) = dirs::home_dir() {
            return if configured.len() <= 2 {
                home
            } else {
                home.join(&configured[2..])
            };
        }
    }
    PathBuf::from(configured)
}

/// Relative paths are tried against the data directory's parent (`<data_dir>/db/bento.sqlite3`), like the HTTP
/// layer, then against the working directory, like the worker.
fn model_file_exists(connection: &Connection, configured: &str) -> bool {
    let path = expand_user(configured);
    let mut candidates = vec![path.clone()];
    if !path.is_absolute() {
        if let Some(database) = connection
            .path()
            .filter(|database| !database.is_empty() && !database.starts_with("file:"))
        {
            let database = Path::new(database);
            let resolved = std::fs::canonicalize(database).or_else(|_| std::path::absolute(database));
            if let Ok(resolved) = resolved {
                if let Some(data_dir) = resolved.parent().and_then(Path::parent) {
                    let base = data_dir.parent().unwrap_or(data_dir);
                    candidates.insert(0, base.join(&path));
                }
            }
        }
    }
    candidates.iter().any(|candidate| candidate.is_file())
}

// ---- 0010_text_extraction_backfill ----------------------------------------------------------------------------

const BACKFILL_JOB_PREFIX: &str = "job_textbackfill_";
/// Snapshot of `TEXT_EXTRACTION_MIME_TYPES` and of `JobPriority.METADATA` at this revision.
const TEXT_MIME_TYPES: [&str; 4] = ["text/plain", "text/markdown", "text/csv", "application/pdf"];
const REINDEX_PRIORITY: i64 = 2;

/// Queue one `reindex` job with `payload.text_only` when this device has its own live documents.
fn queue_text_backfill(connection: &Connection) -> Result<(), DbError> {
    // `mime_type` may carry parameters (`text/plain; charset=utf-8`): compare the part before `;`.
    let eligible = connection
        .query_row(
            "SELECT 1 FROM assets WHERE deleted_at IS NULL AND origin = 'device' AND \
             lower(trim(CASE WHEN instr(mime_type, ';') > 0 THEN substr(mime_type, 1, instr(mime_type, ';') - 1) \
             ELSE mime_type END)) IN (?1, ?2, ?3, ?4) LIMIT 1",
            params![
                TEXT_MIME_TYPES[0],
                TEXT_MIME_TYPES[1],
                TEXT_MIME_TYPES[2],
                TEXT_MIME_TYPES[3]
            ],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
    if eligible.is_none() {
        return Ok(());
    }
    let now = format_datetime(&Utc::now());
    connection.execute(
        "INSERT INTO jobs (id, type, status, priority, payload, attempts, max_attempts, created_at, updated_at) \
         VALUES (?1, 'reindex', 'queued', ?2, ?3, 0, 3, ?4, ?4)",
        params![
            format!("{BACKFILL_JOB_PREFIX}{}", uuid::Uuid::new_v4().simple()),
            REINDEX_PRIORITY,
            // The catalog's JSON column format (`", "`/`": "` separators).
            r#"{"text_only": true}"#,
            now
        ],
    )?;
    Ok(())
}

// ---- 0015_spaces ------------------------------------------------------------------------------------------------

/// The `personal` space row, with the catalog timestamp format.
fn insert_personal_space(connection: &Connection) -> Result<(), DbError> {
    let now = format_datetime(&Utc::now());
    connection.execute(
        "INSERT INTO spaces (id, kind, role, state, notify, created_at, updated_at) \
         VALUES ('personal', 'personal', 'owner', 'active', 1, ?1, ?1)",
        params![now],
    )?;
    Ok(())
}

#[cfg(test)]
#[path = "migrations_tests.rs"]
mod tests;
