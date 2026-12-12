//! Schema migrations without the desktop launcher.
//!
//! The schema and its migrations are compiled into the engine (`bento_adapters::db`), so there is no migrations
//! directory to locate: `head_revision` is the compiled head, and `run_migrations` creates a new catalog at head or
//! upgrades one written by any earlier Bento version (Alembic `0001_initial_sqlite_schema` onward) in
//! place, with the same result as `alembic upgrade head`. `alembic_version` moves with every step, so the
//! recorded revision stays accurate; a revision newer than the compiled head is refused with a clear error.

use std::path::{Path, PathBuf};
use std::time::Instant;

use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value, json};

use bento_adapters::db::engine::{
    self as db_engine, DbError, enable_wal, register_sqlite_vec, run_data_repairs, upgrade,
};

use crate::settings::{Settings, settings_database_path};

/// Same layout `make setup` creates (see scripts/doctor), so `make doctor` accepts launcher-created data directories.
pub const DATA_DIR_LAYOUT: [&str; 6] = ["db", "cache", "uploads", "models", "journal", "config"];

/// The catalog cannot be brought to head (unknown revision, or an upgrade that stopped early).
#[derive(Debug, thiserror::Error)]
pub enum MigrationLayoutError {
    #[error("Upgrade stopped at {found:?}, expected {expected:?}")]
    Stopped { found: Option<String>, expected: String },
    #[error(transparent)]
    Database(#[from] DbError),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq)]
pub struct MigrationResult {
    pub from_revision: Option<String>,
    pub to_revision: String,
    pub ran: bool,
    pub ms: f64,
}

impl MigrationResult {
    pub fn as_dict(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("from".into(), json!(self.from_revision));
        map.insert("to".into(), json!(self.to_revision));
        map.insert("ran".into(), json!(self.ran));
        map.insert("ms".into(), json!(self.ms));
        map
    }
}

/// The single head revision compiled into the engine.
pub fn head_revision() -> &'static str {
    db_engine::head_revision()
}

/// The catalog's `alembic_version`, or None for a new, unreadable or unversioned database (read-only open).
pub fn current_revision(database_path: &Path) -> Option<String> {
    if !database_path.is_file() {
        return None;
    }
    let connection = Connection::open_with_flags(
        database_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    connection
        .query_row("SELECT version_num FROM alembic_version", [], |row| {
            row.get::<_, String>(0)
        })
        .ok()
}

/// Create `path` owner-only (0700) when missing; an existing directory keeps its mode, and missing parents get the
/// default one. The data directory holds the plaintext catalog and blob cache. Windows ignores the mode.
pub fn create_private_dir(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        builder.mode(0o700);
        match builder.create(path) {
            Ok(()) => {
                // `mkdir` modes are masked by the umask; 0700 survives any usual umask, but set
                // it explicitly so a restrictive-but-odd umask cannot widen it.
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
                Ok(())
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && path.is_dir() => Ok(()),
            Err(error) => Err(error),
        }
    }
    #[cfg(not(unix))]
    {
        match builder.create(path) {
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && path.is_dir() => Ok(()),
            other => other,
        }
    }
}

pub fn prepare_data_dir(settings: &Settings) -> std::io::Result<PathBuf> {
    let data_dir = PathBuf::from(&settings.data_dir);
    create_private_dir(&data_dir)?;
    for child in DATA_DIR_LAYOUT {
        create_private_dir(&data_dir.join(child))?;
    }
    Ok(settings_database_path(settings))
}

/// Upgrade the catalog of `settings` to head and run its pending data repairs; a fast no-op when already there.
pub fn run_migrations(settings: &Settings) -> Result<MigrationResult, MigrationLayoutError> {
    let started = Instant::now();
    let database_path = prepare_data_dir(settings)?;
    let head = head_revision().to_string();
    let before = current_revision(&database_path);
    if before.as_deref() == Some(head.as_str()) {
        // Already at head: only the post-head data repairs may be pending (a fast no-op once they ran).
        register_sqlite_vec();
        let mut connection = Connection::open(&database_path)?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        // Migrations run before the API and the worker open the catalog: the switch to WAL never waits on them.
        enable_wal(&connection);
        run_data_repairs(&mut connection)?;
        drop(connection);
        return Ok(MigrationResult {
            from_revision: before,
            to_revision: head,
            ran: false,
            ms: elapsed_ms(started),
        });
    }
    register_sqlite_vec();
    let mut connection = Connection::open(&database_path)?;
    connection.busy_timeout(std::time::Duration::from_secs(5))?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    enable_wal(&connection);
    upgrade(&mut connection)?;
    drop(connection);
    let after = current_revision(&database_path);
    if after.as_deref() != Some(head.as_str()) {
        return Err(MigrationLayoutError::Stopped {
            found: after,
            expected: head,
        });
    }
    Ok(MigrationResult {
        from_revision: before,
        to_revision: head,
        ran: true,
        ms: elapsed_ms(started),
    })
}

fn elapsed_ms(started: Instant) -> f64 {
    (started.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings_for(data_dir: &Path) -> Settings {
        Settings {
            data_dir: data_dir.to_string_lossy().into_owned(),
            ..Settings::default()
        }
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn prepare_data_dir_creates_an_owner_only_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("parent").join("data");
        let database_path = prepare_data_dir(&settings_for(&data_dir)).unwrap();
        assert_eq!(database_path, data_dir.join("db").join("bento.sqlite3"));
        assert_eq!(mode(&data_dir), 0o700);
        assert!(DATA_DIR_LAYOUT.iter().all(|child| mode(&data_dir.join(child)) == 0o700));
        assert_ne!(mode(&tmp.path().join("parent")), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn existing_directories_keep_their_mode() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        std::fs::create_dir(&data_dir).unwrap();
        std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o750)).unwrap();
        create_private_dir(&data_dir).unwrap();
        prepare_data_dir(&settings_for(&data_dir)).unwrap();
        assert_eq!(mode(&data_dir), 0o750);
        assert_eq!(mode(&data_dir.join("cache")), 0o700);
    }

    #[test]
    fn run_migrations_creates_then_is_a_no_op_at_head() {
        let tmp = tempfile::tempdir().unwrap();
        let settings = settings_for(&tmp.path().join("data"));
        let first = run_migrations(&settings).unwrap();
        assert_eq!(first.from_revision, None);
        assert_eq!(first.to_revision, head_revision());
        assert!(first.ran);
        let second = run_migrations(&settings).unwrap();
        assert_eq!(second.from_revision.as_deref(), Some(head_revision()));
        assert!(!second.ran);
        assert_eq!(second.as_dict()["ran"], json!(false));
        assert_eq!(
            current_revision(&settings_database_path(&settings)).as_deref(),
            Some(head_revision())
        );
    }

    #[test]
    fn run_migrations_upgrades_a_released_legacy_catalog_in_place() {
        // v0.1.0 / v0.1.1 shipped Alembic head `0013_thumbnail_packs`.
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../bento-adapters/tests/fixtures/alembic/0013_thumbnail_packs.sql");
        let tmp = tempfile::tempdir().unwrap();
        let settings = settings_for(&tmp.path().join("data"));
        let database_path = prepare_data_dir(&settings).unwrap();
        Connection::open(&database_path)
            .unwrap()
            .execute_batch(&std::fs::read_to_string(fixture).unwrap())
            .unwrap();

        let result = run_migrations(&settings).unwrap();

        assert_eq!(result.from_revision.as_deref(), Some("0013_thumbnail_packs"));
        assert_eq!(result.to_revision, head_revision());
        assert!(result.ran);
        assert_eq!(current_revision(&database_path).as_deref(), Some(head_revision()));
    }
}
