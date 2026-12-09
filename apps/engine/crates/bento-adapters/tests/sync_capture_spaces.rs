//! Change capture routes every op to its row's space and drops spaces this device does not capture (Stage 32).
//!
//! Row writes and bulk statements both
//! map to the `Session` helpers (`insert`, `update_where`, `delete_where`), which is what change capture observes.

mod sync_db_support;

use std::collections::BTreeSet;

use bento_adapters::db::engine::{DbError, Session};
use bento_adapters::sync::install_change_capture_with;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use rusqlite::types::Value as SqlValue;
use sync_db_support::*;

const DEVICE: &str = "dev_spaces";
const OTHER: &str = "spc_x";

fn setup() -> TestDb {
    let test = TestDb::new();
    install_change_capture_with(&test.db, ticking_ms(), fixed_now());
    set_capture(&test.db, DEVICE);
    test
}

fn text(value: &str) -> SqlValue {
    SqlValue::Text(value.to_string())
}

/// (space_id, entity, entity_id, kind) of every outbox row in order.
fn outbox(test: &TestDb) -> Vec<(String, String, String, String)> {
    test.conn(|conn| {
        let mut statement = conn
            .prepare("SELECT space_id, entity, entity_id, kind FROM sync_outbox ORDER BY seq")
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    })
}

fn row(space: &str, entity: &str, entity_id: &str, kind: &str) -> (String, String, String, String) {
    (space.into(), entity.into(), entity_id.into(), kind.into())
}

fn triples(test: &TestDb, sql: &str) -> BTreeSet<(String, String, String)> {
    test.conn(|conn| {
        let mut statement = conn.prepare(sql).unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<BTreeSet<_>, _>>()
            .unwrap()
    })
}

fn clock_owners(test: &TestDb) -> BTreeSet<(String, String, String)> {
    triples(test, "SELECT space_id, entity, entity_id FROM sync_field_clocks")
}

fn with_space(mut values: Vec<(&'static str, SqlValue)>, space_id: Option<&str>) -> Vec<(&'static str, SqlValue)> {
    if let Some(space_id) = space_id {
        values.push(("space_id", text(space_id)));
    }
    values
}

fn add_folder(session: &mut Session<'_>, folder_id: &str, space_id: Option<&str>) -> Result<(), DbError> {
    let values = with_space(
        vec![
            ("id", text(folder_id)),
            ("name", text(folder_id)),
            ("created_at", text(&now_text())),
            ("updated_at", text(&now_text())),
        ],
        space_id,
    );
    session.insert("folders", &values)
}

fn add_asset(session: &mut Session<'_>, asset_id: &str, space_id: Option<&str>) -> Result<(), DbError> {
    let values = with_space(
        vec![
            ("id", text(asset_id)),
            ("kind", text("image")),
            ("mode", text("photos")),
            ("filename", text(&format!("{asset_id}.jpg"))),
            ("original_filename", text(&format!("{asset_id}.jpg"))),
            ("mime_type", text("image/jpeg")),
            ("size_bytes", SqlValue::Integer(10)),
            ("sha256", text(&"a".repeat(64))),
            ("processing_state", text("indexed")),
            ("created_at", text(&now_text())),
            ("updated_at", text(&now_text())),
        ],
        space_id,
    );
    session.insert("assets", &values)
}

fn add_album(session: &mut Session<'_>, album_id: &str, space_id: Option<&str>) -> Result<(), DbError> {
    let values = with_space(
        vec![
            ("id", text(album_id)),
            ("title", text(album_id)),
            ("created_at", text(&now_text())),
            ("updated_at", text(&now_text())),
        ],
        space_id,
    );
    session.insert("albums", &values)
}

fn add_item(session: &mut Session<'_>, album_id: &str, asset_id: &str) -> Result<(), DbError> {
    session.insert(
        "album_assets",
        &[
            ("album_id", text(album_id)),
            ("asset_id", text(asset_id)),
            ("created_at", text(&now_text())),
        ],
    )
}

fn add_remote_blob(
    session: &mut Session<'_>,
    blob_id: &str,
    asset_id: &str,
    space_id: Option<&str>,
) -> Result<(), DbError> {
    let values = with_space(
        vec![
            ("id", text(blob_id)),
            ("asset_id", text(asset_id)),
            ("backend", text("telegram")),
            ("kind", text("thumbnail")),
            ("object_key", text(&format!("vault/{blob_id}"))),
            ("size_bytes", SqlValue::Integer(9)),
            ("created_at", text(&now_text())),
        ],
        space_id,
    );
    session.insert("blob_refs", &values)
}

fn add_thumbnail(session: &mut Session<'_>, thumb_id: &str, asset_id: &str, blob_id: &str) -> Result<(), DbError> {
    session.insert(
        "thumbnails",
        &[
            ("id", text(thumb_id)),
            ("asset_id", text(asset_id)),
            ("blob_ref_id", text(blob_id)),
            ("created_at", text(&now_text())),
        ],
    )
}

fn delete_item(session: &mut Session<'_>, album_id: &str, asset_id: &str) -> Result<(), DbError> {
    let deleted = session.delete_where(
        "album_assets",
        "album_id = ? AND asset_id = ?",
        &[text(album_id), text(asset_id)],
    )?;
    assert_eq!(deleted, 1);
    Ok(())
}

#[test]
fn personal_rows_go_to_the_personal_outbox_and_clocks() {
    let test = setup();
    test.write(|session| {
        add_folder(session, "folder_p", None)?;
        add_asset(session, "asset_p", None)?;
        add_album(session, "album_p", None)
    });
    test.write(|session| {
        add_item(session, "album_p", "asset_p")?;
        session.insert(
            "devices",
            &[
                ("id", text("dev_other")),
                ("name", text("Phone")),
                ("platform", text("android")),
                ("public_key", text(&"k".repeat(43))),
                ("added_at", text(&now_text())),
            ],
        )
    });

    let recorded = outbox(&test);
    let entries: Vec<(String, String, String)> = recorded
        .iter()
        .map(|entry| (entry.1.clone(), entry.2.clone(), entry.3.clone()))
        .collect();
    let expected: Vec<(String, String, String)> = [
        ("folder", "folder_p"),
        ("album", "album_p"),
        ("asset", "asset_p"),
        ("album_item", "album_p:asset_p"),
        ("device", "dev_other"),
    ]
    .into_iter()
    .map(|(entity, id)| (entity.to_string(), id.to_string(), "upsert".to_string()))
    .collect();
    assert_eq!(entries, expected);
    assert_eq!(
        recorded.iter().map(|entry| entry.0.clone()).collect::<BTreeSet<_>>(),
        BTreeSet::from([PERSONAL_SPACE_ID.to_string()])
    );
    let owners = clock_owners(&test);
    assert!(!owners.is_empty());
    assert_eq!(
        owners.iter().map(|owner| owner.0.clone()).collect::<BTreeSet<_>>(),
        BTreeSet::from([PERSONAL_SPACE_ID.to_string()])
    );
}

#[test]
fn rows_of_another_space_produce_no_ops_or_clocks() {
    let test = setup();
    test.write(|session| {
        add_folder(session, "folder_x", Some(OTHER))?;
        add_asset(session, "asset_x", Some(OTHER))?;
        add_album(session, "album_x", Some(OTHER))
    });
    test.write(|session| {
        session.update_where("folders", &[("name", text("Renamed"))], "id = ?", &[text("folder_x")])?;
        session.update_where(
            "assets",
            &[("favorite", SqlValue::Integer(1))],
            "id = ?",
            &[text("asset_x")],
        )?;
        Ok(())
    });
    test.write(|session| {
        assert_eq!(session.delete_where("albums", "id = ?", &[text("album_x")])?, 1);
        Ok(())
    });

    assert!(outbox(&test).is_empty());
    assert!(clock_owners(&test).is_empty());
    assert_eq!(test.count("SELECT count(*) FROM sync_purged"), 0);
    assert_eq!(test.count("SELECT count(*) FROM sync_state WHERE key = 'last_hlc'"), 0);
}

#[test]
fn album_items_follow_their_albums_space() {
    let test = setup();
    test.write(|session| {
        add_asset(session, "asset_1", None)?;
        add_album(session, "album_p", None)?;
        add_album(session, "album_x", Some(OTHER))
    });
    test.clear_outbox();
    test.write(|session| {
        add_item(session, "album_p", "asset_1")?;
        add_item(session, "album_x", "asset_1")
    });
    let item = row(PERSONAL_SPACE_ID, "album_item", "album_p:asset_1", "upsert");
    assert_eq!(outbox(&test), vec![item.clone()]);

    test.clear_outbox();
    test.write(|session| {
        delete_item(session, "album_p", "asset_1")?;
        delete_item(session, "album_x", "asset_1")
    });
    // A removed album item travels as an upsert with `removed: true`.
    assert_eq!(outbox(&test), vec![item.clone()]);

    test.write(|session| {
        add_item(session, "album_p", "asset_1")?;
        add_item(session, "album_x", "asset_1")
    });
    test.clear_outbox();
    test.write(|session| {
        session.delete_where("album_assets", "asset_id = ?", &[text("asset_1")])?;
        Ok(())
    });
    assert_eq!(outbox(&test), vec![item]);
}

#[test]
fn bulk_updates_and_deletes_keep_the_rows_space() {
    let test = setup();
    test.write(|session| {
        add_asset(session, "asset_p", None)?;
        add_asset(session, "asset_x", Some(OTHER))
    });
    test.clear_outbox();
    test.write(|session| {
        session.update_where(
            "assets",
            &[("favorite", SqlValue::Integer(1))],
            "id IN (?, ?)",
            &[text("asset_p"), text("asset_x")],
        )?;
        Ok(())
    });
    assert_eq!(
        outbox(&test),
        vec![row(PERSONAL_SPACE_ID, "asset", "asset_p", "upsert")]
    );

    test.clear_outbox();
    test.write(|session| {
        session.delete_where("assets", "id IN (?, ?)", &[text("asset_p"), text("asset_x")])?;
        Ok(())
    });
    assert_eq!(outbox(&test), vec![row(PERSONAL_SPACE_ID, "asset", "asset_p", "purge")]);
    assert_eq!(
        triples(&test, "SELECT space_id, entity, entity_id FROM sync_purged"),
        BTreeSet::from([(
            PERSONAL_SPACE_ID.to_string(),
            "asset".to_string(),
            "asset_p".to_string()
        )])
    );
    assert!(
        clock_owners(&test)
            .iter()
            .all(|owner| owner.2 != "asset_p" && owner.2 != "asset_x")
    );
}

#[test]
fn thumbnails_follow_their_assets_space() {
    let test = setup();
    test.write(|session| {
        add_asset(session, "asset_p", None)?;
        add_asset(session, "asset_x", Some(OTHER))
    });
    test.write(|session| {
        add_remote_blob(session, "blob_p", "asset_p", None)?;
        add_remote_blob(session, "blob_x", "asset_x", Some(OTHER))
    });
    test.clear_outbox();
    test.write(|session| {
        add_thumbnail(session, "thumb_p", "asset_p", "blob_p")?;
        add_thumbnail(session, "thumb_x", "asset_x", "blob_x")
    });
    assert_eq!(
        outbox(&test),
        vec![row(PERSONAL_SPACE_ID, "thumbnail", "thumb_p", "upsert")]
    );
    assert_eq!(
        clock_owners(&test)
            .into_iter()
            .map(|owner| owner.2)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["asset_p".to_string(), "blob_p".to_string(), "thumb_p".to_string()])
    );
}
