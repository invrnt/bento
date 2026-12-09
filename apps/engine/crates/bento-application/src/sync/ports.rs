//! The traits live in `bento_ports::sync` so adapters can implement them; re-exported here.

pub use bento_ports::sync::{
    AssetIndexRecorderPort, EmbeddingIndexRecord, FullStatePublisherPort, HoldStatePort, SyncApplierPort,
    SyncOutboxStorePort, SyncStateStorePort,
};
