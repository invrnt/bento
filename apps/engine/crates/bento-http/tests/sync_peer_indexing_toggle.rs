//! `PATCH /api/settings/values` toggling `index_peer_assets` from false to true queues one deduplicated `reindex`
//! job (the peer backfill), and turning OCR on while peer indexing is off queues nothing.

mod common;

use serde_json::json;

use bento_adapters::db::engine::{DbError, create_session_factory, sqlite_url};
use bento_infrastructure::settings::settings_database_path;
use common::{App, migrated_local_settings, serial};

/// Statuses of the `reindex` jobs in the app's catalog.
fn reindex_jobs(app: &App) -> Vec<String> {
    let db = create_session_factory(&sqlite_url(&settings_database_path(&app.settings))).unwrap();
    db.with_conn(|conn| {
        let mut statement = conn.prepare("SELECT status FROM jobs WHERE type = 'reindex' ORDER BY created_at")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
    })
    .unwrap()
}

#[tokio::test]
async fn http_settings_toggle_index_peer_assets_enqueues_reindex_job() {
    let _serial = serial();
    let dir = tempfile::tempdir().unwrap();
    let app = App::desktop_open(migrated_local_settings(&dir.path().join("data")));

    // Disabling index_peer_assets while activating ocr_provider="mock" must NOT queue a reindex.
    let disabled = app
        .patch_json(
            "/api/settings/values",
            json!({"revision": 0, "values": {"index_peer_assets": false, "ocr_provider": "mock"}}),
        )
        .await
        .expect(200);
    assert_eq!(disabled["revision"], 1);
    assert_eq!(disabled["values"]["index_peer_assets"]["value"], false);
    assert_eq!(disabled["values"]["ocr_provider"]["value"], "mock");
    assert!(reindex_jobs(&app).is_empty());

    // false -> true with an OCR provider active MUST queue one reindex.
    let enabled = app
        .patch_json(
            "/api/settings/values",
            json!({"revision": 1, "values": {"index_peer_assets": true}}),
        )
        .await
        .expect(200);
    assert_eq!(enabled["revision"], 2);
    assert_eq!(enabled["values"]["index_peer_assets"]["value"], true);
    assert_eq!(reindex_jobs(&app), vec!["queued".to_string()]);

    // Toggling again while the reindex is still queued deduplicates it.
    app.patch_json(
        "/api/settings/values",
        json!({"revision": 2, "values": {"index_peer_assets": false}}),
    )
    .await
    .expect(200);
    app.patch_json(
        "/api/settings/values",
        json!({"revision": 3, "values": {"index_peer_assets": true}}),
    )
    .await
    .expect(200);
    assert_eq!(reindex_jobs(&app).len(), 1);
}
