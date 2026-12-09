//! Stage 32: the engine's vault reset is scoped to the personal space, and only the personal space is mounted.
//!
//! (the adapter tests live in `bento-adapters/tests/sync_space_scoping.rs`).

mod sync_support;

use std::collections::BTreeMap;

use bento_adapters::db::engine::DbError;
use bento_adapters::sync::records::put_state;
use bento_application::spaces::SpaceSessions;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::sync_state::{CAPTURE, CURSOR};
use bento_ports::repositories::ClockPort;
use serde_json::{Value, json};
use sync_support::*;

const SHARED: &str = "spc_test_shared_space_0001";

fn outbox_row(device: &SyncDevice, op_id: &str, space_id: &str) {
    device.exec(&format!(
        "INSERT INTO sync_outbox (op_id, hlc, entity, entity_id, kind, fields, size_bytes, created_at, space_id) \
         VALUES ('{op_id}', '0001700000000000-000000-dev_test', 'folder', 'folder_{op_id}', 'upsert', \
         '{{\"name\": \"{op_id}\"}}', 10, '2026-01-01 12:00:00.000000', '{space_id}')"
    ));
}

#[tokio::test]
async fn personal_vault_change_resets_only_the_personal_space() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = SyncClock::new();
    let device = make_cloud_device(tmp.path(), &tmp.path().join("cloud"), "a", &clock);
    create_vault(&device).await;
    let context = device.context().await;
    let now = clock.now();
    let capture = json!({"vault_id": "vlt_previous", "device_id": device.device_id()}).to_string();
    // This device was attached to another vault before.
    device
        .db
        .transaction(|session| {
            let put = |key: &str, value: &str, space: &str| {
                put_state(session.conn(), key, value, &now, space).map_err(|error| DbError::invalid(error.message))
            };
            put(CAPTURE, &capture, PERSONAL_SPACE_ID)?;
            put(CURSOR, "41", PERSONAL_SPACE_ID)?;
            put(CURSOR, "77", SHARED)
        })
        .unwrap();
    outbox_row(&device, "old_personal", PERSONAL_SPACE_ID);
    outbox_row(&device, "shared_pending", SHARED);

    device.engine.prepare(context.clone()).await.unwrap();

    let op_ids: BTreeMap<String, String> = device
        .rows("SELECT op_id, space_id FROM sync_outbox")
        .into_iter()
        .map(|row| {
            (
                row[0].as_str().unwrap().to_string(),
                row[1].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert!(!op_ids.contains_key("old_personal"));
    assert_eq!(op_ids["shared_pending"], SHARED);
    let cursor = |space: &str| {
        device
            .strings(&format!(
                "SELECT value FROM space_sync_state WHERE space_id = '{space}' AND key = '{CURSOR}'"
            ))
            .into_iter()
            .next()
            .flatten()
    };
    assert_eq!(cursor(SHARED).as_deref(), Some("77"));
    assert_ne!(cursor(PERSONAL_SPACE_ID).as_deref(), Some("41"));
    let capture = device
        .strings(&format!("SELECT value FROM sync_state WHERE key = '{CAPTURE}'"))
        .into_iter()
        .next()
        .flatten()
        .unwrap();
    let capture: Value = serde_json::from_str(&capture).unwrap();
    assert_eq!(capture["vault_id"], json!(context.layout.vault_id));
}

#[tokio::test]
async fn space_sessions_expose_only_the_personal_space() {
    let tmp = tempfile::tempdir().unwrap();
    // A device without a vault: the session has no current context.
    let device = make_cloud_device(tmp.path(), &tmp.path().join("cloud"), "a", &SyncClock::new());
    let sessions = SpaceSessions::new(device.vault.clone());
    let spaces: Vec<String> = sessions
        .spaces()
        .await
        .unwrap()
        .into_iter()
        .map(|space| space.space_id)
        .collect();
    assert_eq!(spaces, vec![PERSONAL_SPACE_ID.to_string()]);
    assert!(sessions.current(PERSONAL_SPACE_ID).await.unwrap().is_none());
    assert!(sessions.current(SHARED).await.unwrap().is_none());
    assert_eq!(sessions.require(SHARED).await.unwrap_err().code, "space_not_found");
}
