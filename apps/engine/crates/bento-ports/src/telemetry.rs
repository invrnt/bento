//! Usage statistics: where the local state lives, how batches leave the device and what the device holds.

use async_trait::async_trait;
use bento_domain::errors::DomainError;
use bento_domain::telemetry::{TelemetryBatch, TelemetrySnapshot, TelemetryState};

/// The device-only state (`<data_dir>/telemetry.json`).
pub trait TelemetryStatePort: Send + Sync {
    /// A missing file is the default state; an unreadable one is an error (statistics then stay off).
    fn load(&self) -> Result<TelemetryState, DomainError>;
    fn save(&self, state: &TelemetryState) -> Result<(), DomainError>;
}

/// The statistics endpoint.
#[async_trait]
pub trait TelemetryTransportPort: Send + Sync {
    async fn send(&self, batch: &TelemetryBatch) -> Result<(), DomainError>;
    /// Deletes everything stored under one pseudonym hash.
    async fn forget(&self, install: &str) -> Result<(), DomainError>;
}

/// Counts of what the device holds, for the weekly events.
#[async_trait]
pub trait TelemetrySnapshotPort: Send + Sync {
    async fn snapshot(&self) -> Result<TelemetrySnapshot, DomainError>;
}
