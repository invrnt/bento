//! Port of `bento/adapters/android/notifier.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! `NotifierPort` over the `Notifier` bridge (`emit(event: String, payloadJson: String)`), rate limited.

use std::collections::BTreeMap;
use std::sync::Arc;

use bento_ports::device::{NotifierEvent, NotifierPort};

use crate::android::bridge::{BridgeException, call};
use crate::device::RateLimitedNotifier;

const LOGGER: &str = "bento.android.notifier";

/// The Kotlin `Notifier` bridge.
pub trait NotifierBridge: Send + Sync {
    fn emit(&self, event: String, payload_json: String) -> Result<(), BridgeException>;
}

pub struct BridgeNotifier {
    bridge: Arc<dyn NotifierBridge>,
}

impl BridgeNotifier {
    pub fn new(bridge: Arc<dyn NotifierBridge>) -> Self {
        Self { bridge }
    }

    /// Compact JSON with sorted keys (`json.dumps(..., separators=(",", ":"), sort_keys=True)`).
    pub fn payload_json(event: &NotifierEvent) -> String {
        let sorted: BTreeMap<&String, &serde_json::Value> = event.payload.iter().collect();
        serde_json::to_string(&sorted).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn emit(&self, event: &NotifierEvent) {
        let payload = Self::payload_json(event);
        if let Err(error) = call(self.bridge.emit(event.name.clone(), payload)) {
            tracing::debug!(target: LOGGER, "Notifier event {} dropped ({})", event.name, error.code);
        }
    }
}

impl NotifierPort for BridgeNotifier {
    fn emit(&self, event: NotifierEvent) {
        BridgeNotifier::emit(self, &event);
    }
}

/// Progress at most once per second per transfer kind (`api/android-endpoints.md` §7).
pub fn android_notifier(bridge: Arc<dyn NotifierBridge>) -> RateLimitedNotifier {
    RateLimitedNotifier::new(Arc::new(BridgeNotifier::new(bridge)), 1.0)
}

#[cfg(test)]
mod tests {
    use bento_ports::device::{TransferProgressOptions, transfer_finished, transfer_progress};
    use parking_lot::Mutex;
    use serde_json::Value;

    use super::*;

    #[derive(Default)]
    struct FakeNotifier {
        events: Mutex<Vec<(String, Value)>>,
    }

    impl NotifierBridge for FakeNotifier {
        fn emit(&self, event: String, payload_json: String) -> Result<(), BridgeException> {
            self.events
                .lock()
                .push((event, serde_json::from_str(&payload_json).unwrap()));
            Ok(())
        }
    }

    struct Exploding;

    impl NotifierBridge for Exploding {
        fn emit(&self, _event: String, _payload: String) -> Result<(), BridgeException> {
            Err(BridgeException::new("io", "/secret"))
        }
    }

    #[test]
    fn bridge_notifier_sends_sorted_compact_payloads_and_never_fails() {
        let bridge = Arc::new(FakeNotifier::default());
        let notifier = BridgeNotifier::new(bridge.clone());
        let event = transfer_progress("backup", 1, 10, TransferProgressOptions::default());
        assert_eq!(
            BridgeNotifier::payload_json(&event),
            r#"{"bytes_done":0,"bytes_total":0,"done":1,"kind":"backup","paused":false,"total":10}"#
        );
        notifier.emit(&event);
        assert_eq!(bridge.events.lock()[0].0, "transfer_progress");
        assert_eq!(bridge.events.lock()[0].1["done"], Value::from(1));

        BridgeNotifier::new(Arc::new(Exploding)).emit(&transfer_finished("import", 1, 0));
    }
}
