//! Host bridges implemented in Kotlin and called from Rust through uniffi (`architecture/android-runtime.md` §5.1).
//!
//! In Python, `configure(config)["bridges"]` carried Chaquopy proxies of the Kotlin objects and
//! `bento.adapters.android.bridge.call` invoked their methods by name. Here every Kotlin interface of
//! `dev.bento.engine.bridge` has a uniffi foreign trait with the same methods (snake_case, same argument order and
//! JSON results), and a small adapter implements the matching `bento_adapters::android::bridge` trait (A13) on top
//! of it, mapping [`HostBridgeError`] to `BridgeError` exactly like Python's `bridge_error` (unknown codes become
//! `io`, messages are reduced to the code so no host paths or URIs reach logs or job errors).

use std::sync::Arc;

use bento_adapters::android::bridge::{
    BridgeError, ConditionsBridge, ContentImportsBridge, MediaStoreBridge, MediaToolsBridge, NotifierBridge, OcrBridge,
};
use bento_adapters::android::host::AndroidBridges;

/// Bridge keys in the order of `bento.adapters.android.host.BRIDGE_KEYS`.
pub const BRIDGE_KEYS: [&str; 6] = ["media_tools", "ocr", "media_store", "conditions", "notifier", "content_imports"];

/// A bridge call failed on the Kotlin side: `code` is `BridgeException.code` (`unsupported`, `not_found`,
/// `permission_denied`, `io`, `cancelled`). `reason` is never logged by the engine.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum HostBridgeError {
    #[error("bridge call failed: {code}")]
    Failed { code: String, reason: String },
}

impl HostBridgeError {
    pub fn code(&self) -> &str {
        match self {
            Self::Failed { code, .. } => code,
        }
    }
}

impl From<uniffi::UnexpectedUniFFICallbackError> for HostBridgeError {
    /// A Kotlin exception that is not a `HostBridgeException` (a bug or a runtime failure): treated as `io`.
    fn from(_: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Failed { code: "io".to_owned(), reason: String::new() }
    }
}

/// `bridge_error(exc)`: the typed adapter error for a failed host call.
pub fn bridge_error(error: HostBridgeError) -> BridgeError {
    BridgeError::from_code(error.code())
}

/// Bridge key `media_tools` (Kotlin `MediaTools`).
#[uniffi::export(foreign)]
pub trait MediaTools: Send + Sync {
    /// → `{width,height}`; `format` is `jpeg` or `webp`.
    fn thumbnail(
        &self,
        source: String,
        output: String,
        max_side: i32,
        quality: i32,
        format: String,
    ) -> Result<String, HostBridgeError>;
    /// → `{width,height,duration_ms}`.
    fn video_frame(
        &self,
        source: String,
        output: String,
        max_side: i32,
        quality: i32,
        at_ms: i64,
    ) -> Result<String, HostBridgeError>;
    /// → `{width,height,page_count}`.
    fn pdf_page(&self, source: String, output: String, page: i32, max_side: i32) -> Result<String, HostBridgeError>;
    /// → `{width,height,duration_ms,taken_at,orientation,exif:{…}}`.
    fn metadata(&self, source: String, mime: String) -> Result<String, HostBridgeError>;
}

/// Bridge key `ocr` (Kotlin `Ocr`, ML Kit).
#[uniffi::export(foreign)]
pub trait Ocr: Send + Sync {
    fn available(&self) -> Result<bool, HostBridgeError>;
    /// → `{text, language, lines:[{text, box:[x,y,w,h], confidence}]}`.
    fn recognize(&self, source: String, max_side: i32) -> Result<String, HostBridgeError>;
}

/// Bridge key `media_store` (Kotlin `MediaStoreSource`).
#[uniffi::export(foreign)]
pub trait MediaStoreSource: Send + Sync {
    /// → `{full, partial, location}`.
    fn access(&self) -> Result<String, HostBridgeError>;
    /// → `[{bucket_id, name, relative_path, count, video_count, size_bytes}]`.
    fn buckets(&self) -> Result<String, HostBridgeError>;
    /// → `{items:[MediaItem], next_after: Long?}`.
    fn scan(&self, bucket_id: String, after_media_id: i64, limit: i32) -> Result<String, HostBridgeError>;
    /// → `{items:[MediaItem], max_generation}`.
    fn changes(&self, since_generation: i64, limit: i32) -> Result<String, HostBridgeError>;
    /// → `{generation, volume_version, items:[MediaItem], deleted_ids:[String]}`.
    fn media_changes(&self, since_generation: i64) -> Result<String, HostBridgeError>;
    /// `media_ids` is a JSON list; → JSON list of the ids still present.
    fn exists(&self, media_ids: String) -> Result<String, HostBridgeError>;
    /// Detached descriptor; the engine owns and closes it.
    fn open_fd(&self, uri: String, require_original: bool) -> Result<i32, HostBridgeError>;
}

/// Bridge key `conditions` (Kotlin `DeviceConditions`).
#[uniffi::export(foreign)]
pub trait DeviceConditions: Send + Sync {
    /// → `DeviceConditions` JSON (`api/android-endpoints.md` §2).
    fn snapshot(&self) -> Result<String, HostBridgeError>;
    /// → the device's IANA zone id (`TimeZone.getDefault().id`).
    fn time_zone_id(&self) -> Result<String, HostBridgeError>;
}

/// Bridge key `notifier` (Kotlin `Notifier`).
#[uniffi::export(foreign)]
pub trait Notifier: Send + Sync {
    /// Semantic events of `api/android-endpoints.md` §7; no user strings cross the bridge.
    fn emit(&self, event: String, payload_json: String) -> Result<(), HostBridgeError>;
}

/// Bridge key `content_imports` (Kotlin `ContentImports`).
#[uniffi::export(foreign)]
pub trait ContentImports: Send + Sync {
    /// → `{display_name, mime_type, size_bytes?}`.
    fn describe(&self, handle: i64) -> Result<String, HostBridgeError>;
    /// One-time detached descriptor; the engine owns and closes it.
    fn adopt(&self, handle: i64) -> Result<i32, HostBridgeError>;
}

/// The bridge instances Kotlin passes to `configure` (its `BridgeSet`); a missing bridge disables its adapter.
#[derive(Clone, Default, uniffi::Record)]
pub struct HostBridges {
    #[uniffi(default = None)]
    pub media_tools: Option<Arc<dyn MediaTools>>,
    #[uniffi(default = None)]
    pub ocr: Option<Arc<dyn Ocr>>,
    #[uniffi(default = None)]
    pub media_store: Option<Arc<dyn MediaStoreSource>>,
    #[uniffi(default = None)]
    pub conditions: Option<Arc<dyn DeviceConditions>>,
    #[uniffi(default = None)]
    pub notifier: Option<Arc<dyn Notifier>>,
    #[uniffi(default = None)]
    pub content_imports: Option<Arc<dyn ContentImports>>,
}

impl std::fmt::Debug for HostBridges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.present()).finish()
    }
}

impl HostBridges {
    /// Keys of the bridges that are present, sorted (the `bridges` field of the configure summary).
    pub fn present(&self) -> Vec<&'static str> {
        let mut keys: Vec<&'static str> = self.identities().into_iter().filter(|(_, id)| id.is_some()).map(|(k, _)| k).collect();
        keys.sort_unstable();
        keys
    }

    /// `(key, instance identity)` pairs; Python fingerprinted `id(value)` of each bridge object.
    pub fn identities(&self) -> Vec<(&'static str, Option<usize>)> {
        fn id<T: ?Sized>(value: &Option<Arc<T>>) -> Option<usize> {
            value.as_ref().map(|bridge| Arc::as_ptr(bridge).cast::<()>() as usize)
        }
        vec![
            (BRIDGE_KEYS[0], id(&self.media_tools)),
            (BRIDGE_KEYS[1], id(&self.ocr)),
            (BRIDGE_KEYS[2], id(&self.media_store)),
            (BRIDGE_KEYS[3], id(&self.conditions)),
            (BRIDGE_KEYS[4], id(&self.notifier)),
            (BRIDGE_KEYS[5], id(&self.content_imports)),
        ]
    }

    /// The adapter-facing bridge set for `AndroidHost::from_bridges`.
    pub fn to_android_bridges(&self) -> AndroidBridges {
        AndroidBridges {
            media_tools: self
                .media_tools
                .clone()
                .map(|bridge| Arc::new(ForeignMediaTools(bridge)) as Arc<dyn MediaToolsBridge>),
            ocr: self.ocr.clone().map(|bridge| Arc::new(ForeignOcr(bridge)) as Arc<dyn OcrBridge>),
            media_store: self
                .media_store
                .clone()
                .map(|bridge| Arc::new(ForeignMediaStore(bridge)) as Arc<dyn MediaStoreBridge>),
            conditions: self
                .conditions
                .clone()
                .map(|bridge| Arc::new(ForeignConditions(bridge)) as Arc<dyn ConditionsBridge>),
            notifier: self.notifier.clone().map(|bridge| Arc::new(ForeignNotifier(bridge)) as Arc<dyn NotifierBridge>),
            content_imports: self
                .content_imports
                .clone()
                .map(|bridge| Arc::new(ForeignContentImports(bridge)) as Arc<dyn ContentImportsBridge>),
        }
    }
}

/// `MediaToolsBridge` (A13) over the Kotlin `MediaTools`.
pub struct ForeignMediaTools(pub Arc<dyn MediaTools>);

impl MediaToolsBridge for ForeignMediaTools {
    fn thumbnail(&self, source: &str, output: &str, max_side: i64, quality: i64, format: &str) -> Result<String, BridgeError> {
        self.0
            .thumbnail(source.to_owned(), output.to_owned(), clamp_i32(max_side), clamp_i32(quality), format.to_owned())
            .map_err(bridge_error)
    }

    fn video_frame(&self, source: &str, output: &str, max_side: i64, quality: i64, at_ms: i64) -> Result<String, BridgeError> {
        self.0
            .video_frame(source.to_owned(), output.to_owned(), clamp_i32(max_side), clamp_i32(quality), at_ms)
            .map_err(bridge_error)
    }

    fn pdf_page(&self, source: &str, output: &str, page: i64, max_side: i64) -> Result<String, BridgeError> {
        self.0
            .pdf_page(source.to_owned(), output.to_owned(), clamp_i32(page), clamp_i32(max_side))
            .map_err(bridge_error)
    }

    fn metadata(&self, source: &str, mime: &str) -> Result<String, BridgeError> {
        self.0.metadata(source.to_owned(), mime.to_owned()).map_err(bridge_error)
    }
}

/// `OcrBridge` (A13) over the Kotlin `Ocr`.
pub struct ForeignOcr(pub Arc<dyn Ocr>);

impl OcrBridge for ForeignOcr {
    fn available(&self) -> Result<bool, BridgeError> {
        self.0.available().map_err(bridge_error)
    }

    fn recognize(&self, source: &str, max_side: i64) -> Result<String, BridgeError> {
        self.0.recognize(source.to_owned(), clamp_i32(max_side)).map_err(bridge_error)
    }
}

/// `MediaStoreBridge` (A13) over the Kotlin `MediaStoreSource`.
pub struct ForeignMediaStore(pub Arc<dyn MediaStoreSource>);

impl MediaStoreBridge for ForeignMediaStore {
    fn access(&self) -> Result<String, BridgeError> {
        self.0.access().map_err(bridge_error)
    }

    fn buckets(&self) -> Result<String, BridgeError> {
        self.0.buckets().map_err(bridge_error)
    }

    fn scan(&self, bucket_id: &str, after_media_id: i64, limit: i64) -> Result<String, BridgeError> {
        self.0.scan(bucket_id.to_owned(), after_media_id, clamp_i32(limit)).map_err(bridge_error)
    }

    fn changes(&self, since_generation: i64, limit: i64) -> Result<String, BridgeError> {
        self.0.changes(since_generation, clamp_i32(limit)).map_err(bridge_error)
    }

    fn media_changes(&self, since_generation: i64) -> Result<String, BridgeError> {
        self.0.media_changes(since_generation).map_err(bridge_error)
    }

    fn exists(&self, media_ids: &str) -> Result<String, BridgeError> {
        self.0.exists(media_ids.to_owned()).map_err(bridge_error)
    }

    fn open_fd(&self, uri: &str, require_original: bool) -> Result<i64, BridgeError> {
        self.0.open_fd(uri.to_owned(), require_original).map(i64::from).map_err(bridge_error)
    }
}

/// `ConditionsBridge` (A13) over the Kotlin `DeviceConditions`.
pub struct ForeignConditions(pub Arc<dyn DeviceConditions>);

impl ConditionsBridge for ForeignConditions {
    fn snapshot(&self) -> Result<String, BridgeError> {
        self.0.snapshot().map_err(bridge_error)
    }

    fn time_zone_id(&self) -> Result<String, BridgeError> {
        self.0.time_zone_id().map_err(bridge_error)
    }
}

/// `NotifierBridge` (A13) over the Kotlin `Notifier`.
pub struct ForeignNotifier(pub Arc<dyn Notifier>);

impl NotifierBridge for ForeignNotifier {
    fn emit(&self, event: &str, payload_json: &str) -> Result<(), BridgeError> {
        self.0.emit(event.to_owned(), payload_json.to_owned()).map_err(bridge_error)
    }
}

/// `ContentImportsBridge` (A13) over the Kotlin `ContentImports`.
pub struct ForeignContentImports(pub Arc<dyn ContentImports>);

impl ContentImportsBridge for ForeignContentImports {
    fn describe(&self, handle: i64) -> Result<String, BridgeError> {
        self.0.describe(handle).map_err(bridge_error)
    }

    fn adopt(&self, handle: i64) -> Result<i64, BridgeError> {
        self.0.adopt(handle).map(i64::from).map_err(bridge_error)
    }
}

/// Kotlin takes `Int` sizes; the adapters use `i64` like the rest of the port.
fn clamp_i32(value: i64) -> i32 {
    i32::try_from(value).unwrap_or(if value < 0 { i32::MIN } else { i32::MAX })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeNotifier;
    impl Notifier for FakeNotifier {
        fn emit(&self, _event: String, _payload_json: String) -> Result<(), HostBridgeError> {
            Err(HostBridgeError::Failed { code: "permission_denied".into(), reason: "/secret/path".into() })
        }
    }

    struct FakeOcr;
    impl Ocr for FakeOcr {
        fn available(&self) -> Result<bool, HostBridgeError> {
            Ok(true)
        }
        fn recognize(&self, source: String, max_side: i32) -> Result<String, HostBridgeError> {
            Ok(format!(r#"{{"text":"{source}:{max_side}"}}"#))
        }
    }

    #[test]
    fn present_lists_only_given_bridges_sorted() {
        let bridges = HostBridges {
            ocr: Some(Arc::new(FakeOcr)),
            notifier: Some(Arc::new(FakeNotifier)),
            ..HostBridges::default()
        };
        assert_eq!(bridges.present(), vec!["notifier", "ocr"]);
        assert!(HostBridges::default().present().is_empty());
    }

    #[test]
    fn identities_follow_the_instances() {
        let ocr: Arc<dyn Ocr> = Arc::new(FakeOcr);
        let first = HostBridges { ocr: Some(ocr.clone()), ..HostBridges::default() };
        let same = HostBridges { ocr: Some(ocr), ..HostBridges::default() };
        let other = HostBridges { ocr: Some(Arc::new(FakeOcr)), ..HostBridges::default() };
        assert_eq!(first.identities(), same.identities());
        assert_ne!(first.identities(), other.identities());
    }

    #[test]
    fn adapters_forward_calls_and_reduce_errors_to_codes() {
        let ocr = ForeignOcr(Arc::new(FakeOcr));
        assert_eq!(ocr.recognize("fd:3", 2048).unwrap(), r#"{"text":"fd:3:2048"}"#);
        let notifier = ForeignNotifier(Arc::new(FakeNotifier));
        let error = notifier.emit("attention", "{}").unwrap_err();
        assert_eq!(error.code, "permission_denied");
        assert!(!error.to_string().contains("/secret/path"));
    }

    #[test]
    fn unexpected_kotlin_exceptions_are_io() {
        let error = HostBridgeError::from(uniffi::UnexpectedUniFFICallbackError::new("boom"));
        assert_eq!(error.code(), "io");
    }

    #[test]
    fn sizes_are_clamped_to_kotlin_ints() {
        assert_eq!(clamp_i32(2048), 2048);
        assert_eq!(clamp_i32(i64::MAX), i32::MAX);
        assert_eq!(clamp_i32(i64::MIN), i32::MIN);
    }
}
