//! SQLite adapters of the sync engine (change capture, outbox, apply, snapshots).
pub mod apply;
pub mod capture;
pub mod files_channel;
pub mod index_data;
pub mod mapping;
mod placements;
pub mod records;
pub mod snapshot_source;
pub mod space_apply;
pub mod store;

#[cfg(test)]
pub(crate) mod test_support;

use std::sync::Arc;

use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_ports::indexing::SyncIndexTriggerPort;
use bento_ports::repositories::ClockPort;

use crate::db::engine::Database;

pub use apply::SQLiteSyncApplier;
pub use capture::{
    ChangeCapture, SYNC_APPLY, configure_change_capture, install_change_capture, install_change_capture_with,
};
pub use index_data::{ActiveSpaceResolver, AssetIndexData};
pub use records::{Now, NowMs, system_now, system_now_fn, system_now_ms, system_now_ms_fn};
pub use snapshot_source::{SQLiteFullStatePublisher, SQLiteSnapshotSource};
pub use store::{SQLiteHlcSource, SQLiteHoldState, SQLiteSyncOutbox, SQLiteSyncStateStore};

/// Keyword arguments of `SQLiteSyncAdapters.create` (defaults via `Default`).
#[derive(Clone)]
pub struct SQLiteSyncAdaptersOptions {
    pub space_id: String,
    pub vector_dimensions: Option<i64>,
    pub legacy_provider: Option<String>,
    pub active_space: Option<ActiveSpaceResolver>,
    pub on_applied: Option<Arc<dyn SyncIndexTriggerPort>>,
    pub now_ms: NowMs,
    pub now: Now,
}

impl Default for SQLiteSyncAdaptersOptions {
    fn default() -> Self {
        Self {
            space_id: PERSONAL_SPACE_ID.to_owned(),
            vector_dimensions: None,
            legacy_provider: None,
            active_space: None,
            on_applied: None,
            now_ms: system_now_ms_fn(),
            now: system_now_fn(),
        }
    }
}

/// Every SQLite-side sync adapter over one database, for one space (`space_id`).
///
/// State, outbox, applier, snapshots and publisher are that space's; the HLC, holds and index are device-wide.
#[derive(Clone)]
pub struct SQLiteSyncAdapters {
    pub state: Arc<SQLiteSyncStateStore>,
    pub outbox: Arc<SQLiteSyncOutbox>,
    pub hlc: Arc<SQLiteHlcSource>,
    pub holds: Arc<SQLiteHoldState>,
    pub applier: Arc<SQLiteSyncApplier>,
    pub snapshots: Arc<SQLiteSnapshotSource>,
    pub publisher: Arc<SQLiteFullStatePublisher>,
    pub index: Arc<AssetIndexData>,
    pub space_id: String,
}

impl SQLiteSyncAdapters {
    /// `legacy_provider`/`active_space` name this device's active embedding space when no managed space is active
    /// in `embedding_spaces` (see `AssetIndexData`): peer vectors in that space are indexed.
    pub fn create(db: Database, clock: Arc<dyn ClockPort>, options: SQLiteSyncAdaptersOptions) -> Self {
        let SQLiteSyncAdaptersOptions {
            space_id,
            vector_dimensions,
            legacy_provider,
            active_space,
            on_applied,
            now_ms,
            now,
        } = options;
        let index = Arc::new(AssetIndexData::new(
            db.clone(),
            clock,
            vector_dimensions,
            legacy_provider,
            active_space,
        ));
        Self {
            state: Arc::new(SQLiteSyncStateStore::with_clock(db.clone(), &space_id, now.clone())),
            outbox: Arc::new(SQLiteSyncOutbox::with_clock(
                db.clone(),
                &space_id,
                now_ms.clone(),
                now.clone(),
            )),
            hlc: Arc::new(SQLiteHlcSource::with_clock(db.clone(), now_ms.clone(), now.clone())),
            holds: Arc::new(SQLiteHoldState::new(db.clone())),
            applier: Arc::new(SQLiteSyncApplier::with_clock(
                db.clone(),
                &space_id,
                Some(index.clone()),
                on_applied,
                now_ms.clone(),
                now.clone(),
            )),
            snapshots: Arc::new(SQLiteSnapshotSource::new(db.clone(), index.clone(), &space_id)),
            publisher: Arc::new(SQLiteFullStatePublisher::with_clock(
                db,
                index.clone(),
                &space_id,
                now_ms,
                now,
            )),
            index,
            space_id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_support::{NOW, TestDb};

    struct Clock;

    impl ClockPort for Clock {
        fn now(&self) -> chrono::DateTime<chrono::Utc> {
            *NOW
        }
    }

    #[test]
    fn adapter_bundle_is_built_for_one_space() {
        let test = TestDb::new();
        let adapters = SQLiteSyncAdapters::create(
            test.db.clone(),
            Arc::new(Clock),
            SQLiteSyncAdaptersOptions {
                space_id: "spc_family".into(),
                ..Default::default()
            },
        );
        assert_eq!(adapters.space_id, "spc_family");
        assert_eq!(adapters.state.space_id(), "spc_family");
        assert_eq!(adapters.outbox.space_id(), "spc_family");
        assert_eq!(adapters.applier.space_id(), "spc_family");
        assert_eq!(adapters.snapshots.space_id(), "spc_family");
        assert_eq!(adapters.publisher.space_id(), "spc_family");
        let _: Arc<dyn bento_ports::sync::SyncApplyPort> = adapters.applier.clone();
        let _: Arc<dyn bento_ports::sync::SnapshotSourcePort> = adapters.snapshots.clone();
        let _: Arc<dyn bento_ports::sync::SyncOutboxPort> = adapters.outbox.clone();
        let _: Arc<dyn bento_ports::sync::HlcSourcePort> = adapters.hlc.clone();
    }
}
