//! Port of `bento/adapters/android/time_zone.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! `TimeZonePort` on Android: the device zone from the conditions bridge (`TimeZone.getDefault().id`).

use std::sync::Arc;

use bento_ports::device::TimeZonePort;

use crate::android::bridge::{TimeZoneBridge, time_zone_id};

pub struct BridgeTimeZone {
    bridge: Arc<dyn TimeZoneBridge>,
}

impl BridgeTimeZone {
    pub fn new(bridge: Arc<dyn TimeZoneBridge>) -> Self {
        Self { bridge }
    }

    pub fn current_zone(&self) -> Option<String> {
        time_zone_id(self.bridge.as_ref())
    }
}

impl TimeZonePort for BridgeTimeZone {
    fn current_zone(&self) -> Option<String> {
        BridgeTimeZone::current_zone(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::android::bridge::BridgeException;

    struct Zone(&'static str);

    impl TimeZoneBridge for Zone {
        fn time_zone_id(&self) -> Result<String, BridgeException> {
            Ok(self.0.to_string())
        }
    }

    #[test]
    fn current_zone_comes_from_the_bridge() {
        assert_eq!(
            BridgeTimeZone::new(Arc::new(Zone("America/Bogota")))
                .current_zone()
                .as_deref(),
            Some("America/Bogota")
        );
        assert_eq!(BridgeTimeZone::new(Arc::new(Zone("not a zone"))).current_zone(), None);
    }
}
