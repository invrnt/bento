//! Multi-device sync over the encrypted Sync channel
//! (architecture § Sync Protocol).

pub mod asset_index;
pub mod batching;
pub mod engine;
pub mod envelope;
pub mod key_shares;
pub mod keys;
pub mod r#loop;
mod passed_entities;
pub mod ports;
pub mod shared;
pub mod snapshot;
pub(crate) mod social;
pub mod state;
pub mod status;

#[cfg(test)]
pub(crate) mod test_support;

pub use asset_index::AssetIndexRecorder;
pub use engine::{EpochFloor, PullResult, SyncEngine, SyncPolicy};
pub use r#loop::{SyncCyclePort, SyncFailure, SyncLoop, SyncLoopPolicy, classify_failure};
pub use status::SyncStatusService;
