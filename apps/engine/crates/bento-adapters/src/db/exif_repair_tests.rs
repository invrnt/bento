use rusqlite::params;
use serde_json::json;

use bento_domain::assets::{AssetKind, AssetMode};

use super::*;
use crate::db::Database;
use crate::db::migrations::{DATA_REPAIRS, data_repairs_done, run_data_repairs};
use crate::db::test_support::{SHA, make_asset, migrated_database};
use crate::repositories::mappers::asset_to_model;

/// EXIF as the engine stored it before the fix: southern latitude, western longitude, GPS date, no offset.
fn broken_exif() -> Value {
    json!({
        "Make": "Google",
        "DateTimeOriginal": "2024:03:05 10:00:00",
        "GPSDateStamp": ["2024:03:05"],
        "GPSTimeStamp": [13.0, 0.0, 0.0],
        "GPSLatitude": [33.0, 52.0, 4.2],
        "GPSLatitudeRef": ["S"],
        "GPSLongitude": [70.0, 40.0, 0.0],
        "GPSLongitudeRef": ["W"],
        "GPSProcessingMethod": ["4153434949"],
    })
}

/// An asset row with `exif` and the derived columns the broken engine wrote (positive coordinates, `exif_zone`).
fn insert_asset(database: &Database, id: &str, exif: &Value, taken_source: &str) {
    let mut asset = make_asset(id, SHA, None, AssetKind::Image, AssetMode::Photos);
    asset.metadata.exif = exif.as_object().cloned();
    let model = asset_to_model(&asset);
    database
        .transaction(|session| {
            session.insert_model(&model)?;
            session.conn().execute(
                "UPDATE assets SET gps_lat = 33.867833, gps_lon = 70.666667, taken_at = '2024-03-05 10:00:00.000000', \
                 taken_offset_min = NULL, taken_local = '2024-03-05T10:00:00.000000', taken_source = ?1 WHERE id = ?2",
                params![taken_source, id],
            )?;
            Ok(())
        })
        .unwrap();
}

/// exif, gps_lat, gps_lon, taken_at, taken_offset_min, taken_local, taken_source, updated_at.
type Derived = (
    String,
    Option<f64>,
    Option<f64>,
    String,
    Option<i64>,
    String,
    String,
    String,
);

fn derived(database: &Database, id: &str) -> Derived {
    database
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT exif, gps_lat, gps_lon, taken_at, taken_offset_min, taken_local, taken_source, updated_at \
                 FROM assets WHERE id = ?1",
                [id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                    ))
                },
            )?)
        })
        .unwrap()
}

fn repair(database: &Database) -> usize {
    database
        .transaction(|session| repair_listed_exif_text(session.conn()))
        .unwrap()
}

#[test]
fn broken_rows_get_signed_coordinates_and_gps_capture_times() {
    let (_dir, database) = migrated_database();
    insert_asset(&database, "asset_zone", &broken_exif(), "exif_zone");
    assert_eq!(repair(&database), 1);

    let (exif, lat, lon, taken_at, offset, local, source, _) = derived(&database, "asset_zone");
    let exif: Value = serde_json::from_str(&exif).unwrap();
    assert_eq!(exif["GPSLatitudeRef"], json!("S"));
    assert_eq!(exif["GPSLongitudeRef"], json!("W"));
    assert_eq!(exif["GPSDateStamp"], json!("2024:03:05"));
    // Not an ASCII tag with a list shape: left as it was.
    assert_eq!(exif["GPSProcessingMethod"], json!(["4153434949"]));
    assert_eq!((lat, lon), (Some(-33.867833), Some(-70.666667)));
    assert_eq!(taken_at, "2024-03-05 13:00:00.000000");
    assert_eq!(offset, Some(-180));
    assert_eq!(local, "2024-03-05T10:00:00.000000");
    assert_eq!(source, "exif_gps");
}

#[test]
fn user_dates_and_sound_rows_are_left_alone() {
    let (_dir, database) = migrated_database();
    insert_asset(&database, "asset_user", &broken_exif(), "user");
    let mut sound = broken_exif();
    for tag in ["GPSDateStamp", "GPSLatitudeRef", "GPSLongitudeRef"] {
        let unwrapped = sound[tag][0].clone();
        sound[tag] = unwrapped;
    }
    insert_asset(&database, "asset_sound", &sound, "exif_zone");
    let sound_before = derived(&database, "asset_sound");

    assert_eq!(repair(&database), 1);

    let (_, lat, lon, taken_at, offset, local, source, _) = derived(&database, "asset_user");
    assert_eq!((lat, lon), (Some(-33.867833), Some(-70.666667)));
    assert_eq!(
        (taken_at.as_str(), offset, local.as_str(), source.as_str()),
        ("2024-03-05 10:00:00.000000", None, "2024-03-05T10:00:00.000000", "user")
    );
    assert_eq!(derived(&database, "asset_sound"), sound_before);
}

#[test]
fn the_repair_is_idempotent() {
    let (_dir, database) = migrated_database();
    insert_asset(&database, "asset_zone", &broken_exif(), "exif_zone");
    assert_eq!(repair(&database), 1);
    let once = derived(&database, "asset_zone");
    assert_eq!(repair(&database), 0);
    assert_eq!(derived(&database, "asset_zone"), once);
}

#[test]
fn the_upgrade_runs_each_data_repair_once() {
    let (dir, database) = migrated_database();
    let path = dir.path().join("bento.sqlite3");
    // A new catalog has nothing to repair.
    assert_eq!(database.with_conn(data_repairs_done).unwrap(), DATA_REPAIRS.len());

    // A catalog the broken engine wrote: at head, repairs not done yet.
    insert_asset(&database, "asset_zone", &broken_exif(), "exif_zone");
    database
        .with_conn(|conn| Ok(conn.pragma_update(None, "user_version", 0)?))
        .unwrap();
    drop(database);
    let reopened = Database::open(&path).unwrap();
    let (_, lat, _, _, _, _, source, _) = derived(&reopened, "asset_zone");
    assert_eq!((lat, source.as_str()), (Some(-33.867833), "exif_gps"));
    assert_eq!(reopened.with_conn(data_repairs_done).unwrap(), DATA_REPAIRS.len());

    // Recorded: a row broken again later (an old peer's op) is not touched by the next start.
    reopened
        .with_conn(|conn| {
            conn.execute(
                "UPDATE assets SET exif = ?1, gps_lat = 1.0 WHERE id = 'asset_zone'",
                [broken_exif().to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    let mut connection = rusqlite::Connection::open(&path).unwrap();
    run_data_repairs(&mut connection).unwrap();
    drop(connection);
    let (_, lat, ..) = derived(&reopened, "asset_zone");
    assert_eq!(lat, Some(1.0));
}
