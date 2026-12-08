//! Port of `bento/infrastructure/db/engine.py`: the app database, wired from settings (composition root).

use bento_adapters::db::engine::{Database, DbError};
use bento_adapters::sync::capture::install_change_capture;

use crate::settings::{settings_database_path, Settings};

/// The app database (`<data_dir>/db/bento.sqlite3`) used by API and worker composition.
///
/// Sync change capture is installed explicitly whenever the storage backend can sync, so every writer of synced
/// tables (drive, photos, devices, catalog) produces sync ops even without the process-wide hook.
pub fn create_app_session_factory(settings: &Settings) -> Result<Database, DbError> {
    let database = Database::open(settings_database_path(settings))?;
    if settings.storage_backend != "local" {
        install_change_capture(&database);
    }
    Ok(database)
}
