//! Stage 32: sync state and the outbox are scoped to one space.
//!
//! Adapter half; the engine's vault reset
//! and `SpaceSessions` live in `bento-infrastructure/tests/sync_space_scoping.rs`.

mod sync_db_support;

use bento_adapters::db::engine::DbError;
use bento_adapters::sync::records::put_state;
use bento_adapters::sync::{SQLiteSyncOutbox, SQLiteSyncStateStore};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::sync_state::{CURSOR, LAST_HLC, LOOP, OPS_SINCE_SNAPSHOT};
use sync_db_support::*;

const SHARED: &str = "spc_test_shared_space_0001";

fn count(test: &TestDb, sql: &str) -> i64 {
    test.count(sql)
}

#[tokio::test]
async fn space_scoped_keys_live_in_space_sync_state_per_space() {
    let test = TestDb::new();
    let personal = SQLiteSyncStateStore::with_clock(test.db.clone(), PERSONAL_SPACE_ID, fixed_now());
    let shared = SQLiteSyncStateStore::with_clock(test.db.clone(), SHARED, fixed_now());

    personal.set_value(CURSOR, "10").await.unwrap();
    shared.set_value(CURSOR, "99").await.unwrap();
    personal.set_value("vault.layout", "{}").await.unwrap();
    personal.set_value(LAST_HLC, "device-wide").await.unwrap();

    assert_eq!(personal.get_value(CURSOR).await.unwrap().as_deref(), Some("10"));
    assert_eq!(shared.get_value(CURSOR).await.unwrap().as_deref(), Some("99"));
    assert_eq!(shared.get_value("vault.layout").await.unwrap(), None);
    // Device-wide keys are shared by every space's store.
    assert_eq!(
        shared.get_value(LAST_HLC).await.unwrap().as_deref(),
        Some("device-wide")
    );
    assert_eq!(
        count(
            &test,
            &format!("SELECT count(*) FROM sync_state WHERE key = '{CURSOR}'")
        ),
        0
    );
    assert_eq!(
        count(&test, "SELECT count(*) FROM sync_state WHERE key = 'vault.layout'"),
        0
    );
    assert_eq!(
        test.strings("SELECT updated_at FROM space_sync_state WHERE space_id = 'personal' AND key = 'vault.layout'"),
        vec![now_text()]
    );
    assert_eq!(
        count(
            &test,
            &format!("SELECT count(*) FROM sync_state WHERE key = '{LAST_HLC}'")
        ),
        1
    );

    shared.delete_value(CURSOR).await.unwrap();
    assert_eq!(shared.get_value(CURSOR).await.unwrap(), None);
    assert_eq!(personal.get_value(CURSOR).await.unwrap().as_deref(), Some("10"));
}

#[tokio::test]
async fn applied_batches_are_idempotent_per_space() {
    let test = TestDb::new();
    test.exec(&format!(
        "INSERT INTO sync_applied_batches (space_id, batch_id, message_id, applied_at) \
         VALUES ('{PERSONAL_SPACE_ID}', 'b1', 5, '{}')",
        now_text()
    ));
    assert!(
        SQLiteSyncStateStore::new(test.db.clone())
            .is_batch_applied("b1")
            .await
            .unwrap()
    );
    assert!(
        !SQLiteSyncStateStore::for_space(test.db.clone(), SHARED)
            .is_batch_applied("b1")
            .await
            .unwrap()
    );
}

/// An outbox row as the capture writes it.
pub fn insert_outbox_row(test: &TestDb, op_id: &str, space_id: &str) {
    test.exec(&format!(
        "INSERT INTO sync_outbox (op_id, hlc, entity, entity_id, kind, fields, size_bytes, created_at, space_id) \
         VALUES ('{op_id}', '0001700000000000-000000-dev_test', 'folder', 'folder_{op_id}', 'upsert', \
         '{{\"name\": \"{op_id}\"}}', 10, '{}', '{space_id}')",
        now_text()
    ));
}

#[tokio::test]
async fn outbox_reads_and_clears_only_its_space() {
    let test = TestDb::new();
    for (index, space_id) in [PERSONAL_SPACE_ID, SHARED, PERSONAL_SPACE_ID].into_iter().enumerate() {
        insert_outbox_row(&test, &format!("op{index}"), space_id);
    }
    let personal = SQLiteSyncOutbox::with_clock(test.db.clone(), PERSONAL_SPACE_ID, fixed_ms(1_000), fixed_now());
    let shared = SQLiteSyncOutbox::with_clock(test.db.clone(), SHARED, fixed_ms(1_000), fixed_now());
    let ids = |entries: Vec<bento_ports::sync::OutboxEntry>| -> Vec<String> {
        entries.into_iter().map(|entry| entry.operation.op_id).collect()
    };

    assert_eq!(ids(personal.page(0, 1000).await.unwrap()), vec!["op0", "op2"]);
    assert_eq!(ids(shared.page(0, 1000).await.unwrap()), vec!["op1"]);
    assert_eq!(shared.backlog(0).await.unwrap().count, 1);
    // Another space's seqs: no-op.
    let shared_seqs: Vec<i64> = shared
        .page(0, 1000)
        .await
        .unwrap()
        .iter()
        .map(|entry| entry.seq)
        .collect();
    personal.remove(&shared_seqs).await.unwrap();
    assert_eq!(shared.backlog(0).await.unwrap().count, 1);

    personal.clear().await.unwrap();
    assert_eq!(personal.backlog(0).await.unwrap().count, 0);
    assert_eq!(ids(shared.page(0, 1000).await.unwrap()), vec!["op1"]);
}

#[test]
fn put_state_routes_by_key_inside_a_session() {
    let test = TestDb::new();
    test.write(|session| {
        put_state(session.conn(), OPS_SINCE_SNAPSHOT, "3", &NOW, SHARED)
            .map_err(|error| DbError::invalid(error.message))?;
        put_state(session.conn(), LOOP, "{}", &NOW, PERSONAL_SPACE_ID).map_err(|error| DbError::invalid(error.message))
    });
    assert_eq!(
        count(
            &test,
            &format!(
                "SELECT count(*) FROM space_sync_state WHERE space_id = '{SHARED}' AND key = '{OPS_SINCE_SNAPSHOT}'"
            )
        ),
        1
    );
    assert_eq!(
        count(
            &test,
            &format!("SELECT count(*) FROM space_sync_state WHERE space_id = 'personal' AND key = '{LOOP}'")
        ),
        1
    );
    assert_eq!(
        count(&test, &format!("SELECT count(*) FROM sync_state WHERE key = '{LOOP}'")),
        0
    );
}
