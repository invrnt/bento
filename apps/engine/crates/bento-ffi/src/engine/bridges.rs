//! Host bridges implemented in Kotlin and called from Rust through uniffi (`architecture/android-runtime.md` §5.1).
//!
//! Every Kotlin interface of `dev.bento.engine.bridge` has a uniffi foreign trait with the same methods (snake_case,
//! same argument order and JSON results), and a small adapter implements the matching `bento_adapters::android::bridge`
//! trait (A13) on top of it, handing [`HostBridgeError`] over as a `BridgeException` that the adapters reduce with
//! `bridge_error` (unknown codes become `io`, messages are reduced to the code so no host paths or URIs reach logs or
//! job errors).

use std::sync::Arc;

use bento_adapters::android::bridge::{BridgeException, TimeZoneBridge};
use bento_adapters::android::conditions::DeviceConditionsBridge;
use bento_adapters::android::content_imports::ContentImportsBridge;
use bento_adapters::android::host::AndroidBridges;
use bento_adapters::android::media_store::MediaStoreBridge;
use bento_adapters::android::media_tools::MediaToolsBridge;
use bento_adapters::android::notifier::NotifierBridge;
use bento_adapters::android::ocr_mlkit::OcrBridge;

pub use bento_adapters::android::host::BRIDGE_KEYS;

/// A bridge call failed on the Kotlin side: `code` is `BridgeException.code` (`unsupported`, `not_found`,
/// `permission_denied`, `io`, `cancelled`). `reason` is dropped as soon as the error reaches Rust
/// ([`bridge_exception`]); it is never logged, stored or echoed. `Debug` prints the code only.
#[derive(Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum HostBridgeError {
    #[error("bridge call failed: {code}")]
    Failed { code: String, reason: String },
}

impl std::fmt::Debug for HostBridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Failed")
            .field("code", &self.code())
            .field("reason", &"<dropped>")
            .finish()
    }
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
        Self::Failed {
            code: "io".to_owned(),
            reason: String::new(),
        }
    }
}

/// The host failure handed to the adapters, which reduce it to its code (`bridge.rs::bridge_error`). An empty code
/// (a Kotlin exception uniffi could not type) is an unexpected failure, which the adapters treat as `io`.
///
/// The Kotlin `reason` is dropped here, at the boundary: it may hold file paths or content URIs, and no
/// layer keeps it (`bridge_error` reduces every message to the code). Nothing past this point can log or echo it.
pub fn bridge_exception(error: HostBridgeError) -> BridgeException {
    match error {
        HostBridgeError::Failed { code, .. } if !code.is_empty() => BridgeException::new(code, String::new()),
        HostBridgeError::Failed { .. } => BridgeException::unexpected(String::new()),
    }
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
    /// → `{width,height,duration_ms,size_bytes}`. Writes the 720p playback copy of a video
    /// (`architecture/video-playback-copies.md`): `source` is an absolute path or a `content://` URI, `spec` the JSON
    /// of `PlaybackSpec`. Blocks until done, failed or `timeout_ms` (then cancels). Code `transcode_unsupported` when
    /// this phone cannot make the copy.
    fn transcode_video(
        &self,
        source: String,
        output: String,
        spec: String,
        timeout_ms: i64,
    ) -> Result<String, HostBridgeError>;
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
    /// A new detached read-only descriptor on a `content://` document the app holds a persisted read grant for
    /// (Google Takeout zips); the engine owns and closes it.
    fn open_document(&self, uri: String) -> Result<i32, HostBridgeError>;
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
        let mut keys: Vec<&'static str> = self
            .identities()
            .into_iter()
            .filter(|(_, id)| id.is_some())
            .map(|(key, _)| key)
            .collect();
        keys.sort_unstable();
        keys
    }

    /// `(key, instance identity)` pairs.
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
            ocr: self
                .ocr
                .clone()
                .map(|bridge| Arc::new(ForeignOcr(bridge)) as Arc<dyn OcrBridge>),
            media_store: self
                .media_store
                .clone()
                .map(|bridge| Arc::new(ForeignMediaStore(bridge)) as Arc<dyn MediaStoreBridge>),
            conditions: self
                .conditions
                .clone()
                .map(|bridge| Arc::new(ForeignConditions(bridge)) as Arc<dyn DeviceConditionsBridge>),
            notifier: self
                .notifier
                .clone()
                .map(|bridge| Arc::new(ForeignNotifier(bridge)) as Arc<dyn NotifierBridge>),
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
    fn thumbnail(
        &self,
        source: String,
        output: String,
        max_side: i64,
        quality: i64,
        format: String,
    ) -> Result<String, BridgeException> {
        self.0
            .thumbnail(source, output, clamp_i32(max_side), clamp_i32(quality), format)
            .map_err(bridge_exception)
    }

    fn video_frame(
        &self,
        source: String,
        output: String,
        max_side: i64,
        quality: i64,
        at_ms: i64,
    ) -> Result<String, BridgeException> {
        self.0
            .video_frame(source, output, clamp_i32(max_side), clamp_i32(quality), at_ms)
            .map_err(bridge_exception)
    }

    fn pdf_page(&self, source: String, output: String, index: i64, max_side: i64) -> Result<String, BridgeException> {
        self.0
            .pdf_page(source, output, clamp_i32(index), clamp_i32(max_side))
            .map_err(bridge_exception)
    }

    fn metadata(&self, source: String, mime_type: String) -> Result<String, BridgeException> {
        self.0.metadata(source, mime_type).map_err(bridge_exception)
    }

    fn transcode_video(
        &self,
        source: String,
        output: String,
        spec_json: String,
        timeout_ms: i64,
    ) -> Result<String, BridgeException> {
        self.0
            .transcode_video(source, output, spec_json, timeout_ms)
            .map_err(bridge_exception)
    }
}

/// `OcrBridge` (A13) over the Kotlin `Ocr`.
pub struct ForeignOcr(pub Arc<dyn Ocr>);

impl OcrBridge for ForeignOcr {
    fn available(&self) -> Result<bool, BridgeException> {
        self.0.available().map_err(bridge_exception)
    }

    fn recognize(&self, source_ref: String, max_side: i64) -> Result<String, BridgeException> {
        self.0
            .recognize(source_ref, clamp_i32(max_side))
            .map_err(bridge_exception)
    }
}

/// `MediaStoreBridge` (A13) over the Kotlin `MediaStoreSource`. Kotlin's `changes(sinceGeneration, limit)` is not
/// used by the adapters (they call `media_changes`), so it stays reachable only on the foreign trait.
pub struct ForeignMediaStore(pub Arc<dyn MediaStoreSource>);

impl MediaStoreBridge for ForeignMediaStore {
    fn access(&self) -> Result<String, BridgeException> {
        self.0.access().map_err(bridge_exception)
    }

    fn buckets(&self) -> Result<String, BridgeException> {
        self.0.buckets().map_err(bridge_exception)
    }

    fn scan(&self, bucket_id: String, after: i64, limit: i64) -> Result<String, BridgeException> {
        self.0
            .scan(bucket_id, after, clamp_i32(limit))
            .map_err(bridge_exception)
    }

    fn media_changes(&self, since_generation: i64) -> Result<String, BridgeException> {
        self.0.media_changes(since_generation).map_err(bridge_exception)
    }

    fn exists(&self, ids_json: String) -> Result<String, BridgeException> {
        self.0.exists(ids_json).map_err(bridge_exception)
    }

    fn open_fd(&self, uri: String, require_original: bool) -> Result<i64, BridgeException> {
        self.0
            .open_fd(uri, require_original)
            .map(i64::from)
            .map_err(bridge_exception)
    }
}

/// `DeviceConditionsBridge` + `TimeZoneBridge` (A13) over the Kotlin `DeviceConditions`.
pub struct ForeignConditions(pub Arc<dyn DeviceConditions>);

impl TimeZoneBridge for ForeignConditions {
    fn time_zone_id(&self) -> Result<String, BridgeException> {
        self.0.time_zone_id().map_err(bridge_exception)
    }
}

impl DeviceConditionsBridge for ForeignConditions {
    fn snapshot(&self) -> Result<String, BridgeException> {
        self.0.snapshot().map_err(bridge_exception)
    }
}

/// `NotifierBridge` (A13) over the Kotlin `Notifier`.
pub struct ForeignNotifier(pub Arc<dyn Notifier>);

impl NotifierBridge for ForeignNotifier {
    fn emit(&self, event: String, payload_json: String) -> Result<(), BridgeException> {
        self.0.emit(event, payload_json).map_err(bridge_exception)
    }
}

/// `ContentImportsBridge` (A13) over the Kotlin `ContentImports`.
pub struct ForeignContentImports(pub Arc<dyn ContentImports>);

impl ContentImportsBridge for ForeignContentImports {
    fn describe(&self, handle: i64) -> Result<String, BridgeException> {
        self.0.describe(handle).map_err(bridge_exception)
    }

    fn adopt(&self, handle: i64) -> Result<i64, BridgeException> {
        self.0.adopt(handle).map(i64::from).map_err(bridge_exception)
    }

    fn open_document(&self, uri: String) -> Result<i64, BridgeException> {
        self.0.open_document(uri).map(i64::from).map_err(bridge_exception)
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
            Err(HostBridgeError::Failed {
                code: "permission_denied".into(),
                reason: "/secret/path".into(),
            })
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
        let first = HostBridges {
            ocr: Some(ocr.clone()),
            ..HostBridges::default()
        };
        let same = HostBridges {
            ocr: Some(ocr),
            ..HostBridges::default()
        };
        let other = HostBridges {
            ocr: Some(Arc::new(FakeOcr)),
            ..HostBridges::default()
        };
        assert_eq!(first.identities(), same.identities());
        assert_ne!(first.identities(), other.identities());
    }

    #[test]
    fn adapters_forward_calls_and_reduce_errors_to_codes() {
        let ocr = ForeignOcr(Arc::new(FakeOcr));
        assert_eq!(ocr.recognize("fd:3".into(), 2048).unwrap(), r#"{"text":"fd:3:2048"}"#);
        let notifier = ForeignNotifier(Arc::new(FakeNotifier));
        let exception = notifier.emit("attention".into(), "{}".into()).unwrap_err();
        assert_eq!(exception.code.as_deref(), Some("permission_denied"));
        let error = bento_adapters::android::bridge::bridge_error(&exception);
        assert_eq!(error.code, "permission_denied");
        assert!(!error.to_string().contains("/secret/path"));
    }

    #[test]
    fn kotlin_reasons_never_pass_the_boundary() {
        let path = "/data/user/0/dev.bento/files/secret-photo.jpg content://media/external/42";
        let error = HostBridgeError::Failed {
            code: "not_found".into(),
            reason: path.into(),
        };
        assert!(!format!("{error:?}").contains("secret-photo"));
        assert!(!error.to_string().contains("secret-photo"));
        let exception = bridge_exception(error);
        assert_eq!(exception.code.as_deref(), Some("not_found"));
        assert!(exception.message.is_empty());
        assert!(!format!("{exception:?}").contains("secret-photo"));
        let untyped = bridge_exception(HostBridgeError::Failed {
            code: String::new(),
            reason: path.into(),
        });
        assert!(untyped.message.is_empty());
        // Unknown Kotlin codes (`key_lost`) become `io`.
        let mapped = bento_adapters::android::bridge::bridge_error(&bridge_exception(HostBridgeError::Failed {
            code: "key_lost".into(),
            reason: path.into(),
        }));
        assert_eq!(mapped.code, "io");
        assert!(!mapped.to_string().contains("secret-photo"));
    }

    #[test]
    fn unexpected_kotlin_exceptions_are_io() {
        let error = HostBridgeError::from(uniffi::UnexpectedUniFFICallbackError::new("boom"));
        assert_eq!(error.code(), "io");
        let untyped = bridge_exception(HostBridgeError::Failed {
            code: String::new(),
            reason: "x".into(),
        });
        assert_eq!(untyped.code, None);
    }

    #[test]
    fn sizes_are_clamped_to_kotlin_ints() {
        assert_eq!(clamp_i32(2048), 2048);
        assert_eq!(clamp_i32(i64::MAX), i32::MAX);
        assert_eq!(clamp_i32(i64::MIN), i32::MIN);
    }
}
