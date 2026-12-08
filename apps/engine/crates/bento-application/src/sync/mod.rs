//! Port of `bento/application/sync/`: multi-device sync over the encrypted Sync channel
//! (architecture § Sync Protocol).

pub mod asset_index;
pub mod batching;
pub mod engine;
pub mod envelope;
pub mod keys;
pub mod r#loop;
pub mod ports;
pub mod snapshot;
pub mod state;
pub mod status;

#[cfg(test)]
pub(crate) mod test_support;

pub use asset_index::AssetIndexRecorder;
pub use engine::{EpochFloor, PullResult, SyncEngine, SyncPolicy};
pub use r#loop::{classify_failure, SyncCyclePort, SyncFailure, SyncLoop, SyncLoopPolicy};
pub use status::SyncStatusService;
