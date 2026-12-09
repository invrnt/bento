//! A device whose Telegram session was closed (e.g. removed from another device) learns `device_removed` as early
//! as the protocol allows: from local evidence while signed out, and before `ready` after it signs in again.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;

use bento_application::vault::{SyncSignalPort, SyncSignalResolver};
use bento_domain::errors::DomainError;
use bento_domain::sync::{SyncState, SyncStatus};
use bento_domain::vault::VaultState;
use bento_ports::pairing::DeviceRepositoryPort;
use bento_ports::repositories::ClockPort;

use crate::support::{DeviceOptions, make_vault_device, make_vault_device_with};

#[derive(Default)]
struct FakeSync {
    last_pull_at: Mutex<Option<DateTime<Utc>>>,
    requests: AtomicUsize,
}

#[async_trait]
impl SyncSignalPort for FakeSync {
    async fn status(&self) -> Result<SyncStatus, DomainError> {
        let mut status = SyncStatus::new(SyncState::Idle);
        status.last_pull_at = *self.last_pull_at.lock();
        Ok(status)
    }

    async fn request_sync(&self) -> Result<(), DomainError> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn signed_in_again_the_vault_waits_for_a_pull_before_reporting_ready() {
    let tmp = tempfile::tempdir().unwrap();
    let sync = Arc::new(FakeSync::default());
    let signal = Arc::clone(&sync);
    let resolver: SyncSignalResolver = Arc::new(move || Ok(Some(Arc::clone(&signal) as Arc<dyn SyncSignalPort>)));
    let device = make_vault_device_with(
        tmp.path(),
        &tmp.path().join("cloud"),
        "phone",
        DeviceOptions {
            sync: Some(resolver),
            ..DeviceOptions::default()
        },
    );
    device.sign_in().await;
    device.vault.create().await.unwrap();
    *sync.last_pull_at.lock() = Some(device.clock.now());
    assert_eq!(device.vault.status().await.unwrap().state, VaultState::Ready);

    // The session is gone (closed from another device, or logged out).
    device.runtime.account.log_out().await.unwrap();
    device.vault.invalidate();
    device.clock.advance(Duration::seconds(5));
    let lost = device.vault.status().await.unwrap();
    assert_eq!(lost.state, VaultState::SignedOut);
    assert_eq!(lost.reason.as_deref(), Some("session_closed"));

    device.sign_in().await;
    device.vault.invalidate();
    // Not `ready` before a pull.
    assert_eq!(device.vault.status().await.unwrap().state, VaultState::Bootstrapping);
    assert!(sync.requests.load(Ordering::SeqCst) >= 1);
    device.clock.advance(Duration::seconds(5));
    *sync.last_pull_at.lock() = Some(device.clock.now()); // the pull ran (and found no removal)
    assert_eq!(device.vault.status().await.unwrap().state, VaultState::Ready);
    assert_eq!(device.vault.status().await.unwrap().state, VaultState::Ready); // the marker is cleared
}

#[tokio::test]
async fn signed_out_device_reports_device_removed_from_its_registry_row() {
    let tmp = tempfile::tempdir().unwrap();
    let device = make_vault_device(tmp.path(), &tmp.path().join("cloud"), "phone");
    device.sign_in().await;
    device.vault.create().await.unwrap();
    let identity = device.vault.device_identity().await.unwrap();
    let mut row = device.devices.get(&identity.device_id).await.unwrap().unwrap();
    row.removed_at = Some(device.clock.now()); // applied from a peer's removal op
    device.devices.save(&row).await.unwrap();

    device.runtime.account.log_out().await.unwrap();
    device.vault.invalidate();
    let status = device.vault.status().await.unwrap();
    assert_eq!(status.state, VaultState::SignedOut);
    assert_eq!(status.reason.as_deref(), Some("device_removed"));
}
