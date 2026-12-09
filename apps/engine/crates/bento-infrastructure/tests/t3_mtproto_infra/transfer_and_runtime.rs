//! The thumbnail lane never waits on the
//! heavy download lane, and a process keeps one Telegram runtime per backend (and data directory).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::Barrier;

use bento_adapters::telegram_mtproto::session::TransferLimiter;
use bento_infrastructure::mtproto::transfer::TransferLimits;
use bento_infrastructure::runtime::{get_telegram_runtime, reset_telegram_runtime};
use bento_infrastructure::settings::Settings;
use bento_ports::key_store::KeyStorePort;

#[tokio::test]
async fn the_thumbnail_lane_is_independent_of_the_heavy_download_lane() {
    let limits = Arc::new(TransferLimits::new(1, None));
    let entered = Arc::new(AtomicUsize::new(0));
    let all_three = Arc::new(Barrier::new(3));

    // Hold the single heavy download slot while three thumbnails run concurrently on the fast lane.
    let _heavy = limits.download_slot().await;
    let workers: Vec<_> = (0..3)
        .map(|_| {
            let (limits, entered, all_three) = (Arc::clone(&limits), Arc::clone(&entered), Arc::clone(&all_three));
            tokio::spawn(async move {
                let _slot = limits.thumbnail_slot().await;
                entered.fetch_add(1, Ordering::SeqCst);
                // Only passes when all three hold a thumbnail slot at the same time.
                tokio::time::timeout(Duration::from_secs(1), all_three.wait())
                    .await
                    .expect("all three thumbnails hold a slot at once");
            })
        })
        .collect();
    for worker in workers {
        worker.await.unwrap();
    }
    assert_eq!(entered.load(Ordering::SeqCst), 3);

    // The heavy lane really is full: a second download waits.
    assert!(
        tokio::time::timeout(Duration::from_millis(50), limits.download_slot())
            .await
            .is_err()
    );
}

fn settings(data_dir: &std::path::Path, backend: &str) -> Settings {
    Settings {
        data_dir: data_dir.display().to_string(),
        storage_backend: backend.to_string(),
        ..Settings::default()
    }
}

fn key_store() -> Arc<dyn KeyStorePort> {
    Arc::new(bento_adapters::security::InMemoryKeyStore::default())
}

#[tokio::test]
async fn a_process_keeps_one_runtime_per_backend_and_data_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    reset_telegram_runtime();

    let fake = settings(tmp.path(), "fake");
    let first = get_telegram_runtime(&fake, key_store()).unwrap().unwrap();
    let again = get_telegram_runtime(&fake, key_store()).unwrap().unwrap();
    assert!(
        Arc::ptr_eq(&first.account, &again.account),
        "the first key store wins until a reset"
    );
    assert!(Arc::ptr_eq(&first.parts, &again.parts));

    // Grammers clients run on any tokio runtime, so a second runtime
    // (e.g. the worker's) in the same process shares the cached one.
    let from_another_runtime = std::thread::spawn({
        let fake = fake.clone();
        move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move { get_telegram_runtime(&fake, key_store()).unwrap().unwrap() })
        }
    })
    .join()
    .unwrap();
    assert!(Arc::ptr_eq(&first.account, &from_another_runtime.account));

    let elsewhere = get_telegram_runtime(&settings(other.path(), "fake"), key_store())
        .unwrap()
        .unwrap();
    assert!(
        !Arc::ptr_eq(&first.account, &elsewhere.account),
        "one runtime per data directory"
    );

    assert!(
        get_telegram_runtime(&settings(tmp.path(), "local"), key_store())
            .unwrap()
            .is_none()
    );

    reset_telegram_runtime();
    let rebuilt = get_telegram_runtime(&fake, key_store()).unwrap().unwrap();
    assert!(!Arc::ptr_eq(&first.account, &rebuilt.account));
    reset_telegram_runtime();
}
