pub mod base;
pub mod clock;
pub mod engine;
pub mod exif_repair;
pub mod migrations;
pub mod models;

pub use engine::{
    Database, DatabaseOptions, DbError, RowChange, RowOp, Session, SessionFactoryHook, SessionHook,
    add_session_factory_hook, create_session_factory, enable_wal, remove_session_factory_hook, session_scope,
    sqlite_url,
};

#[cfg(test)]
pub(crate) mod test_support {
    //! Shared fixtures of the adapter tests.
    use std::sync::Arc;

    use chrono::{DateTime, TimeZone, Utc};
    use parking_lot::Mutex;
    use rusqlite::params_from_iter;
    use rusqlite::types::Value;

    use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, AssetOrigin, ProcessingState};
    use bento_domain::photo_layout::Placement;
    use bento_domain::spaces::PERSONAL_SPACE_ID;
    use bento_ports::repositories::ClockPort;

    use super::Database;

    pub const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    pub fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
    }

    /// `FixedClock` / `MutableClock`.
    pub struct FixedClock(pub Mutex<DateTime<Utc>>);

    impl FixedClock {
        pub fn new(at: DateTime<Utc>) -> Arc<Self> {
            Arc::new(Self(Mutex::new(at)))
        }
        pub fn advance(&self, delta: chrono::TimeDelta) {
            let mut current = self.0.lock();
            *current += delta;
        }
    }

    impl ClockPort for FixedClock {
        fn now(&self) -> DateTime<Utc> {
            *self.0.lock()
        }
    }

    /// `migrated_session_factory(tmp_path)`: a database at head in a temporary directory.
    pub fn migrated_database() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let database = Database::open(dir.path().join("bento.sqlite3")).unwrap();
        (dir, database)
    }

    /// What `EXPLAIN QUERY PLAN` says about `sql`, one step per line.
    pub fn query_plan(database: &Database, sql: &str, params: &[Value]) -> String {
        database
            .with_conn(|conn| {
                let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                let steps = statement.query_map(params_from_iter(params.iter()), |row| row.get::<_, String>(3))?;
                Ok(steps.collect::<rusqlite::Result<Vec<_>>>()?.join("\n"))
            })
            .unwrap()
    }

    pub fn make_asset(
        asset_id: &str,
        sha256: &str,
        folder_id: Option<&str>,
        kind: AssetKind,
        mode: AssetMode,
    ) -> Asset {
        make_named_asset(asset_id, "receipt.pdf", sha256, folder_id, kind, mode)
    }

    pub fn make_named_asset(
        asset_id: &str,
        filename: &str,
        sha256: &str,
        folder_id: Option<&str>,
        kind: AssetKind,
        mode: AssetMode,
    ) -> Asset {
        let mut exif = serde_json::Map::new();
        exif.insert("camera".into(), serde_json::Value::String("test".into()));
        Asset {
            id: asset_id.to_string(),
            kind,
            mode,
            folder_id: folder_id.map(str::to_string),
            filename: filename.to_string(),
            metadata: AssetMetadata {
                original_filename: filename.to_string(),
                mime_type: if kind == AssetKind::Pdf {
                    "application/pdf"
                } else {
                    "image/jpeg"
                }
                .to_string(),
                size_bytes: 128,
                sha256: sha256.to_string(),
                taken_at: None,
                exif: if kind == AssetKind::Image { Some(exif) } else { None },
                taken_offset_min: None,
                taken_local: None,
                taken_source: None,
                width: None,
                height: None,
                duration_ms: None,
                gps_lat: None,
                gps_lon: None,
                camera_make: None,
                camera_model: None,
                media_subtype: None,
                motion_video_bytes: None,
                thumbhash: None,
            },
            processing_state: ProcessingState::Indexed,
            favorite: false,
            created_at: now(),
            updated_at: now(),
            deleted_at: None,
            origin: Some(AssetOrigin::Device),
            placement: Placement::Auto,
            rotation: 0,
            replaced_by: None,
            space_id: PERSONAL_SPACE_ID.to_string(),
        }
    }
}

#[cfg(test)]
#[path = "catalog_round_trip_tests.rs"]
mod catalog_round_trip_tests;
