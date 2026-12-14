//! More power state deferral cases.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};

use bento_adapters::db::Database;
use bento_adapters::db::clock::SystemClock;
use bento_adapters::jobs::SQLiteJobQueue;
use bento_adapters::runtime::power_state::PowerStateFile;
use bento_domain::device::{DeviceConditions, JobClass, JobDeferral, WaitReason};
use bento_domain::jobs::{JobPriority, JobType};
use bento_infrastructure::services::JobEligibilitySource;
use bento_ports::jobs::{ClaimOptions, EnqueueOptions, JobQueuePort, SelectiveJobQueuePort};

use super::{LowBatteryPort, PowerAwareEligibility};

struct Fixed(JobDeferral);

impl JobEligibilitySource for Fixed {
    fn current(&self) -> JobDeferral {
        self.0.clone()
    }

    fn conditions(&self) -> DeviceConditions {
        DeviceConditions::default()
    }
}

struct Low(AtomicBool);

impl LowBatteryPort for Low {
    fn low_battery(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

fn deferral(reasons: &[(JobClass, WaitReason)], wifi_override_before: Option<DateTime<Utc>>) -> JobDeferral {
    JobDeferral {
        reasons: reasons.iter().cloned().collect(),
        wifi_override_before,
    }
}

#[test]
fn low_battery_adds_indexing_and_transcode_deferrals_on_top_of_the_host_rules() {
    let low = Arc::new(Low(AtomicBool::new(true)));
    let now = Utc::now();
    let host = deferral(
        &[
            (JobClass::VideoUpload, WaitReason::Wifi),
            (JobClass::Indexing, WaitReason::Thermal),
            (JobClass::Transcode, WaitReason::Thermal),
        ],
        None,
    );
    let kept = PowerAwareEligibility::new(Arc::new(Fixed(host.clone())), low.clone()).current();
    assert_eq!(kept.reasons, host.reasons); // the host's own reason wins

    let wifi = deferral(&[(JobClass::VideoUpload, WaitReason::Wifi)], Some(now));
    let merged = PowerAwareEligibility::new(Arc::new(Fixed(wifi)), low).current();
    assert_eq!(
        merged.reasons,
        BTreeMap::from([
            (JobClass::VideoUpload, WaitReason::Wifi),
            (JobClass::Indexing, WaitReason::Battery),
            (JobClass::Transcode, WaitReason::Battery)
        ])
    );
    assert_eq!(merged.wifi_override_before, Some(now));
}

fn write_power(path: &Path, low: bool, on_battery: bool, percent: i64) {
    let document = json!({
        "on_battery": on_battery,
        "battery_percent": percent,
        "low_battery": low,
        "updated_at": Utc::now().to_rfc3339().replace("+00:00", "Z"),
    });
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, document.to_string()).unwrap();
}

#[tokio::test]
async fn queue_holds_embedding_jobs_while_the_battery_is_low() {
    let dir = tempfile::tempdir().unwrap();
    let queue = SQLiteJobQueue::new(
        Database::open(dir.path().join("bento.sqlite3")).unwrap(),
        Arc::new(SystemClock),
    );
    let power_file = dir.path().join("run").join("power.json");
    let eligibility = PowerAwareEligibility::new(
        Arc::new(Fixed(deferral(&[], None))),
        Arc::new(PowerStateFile::new(&power_file)),
    );
    write_power(&power_file, true, true, 12);
    let payload: Map<String, Value> = json!({"asset_id": "a"}).as_object().cloned().unwrap();
    for (job_type, priority) in [
        (JobType::Embedding, JobPriority::Embedding),
        (JobType::Thumbnail, JobPriority::Thumbnail),
    ] {
        queue
            .enqueue(job_type, priority as i64, payload.clone(), EnqueueOptions::default())
            .await
            .unwrap();
    }
    let options = |deferral: JobDeferral| ClaimOptions {
        types: None,
        deferral: Some(deferral),
    };

    let backlog = SelectiveJobQueuePort::backlog(&queue, options(eligibility.current()))
        .await
        .unwrap();
    assert_eq!(backlog.deferred, HashMap::from([(WaitReason::Battery, 1)]));
    let claimed = queue
        .claim_next("worker-1", options(eligibility.current()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.type_, JobType::Thumbnail);
    queue.save(&claimed.complete(Utc::now())).await.unwrap();
    assert!(
        queue
            .claim_next("worker-1", options(eligibility.current()))
            .await
            .unwrap()
            .is_none()
    );

    write_power(&power_file, false, false, 90);
    let resumed = queue
        .claim_next("worker-1", options(eligibility.current()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resumed.type_, JobType::Embedding);
}
