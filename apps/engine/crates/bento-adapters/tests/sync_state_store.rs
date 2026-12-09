//! `SQLiteSyncStateStore` is the one `sync_state` key-value adapter (sync engine and `VaultStatePort`).
//!

mod sync_db_support;

use bento_adapters::sync::SQLiteSyncStateStore;
use bento_domain::spaces::PERSONAL_SPACE_ID;
use sync_db_support::*;

#[tokio::test]
async fn values_round_trip_with_the_injected_clock() {
    let test = TestDb::new();
    let state = SQLiteSyncStateStore::with_clock(test.db.clone(), PERSONAL_SPACE_ID, fixed_now());

    assert_eq!(state.get_value("vault.layout").await.unwrap(), None);
    state.set_value("vault.layout", "first").await.unwrap();
    state.set_value("vault.layout", "second").await.unwrap();
    assert_eq!(
        state.get_value("vault.layout").await.unwrap().as_deref(),
        Some("second")
    );
    assert_eq!(
        test.strings("SELECT updated_at FROM space_sync_state WHERE space_id = 'personal' AND key = 'vault.layout'"),
        vec![now_text()]
    );

    state.delete_value("vault.layout").await.unwrap();
    // Deleting a missing key is a no-op.
    state.delete_value("vault.layout").await.unwrap();
    assert_eq!(state.get_value("vault.layout").await.unwrap(), None);
}
