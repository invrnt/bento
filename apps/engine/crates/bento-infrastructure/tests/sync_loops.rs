//! Two real sync loops running concurrently converge through activity wake-ups and the "sync now" marker.
//!

mod sync_support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use bento_application::drive::{CreateFolderCommand, RenameFolderCommand};
use bento_application::sync::{SyncLoop, SyncLoopPolicy, SyncPolicy, SyncStatusService};
use bento_domain::sync::SyncState;
use serde_json::json;
use sync_support::*;
use tokio_util::sync::CancellationToken;

fn sync_loop(device: &SyncDevice) -> Arc<SyncLoop> {
    Arc::new(SyncLoop::new(
        device.engine.clone(),
        device.vault.clone(),
        device.runtime.transport.clone(),
        device.adapters.state.clone(),
        device.clock.clone(),
        Some(SyncLoopPolicy {
            activity_timeout_seconds: 5.0,
            tick_seconds: 0.02,
            ..SyncLoopPolicy::default()
        }),
        None,
    ))
}

async fn eventually(condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "devices did not converge");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn status(device: &SyncDevice) -> SyncStatusService {
    SyncStatusService::new(
        true,
        device.adapters.state.clone(),
        device.adapters.outbox.clone(),
        device.clock.clone(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_running_loops_converge_and_report_status() {
    let tmp = tempfile::tempdir().unwrap();
    let clock = SyncClock::new();
    let cloud = tmp.path().join("cloud");
    let setup = || EngineSetup {
        policy: SyncPolicy {
            flush_min_age_ms: 0,
            ..test_policy()
        },
        ..EngineSetup::default()
    };
    let first = make_cloud_device_with(tmp.path(), &cloud, "laptop", &clock, setup());
    let second = make_cloud_device_with(tmp.path(), &cloud, "desktop", &clock, setup());

    create_vault(&first).await;
    join_vault(&second, &first).await;
    let stop = CancellationToken::new();
    let tasks: Vec<_> = [&first, &second]
        .into_iter()
        .map(|device| {
            let running = sync_loop(device);
            let stop = stop.clone();
            tokio::spawn(async move { running.run(stop).await })
        })
        .collect();

    let created = first
        .drive()
        .create_folder(CreateFolderCommand {
            name: "En vivo".into(),
            parent_id: None,
            space_id: None,
        })
        .await
        .unwrap();
    eventually(|| synced_state(&second.db).folders.contains_key(&created.id)).await;

    clock.tick();
    second
        .drive()
        .rename_folder(RenameFolderCommand {
            folder_id: created.id.clone(),
            name: "Renombrada".into(),
        })
        .await
        .unwrap();
    status(&second).request_sync().await.unwrap();
    eventually(|| {
        synced_state(&first.db)
            .folders
            .get(&created.id)
            .is_some_and(|values| values[0] == json!("Renombrada"))
    })
    .await;
    eventually(|| synced_state(&first.db) == synced_state(&second.db)).await;

    let report = status(&first).status().await.unwrap();
    assert!(
        matches!(report.state, SyncState::Idle | SyncState::Syncing),
        "{:?}",
        report.state
    );
    assert_eq!(report.pending_ops, 0);
    assert!(report.last_pull_at.is_some() && report.last_push_at.is_some());

    stop.cancel();
    for task in tasks {
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .expect("the loop stops")
            .unwrap()
            .unwrap();
    }
}
