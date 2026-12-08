//! Port of `bento/adapters/android/conditions.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! `DeviceConditionsPort` over the `DeviceConditions` bridge (`snapshot(): String`).

use std::sync::Arc;
use std::time::Instant;

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde_json::{Map, Value};

use bento_domain::device::{DeviceConditions, PERMISSIVE_CONDITIONS};
use bento_ports::device::{DeviceConditionsCallback, DeviceConditionsPort, Unsubscribe};

use crate::android::bridge::{BridgeException, TimeZoneBridge, call_json};

const LOGGER: &str = "bento.android.conditions";
pub const SNAPSHOT_TTL_SECONDS: f64 = 5.0;

/// The Kotlin `DeviceConditions` bridge.
pub trait DeviceConditionsBridge: TimeZoneBridge {
    /// JSON snapshot (`online`, `metered`, `unmetered`, `charging`, `battery_pct`, …).
    fn snapshot(&self) -> Result<String, BridgeException>;
}

/// Seconds on a monotonic clock (Python `time.monotonic`).
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

static MONOTONIC_START: Lazy<Instant> = Lazy::new(Instant::now);

pub fn monotonic() -> f64 {
    MONOTONIC_START.elapsed().as_secs_f64()
}

struct Inner {
    current: Option<DeviceConditions>,
    read_at: f64,
    next_subscriber: u64,
    subscribers: Vec<(u64, DeviceConditionsCallback)>,
}

/// Snapshots are cached for a few seconds; Kotlin pushes changes through `engine.on_event("conditions")`,
/// which calls `update` with the new snapshot and notifies subscribers. A failing bridge reports the last known
/// (initially permissive) conditions rather than stalling every job.
pub struct BridgeDeviceConditions {
    bridge: Arc<dyn DeviceConditionsBridge>,
    ttl: f64,
    clock: Clock,
    inner: Arc<Mutex<Inner>>,
}

impl BridgeDeviceConditions {
    pub fn new(bridge: Arc<dyn DeviceConditionsBridge>) -> Self {
        Self::with_clock(bridge, SNAPSHOT_TTL_SECONDS, Arc::new(monotonic))
    }

    pub fn with_clock(bridge: Arc<dyn DeviceConditionsBridge>, ttl: f64, clock: Clock) -> Self {
        Self {
            bridge,
            ttl,
            clock,
            inner: Arc::new(Mutex::new(Inner {
                current: None,
                read_at: f64::NEG_INFINITY,
                next_subscriber: 0,
                subscribers: Vec::new(),
            })),
        }
    }

    pub fn bridge(&self) -> Arc<dyn DeviceConditionsBridge> {
        Arc::clone(&self.bridge)
    }

    pub fn snapshot(&self) -> DeviceConditions {
        {
            let inner = self.inner.lock();
            if let Some(current) = &inner.current {
                if (self.clock)() - inner.read_at < self.ttl {
                    return current.clone();
                }
            }
        }
        let fresh = match call_json("snapshot", self.bridge.snapshot()) {
            Ok(Value::Object(data)) => DeviceConditions::from_mapping(&data),
            Ok(_) => DeviceConditions::from_mapping(&Map::new()),
            Err(error) => {
                tracing::warn!(target: LOGGER, "Device conditions unavailable ({})", error.code);
                let inner = self.inner.lock();
                return inner.current.clone().unwrap_or_else(|| PERMISSIVE_CONDITIONS.clone());
            }
        };
        self.store(fresh.clone());
        fresh
    }

    pub fn subscribe(&self, callback: DeviceConditionsCallback) -> Unsubscribe {
        let id = {
            let mut inner = self.inner.lock();
            let id = inner.next_subscriber;
            inner.next_subscriber += 1;
            inner.subscribers.push((id, callback));
            id
        };
        let inner = Arc::clone(&self.inner);
        Box::new(move || {
            inner.lock().subscribers.retain(|(subscriber, _)| *subscriber != id);
        })
    }

    /// A pushed snapshot (`on_event("conditions", json)`); an empty payload forces a fresh bridge read.
    pub fn update(&self, payload_json: Option<&str>) -> DeviceConditions {
        if let Some(payload) = payload_json.filter(|payload| !payload.is_empty()) {
            if let Ok(Value::Object(data)) = serde_json::from_str::<Value>(payload) {
                let conditions = DeviceConditions::from_mapping(&data);
                self.store(conditions.clone());
                return conditions;
            }
        }
        self.inner.lock().read_at = f64::NEG_INFINITY;
        self.snapshot()
    }

    fn store(&self, conditions: DeviceConditions) {
        let subscribers: Vec<DeviceConditionsCallback> = {
            let mut inner = self.inner.lock();
            let changed = inner.current.as_ref() != Some(&conditions);
            inner.current = Some(conditions.clone());
            inner.read_at = (self.clock)();
            if changed {
                inner
                    .subscribers
                    .iter()
                    .map(|(_, callback)| Arc::clone(callback))
                    .collect()
            } else {
                Vec::new()
            }
        };
        for callback in subscribers {
            let delivered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(conditions.clone())));
            if delivered.is_err() {
                tracing::warn!(target: LOGGER, "Conditions subscriber failed");
            }
        }
    }
}

impl DeviceConditionsPort for BridgeDeviceConditions {
    fn snapshot(&self) -> DeviceConditions {
        BridgeDeviceConditions::snapshot(self)
    }

    fn subscribe(&self, callback: DeviceConditionsCallback) -> Unsubscribe {
        BridgeDeviceConditions::subscribe(self, callback)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use bento_domain::device::Thermal;

    use super::*;

    struct FakeDeviceConditions {
        payload: String,
        calls: AtomicUsize,
    }

    impl FakeDeviceConditions {
        fn new(payload: Value) -> Self {
            Self {
                payload: payload.to_string(),
                calls: AtomicUsize::new(0),
            }
        }
    }

    impl TimeZoneBridge for FakeDeviceConditions {
        fn time_zone_id(&self) -> Result<String, BridgeException> {
            Ok("America/Bogota".to_string())
        }
    }

    impl DeviceConditionsBridge for FakeDeviceConditions {
        fn snapshot(&self) -> Result<String, BridgeException> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.payload.clone())
        }
    }

    struct Failing;

    impl TimeZoneBridge for Failing {
        fn time_zone_id(&self) -> Result<String, BridgeException> {
            Err(BridgeException::new("io", ""))
        }
    }

    impl DeviceConditionsBridge for Failing {
        fn snapshot(&self) -> Result<String, BridgeException> {
            Err(BridgeException::new("io", ""))
        }
    }

    #[test]
    fn conditions_cache_push_updates_and_subscribers() {
        let bridge = Arc::new(FakeDeviceConditions::new(serde_json::json!({
            "online": true, "unmetered": false, "metered": true, "charging": false, "battery_pct": 40
        })));
        let now = Arc::new(Mutex::new(0.0f64));
        let clock_now = Arc::clone(&now);
        let conditions = BridgeDeviceConditions::with_clock(bridge.clone(), 5.0, Arc::new(move || *clock_now.lock()));
        let seen = Arc::new(Mutex::new(Vec::<DeviceConditions>::new()));
        let sink = Arc::clone(&seen);
        let unsubscribe = conditions.subscribe(Arc::new(move |value| sink.lock().push(value)));
        let first = conditions.snapshot();
        assert!(first.metered && !first.charging);
        assert_eq!(bridge.calls.load(Ordering::SeqCst), 1);
        assert_eq!(conditions.snapshot(), first);
        assert_eq!(bridge.calls.load(Ordering::SeqCst), 1, "cached");
        let pushed = conditions.update(Some(
            &serde_json::json!({"online": true, "unmetered": true, "charging": true, "thermal": "severe"}).to_string(),
        ));
        assert!(pushed.unmetered && pushed.thermal == Thermal::Severe);
        assert_eq!(conditions.snapshot(), pushed);
        assert_eq!(seen.lock().len(), 2);
        unsubscribe();
        *now.lock() = 10.0;
        conditions.snapshot();
        assert_eq!(bridge.calls.load(Ordering::SeqCst), 2);
        assert_eq!(seen.lock().len(), 2);

        assert_eq!(
            BridgeDeviceConditions::new(Arc::new(Failing)).snapshot(),
            PERMISSIVE_CONDITIONS.clone()
        );
    }
}
