//! Port of `bento/adapters/android/host.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! The Android adapters built from the bridge instances `engine.configure` receives.

use std::sync::Arc;

use crate::android::conditions::{BridgeDeviceConditions, DeviceConditionsBridge};
use crate::android::content_imports::{BridgeContentImports, ContentImportsBridge};
use crate::android::media_store::{BridgeMediaLibrary, MediaStoreBridge, MediaStoreSuggestions, MediaStoreWatcher};
use crate::android::media_tools::MediaToolsBridge;
use crate::android::notifier::{NotifierBridge, android_notifier};
use crate::android::ocr_mlkit::OcrBridge;
use crate::device::RateLimitedNotifier;

pub const BRIDGE_KEYS: [&str; 6] = [
    "media_tools",
    "ocr",
    "media_store",
    "conditions",
    "notifier",
    "content_imports",
];

/// The Kotlin bridges the host passed to `engine.configure` (Python `config["bridges"]`); absent ones are `None`.
#[derive(Clone, Default)]
pub struct AndroidBridges {
    pub media_tools: Option<Arc<dyn MediaToolsBridge>>,
    pub ocr: Option<Arc<dyn OcrBridge>>,
    pub media_store: Option<Arc<dyn MediaStoreBridge>>,
    pub conditions: Option<Arc<dyn DeviceConditionsBridge>>,
    pub notifier: Option<Arc<dyn NotifierBridge>>,
    pub content_imports: Option<Arc<dyn ContentImportsBridge>>,
}

impl AndroidBridges {
    /// The keys of the bridges present, in `BRIDGE_KEYS` order.
    pub fn keys(&self) -> Vec<&'static str> {
        let present = [
            self.media_tools.is_some(),
            self.ocr.is_some(),
            self.media_store.is_some(),
            self.conditions.is_some(),
            self.notifier.is_some(),
            self.content_imports.is_some(),
        ];
        BRIDGE_KEYS
            .iter()
            .zip(present)
            .filter(|(_, present)| *present)
            .map(|(key, _)| *key)
            .collect()
    }
}

/// Fails like Python's `from_bridges` for keys outside `BRIDGE_KEYS` (for an FFI layer that receives a map).
pub fn check_bridge_keys<'a>(keys: impl IntoIterator<Item = &'a str>) -> Result<(), String> {
    let mut unknown: Vec<&str> = keys.into_iter().filter(|key| !BRIDGE_KEYS.contains(key)).collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    unknown.dedup();
    let listed: Vec<String> = unknown.iter().map(|key| format!("'{key}'")).collect();
    Err(format!("Unknown bridges: [{}]", listed.join(", ")))
}

#[derive(Clone)]
pub struct AndroidHost {
    pub bridges: AndroidBridges,
    pub conditions: Option<Arc<BridgeDeviceConditions>>,
    pub notifier: Option<Arc<RateLimitedNotifier>>,
    pub content_imports: Option<Arc<BridgeContentImports>>,
    pub media_library: Option<Arc<BridgeMediaLibrary>>,
    pub suggestions: Option<Arc<MediaStoreSuggestions>>,
    pub watcher: Arc<MediaStoreWatcher>,
}

impl AndroidHost {
    pub fn from_bridges(bridges: AndroidBridges) -> Self {
        let library = bridges
            .media_store
            .clone()
            .map(|bridge| Arc::new(BridgeMediaLibrary::new(bridge)));
        Self {
            conditions: bridges
                .conditions
                .clone()
                .map(|bridge| Arc::new(BridgeDeviceConditions::new(bridge))),
            notifier: bridges
                .notifier
                .clone()
                .map(|bridge| Arc::new(android_notifier(bridge))),
            content_imports: bridges
                .content_imports
                .clone()
                .map(|bridge| Arc::new(BridgeContentImports::new(bridge))),
            suggestions: library
                .clone()
                .map(|library| Arc::new(MediaStoreSuggestions::new(library))),
            media_library: library,
            watcher: Arc::new(MediaStoreWatcher::new()),
            bridges,
        }
    }

    pub fn media_tools_bridge(&self) -> Option<Arc<dyn MediaToolsBridge>> {
        self.bridges.media_tools.clone()
    }

    pub fn ocr_bridge(&self) -> Option<Arc<dyn OcrBridge>> {
        self.bridges.ocr.clone()
    }

    pub fn conditions_bridge(&self) -> Option<Arc<dyn DeviceConditionsBridge>> {
        self.bridges.conditions.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::android::bridge::{BridgeException, TimeZoneBridge};

    struct Conditions;

    impl TimeZoneBridge for Conditions {
        fn time_zone_id(&self) -> Result<String, BridgeException> {
            Ok("UTC".to_string())
        }
    }

    impl DeviceConditionsBridge for Conditions {
        fn snapshot(&self) -> Result<String, BridgeException> {
            Ok("{}".to_string())
        }
    }

    #[test]
    fn android_host_builds_only_the_bridges_it_got() {
        let host = AndroidHost::from_bridges(AndroidBridges {
            conditions: Some(Arc::new(Conditions)),
            ..AndroidBridges::default()
        });
        assert!(host.conditions.is_some() && host.notifier.is_none() && host.media_library.is_none());
        assert!(host.suggestions.is_none() && host.content_imports.is_none());
        assert_eq!(host.bridges.keys(), vec!["conditions"]);
        let error = check_bridge_keys(["camera", "conditions"]).unwrap_err();
        assert_eq!(error, "Unknown bridges: ['camera']");
        assert!(check_bridge_keys(BRIDGE_KEYS).is_ok());
    }
}
