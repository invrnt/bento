//! Port of `bento/adapters/android/media_store.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! `MediaLibraryPort` and backup suggestions over the `MediaStoreSource` bridge.

use std::collections::{HashMap, HashSet};
use std::io::BufReader;
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::Value;

use bento_domain::backup::{BackupSuggestion, BackupSuggestionKind, MediaAccess, MediaBucket, MediaItem};
use bento_domain::errors::DomainError;
use bento_domain::media_buckets::{BucketKind, RECOMMENDED_BUCKET_KINDS, classify_bucket};
use bento_ports::backup::{
    BackupSuggestionsPort, FolderChangeCallback, FolderWatcherPort, MediaChanges, MediaItemIter, MediaLibraryPort,
    MediaRead,
};

use crate::android::bridge::{
    BridgeError, BridgeException, adopt_descriptor, call, call_json, json_int, json_str, json_str_or_empty, json_truthy,
};

pub const SCAN_PAGE: i64 = 500;
/// Suggestion shown when the phone has no camera bucket yet (empty camera roll): enabling it means
/// `policy.camera_auto`; the first camera bucket that appears is then backed up automatically.
pub const CAMERA_PLACEHOLDER_PATH: &str = "media_store:camera";
pub const CAMERA_PLACEHOLDER_LABEL: &str = "Cámara";
pub const MEDIA_STORE_PREFIX: &str = "media_store:";
/// `application::backup::MEDIA_SYNC_SOURCE_ID`.
pub const MEDIA_SYNC_PATH: &str = "media_store:sync";
const OPEN_BUFFER_BYTES: usize = 1024 * 1024;

/// The Kotlin `MediaStoreSource` bridge. Every method but `open_fd` returns JSON text.
pub trait MediaStoreBridge: Send + Sync {
    /// `{full, partial, location}`.
    fn access(&self) -> Result<String, BridgeException>;

    /// `[{bucket_id, name, relative_path, count, video_count, size_bytes}]`.
    fn buckets(&self) -> Result<String, BridgeException>;

    /// `{items: [...], next_after}`: items of the bucket with `_id > after`, at most `limit`.
    fn scan(&self, bucket_id: String, after: i64, limit: i64) -> Result<String, BridgeException>;

    /// `{generation, volume_version, items, deleted_ids}` (Kotlin `media_changes`).
    fn media_changes(&self, since_generation: i64) -> Result<String, BridgeException>;

    /// The ids (JSON array of ints in `ids_json`) still present, as a JSON array.
    fn exists(&self, ids_json: String) -> Result<String, BridgeException>;

    /// A detached file descriptor over the item's content (Kotlin `openFd`); the caller owns it.
    fn open_fd(&self, uri: String, require_original: bool) -> Result<i64, BridgeException>;
}

pub struct BridgeMediaLibrary {
    bridge: Arc<dyn MediaStoreBridge>,
    page_size: i64,
}

impl BridgeMediaLibrary {
    pub fn new(bridge: Arc<dyn MediaStoreBridge>) -> Self {
        Self::with_page_size(bridge, SCAN_PAGE)
    }

    pub fn with_page_size(bridge: Arc<dyn MediaStoreBridge>, page_size: i64) -> Self {
        Self { bridge, page_size }
    }

    pub fn access(&self) -> Result<MediaAccess, BridgeError> {
        let data = call_json("access", self.bridge.access())?;
        let data = data.as_object().cloned().unwrap_or_default();
        Ok(MediaAccess {
            full: json_truthy(data.get("full")),
            partial: json_truthy(data.get("partial")),
            location: json_truthy(data.get("location")),
        })
    }

    pub fn buckets(&self) -> Result<Vec<MediaBucket>, BridgeError> {
        let data = call_json("buckets", self.bridge.buckets())?;
        let mut buckets = Vec::new();
        for raw in data.as_array().map(Vec::as_slice).unwrap_or_default() {
            let Some(raw) = raw.as_object() else {
                continue;
            };
            if !json_truthy(raw.get("bucket_id")) {
                continue;
            }
            buckets.push(MediaBucket {
                bucket_id: raw.get("bucket_id").map(json_str).unwrap_or_default(),
                name: json_str_or_empty(raw.get("name")),
                relative_path: json_str_or_empty(raw.get("relative_path")),
                count: json_int(raw.get("count")).unwrap_or(0),
                video_count: json_int(raw.get("video_count")).unwrap_or(0),
                size_bytes: json_int(raw.get("size_bytes")).unwrap_or(0),
            });
        }
        Ok(buckets)
    }

    /// Every visible item of the bucket, one bridge page at a time.
    pub fn scan(&self, bucket_id: &str) -> ScanPages<'_> {
        ScanPages {
            library: self,
            bucket_id: bucket_id.to_string(),
            after: 0,
            page: Vec::new(),
            done: false,
        }
    }

    fn scan_page(&self, bucket_id: &str, after: i64) -> Result<(Vec<MediaItem>, Option<i64>), BridgeError> {
        let page = call_json("scan", self.bridge.scan(bucket_id.to_string(), after, self.page_size))?;
        let Value::Object(page) = page else {
            return Err(BridgeError::io("scan returned malformed JSON"));
        };
        let items = items_of(page.get("items"));
        let next_after = match page.get("next_after") {
            Some(Value::Number(number)) => number.as_i64(),
            _ => None,
        };
        Ok((items, next_after))
    }

    pub fn changes(&self, since_generation: i64) -> Result<MediaChanges, BridgeError> {
        let page = call_json("media_changes", self.bridge.media_changes(since_generation))?;
        let Value::Object(page) = page else {
            return Err(BridgeError::io("media_changes returned malformed JSON"));
        };
        let generation = json_int(page.get("generation"))
            .unwrap_or(since_generation)
            .max(since_generation);
        let deleted_ids = match page.get("deleted_ids") {
            Some(Value::Array(values)) => values.iter().filter(|value| !value.is_null()).map(json_str).collect(),
            _ => Vec::new(),
        };
        Ok(MediaChanges {
            generation,
            volume_version: json_str_or_empty(page.get("volume_version")),
            items: items_of(page.get("items")),
            deleted_ids,
        })
    }

    pub fn existing(&self, media_ids: &[String]) -> Result<HashSet<String>, BridgeError> {
        if media_ids.is_empty() {
            return Ok(HashSet::new());
        }
        let ids = media_ids
            .iter()
            .map(|value| value.trim().parse::<i64>())
            .collect::<Result<Vec<i64>, _>>()
            .map_err(|_| BridgeError::io("exists needs numeric media ids"))?;
        let ids_json = serde_json::to_string(&ids).map_err(|_| BridgeError::io("exists ids"))?;
        let data = call_json("exists", self.bridge.exists(ids_json))?;
        Ok(match data {
            Value::Array(values) => values.iter().map(json_str).collect(),
            _ => HashSet::new(),
        })
    }

    /// A buffered reader over the adopted descriptor; dropping it closes the descriptor.
    pub fn open(&self, item: &MediaItem, require_original: bool) -> Result<BufReader<std::fs::File>, BridgeError> {
        let descriptor = call(self.bridge.open_fd(item.uri.clone(), require_original))?;
        if descriptor < 0 {
            return Err(BridgeError::io("openFd returned no descriptor"));
        }
        let file =
            adopt_descriptor(descriptor).map_err(|_| BridgeError::io("openFd returned an invalid descriptor"))?;
        Ok(BufReader::with_capacity(OPEN_BUFFER_BYTES, file))
    }
}

/// Lazy pages of `BridgeMediaLibrary::scan`: the next bridge page is read when the current one is used up.
pub struct ScanPages<'a> {
    library: &'a BridgeMediaLibrary,
    bucket_id: String,
    after: i64,
    page: Vec<MediaItem>,
    done: bool,
}

impl Iterator for ScanPages<'_> {
    type Item = Result<MediaItem, BridgeError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if !self.page.is_empty() {
                return Some(Ok(self.page.remove(0)));
            }
            if self.done {
                return None;
            }
            match self.library.scan_page(&self.bucket_id, self.after) {
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
                Ok((items, next_after)) => {
                    self.page = items;
                    match next_after {
                        Some(next) if next > self.after => self.after = next,
                        _ => self.done = true,
                    }
                }
            }
        }
    }
}

fn items_of(raw: Option<&Value>) -> Vec<MediaItem> {
    match raw {
        Some(Value::Array(values)) => values.iter().filter_map(media_item).collect(),
        _ => Vec::new(),
    }
}

pub fn media_item(raw: &Value) -> Option<MediaItem> {
    let raw = raw.as_object()?;
    let media_id = raw.get("media_id").filter(|value| !value.is_null())?;
    let uri = raw.get("uri").and_then(Value::as_str).filter(|uri| !uri.is_empty())?;
    let media_id = json_str(media_id);
    let display_name = json_str_or_empty(raw.get("display_name"));
    let mime_type = json_str_or_empty(raw.get("mime_type"));
    Some(MediaItem {
        uri: uri.to_string(),
        bucket_id: json_str_or_empty(raw.get("bucket_id")),
        display_name: if display_name.is_empty() {
            media_id.clone()
        } else {
            display_name
        },
        mime_type: if mime_type.is_empty() {
            "application/octet-stream".to_string()
        } else {
            mime_type
        },
        size_bytes: json_int(raw.get("size_bytes")).unwrap_or(0),
        generation: json_int(raw.get("generation")).unwrap_or(0),
        date_taken_ms: json_int(raw.get("date_taken_ms")),
        date_modified_s: json_int(raw.get("date_modified_s")),
        width: json_int(raw.get("width")),
        height: json_int(raw.get("height")),
        duration_ms: json_int(raw.get("duration_ms")),
        relative_path: json_str_or_empty(raw.get("relative_path")),
        media_id,
    })
}

impl MediaLibraryPort for BridgeMediaLibrary {
    fn access(&self) -> Result<MediaAccess, DomainError> {
        Ok(BridgeMediaLibrary::access(self)?)
    }

    fn buckets(&self) -> Result<Vec<MediaBucket>, DomainError> {
        Ok(BridgeMediaLibrary::buckets(self)?)
    }

    fn scan<'a>(&'a self, bucket_id: &str) -> MediaItemIter<'a> {
        Box::new(BridgeMediaLibrary::scan(self, bucket_id).map(|item| item.map_err(DomainError::from)))
    }

    fn changes(&self, since_generation: i64) -> Result<MediaChanges, DomainError> {
        Ok(BridgeMediaLibrary::changes(self, since_generation)?)
    }

    fn existing(&self, media_ids: &[String]) -> Result<HashSet<String>, DomainError> {
        Ok(BridgeMediaLibrary::existing(self, media_ids)?)
    }

    fn open(&self, item: &MediaItem, require_original: bool) -> Result<Box<dyn MediaRead>, DomainError> {
        Ok(Box::new(BridgeMediaLibrary::open(self, item, require_original)?))
    }
}

/// `BackupSuggestionsPort` on Android: one row per bucket, `path` = `media_store:<bucket_id>`.
///
/// Buckets are classified by path; only camera buckets are recommended. Empty buckets are dropped except
/// camera ones, and with no camera bucket at all a placeholder Cámara row (no `bucket_id`) is listed.
/// Order: recommended, then screenshots, then the rest by count (largest first). `is_new` is filled by the
/// application layer.
pub struct MediaStoreSuggestions {
    library: Arc<BridgeMediaLibrary>,
}

impl MediaStoreSuggestions {
    pub fn new(library: Arc<BridgeMediaLibrary>) -> Self {
        Self { library }
    }

    pub fn suggestions(&self) -> Result<Vec<BackupSuggestion>, BridgeError> {
        let mut items = Vec::new();
        for bucket in self.library.buckets()? {
            let kind = classify_bucket(&bucket.relative_path, &bucket.name);
            if bucket.count <= 0 && kind != BucketKind::Camera {
                continue;
            }
            items.push(BackupSuggestion {
                path: format!("{MEDIA_STORE_PREFIX}{}", bucket.bucket_id),
                label: bucket.name.clone(),
                kind: BackupSuggestionKind::MediaStore,
                bucket_id: Some(bucket.bucket_id.clone()),
                count: Some(bucket.count),
                recommended: RECOMMENDED_BUCKET_KINDS.contains(&kind),
                bucket_kind: Some(kind),
                size_bytes: Some(bucket.size_bytes),
                is_new: false,
            });
        }
        if !items.iter().any(|item| item.bucket_kind == Some(BucketKind::Camera)) {
            items.push(BackupSuggestion {
                path: CAMERA_PLACEHOLDER_PATH.to_string(),
                label: CAMERA_PLACEHOLDER_LABEL.to_string(),
                kind: BackupSuggestionKind::MediaStore,
                bucket_id: None,
                count: Some(0),
                bucket_kind: Some(BucketKind::Camera),
                recommended: true,
                size_bytes: Some(0),
                is_new: false,
            });
        }
        items.sort_by_key(suggestion_order);
        Ok(items)
    }
}

fn suggestion_order(item: &BackupSuggestion) -> (i64, i64, String) {
    let rank = if item.recommended {
        0
    } else if item.bucket_kind == Some(BucketKind::Screenshots) {
        1
    } else {
        2
    };
    (rank, -item.count.unwrap_or(0), item.label.to_lowercase())
}

impl BackupSuggestionsPort for MediaStoreSuggestions {
    /// The port cannot fail: a bridge failure lists no suggestions (logged).
    fn suggestions(&self) -> Vec<BackupSuggestion> {
        match MediaStoreSuggestions::suggestions(self) {
            Ok(items) => items,
            Err(error) => {
                tracing::warn!(target: "bento.android.media_store", "Media buckets unavailable ({})", error.code);
                Vec::new()
            }
        }
    }
}

/// `FolderWatcherPort` for `media_store` sources: Kotlin's `ContentObserver` reports changes through
/// `engine.on_event("media_changed", {"bucket_ids": [...]})`, which calls `notify`.
#[derive(Default)]
pub struct MediaStoreWatcher {
    watches: Mutex<HashMap<String, (String, FolderChangeCallback)>>,
}

impl MediaStoreWatcher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn watch(&self, source_id: &str, path: &str, on_change: FolderChangeCallback) {
        self.watches
            .lock()
            .insert(source_id.to_string(), (path.to_string(), on_change));
    }

    pub fn unwatch(&self, source_id: &str) {
        self.watches.lock().remove(source_id);
    }

    pub fn stop(&self) {
        self.watches.lock().clear();
    }

    /// Report a change to every watched source of `bucket_ids` (None = all); returns how many were told.
    /// The source-less sync scan (`MEDIA_SYNC_PATH`, watched while the camera roll is empty) hears every bucket.
    pub fn notify(&self, bucket_ids: Option<&HashSet<String>>) -> i64 {
        let targets: Vec<(String, String, FolderChangeCallback)> = {
            let watches = self.watches.lock();
            watches
                .iter()
                .filter(|(_, (path, _))| match bucket_ids {
                    None => true,
                    Some(ids) => {
                        path == MEDIA_SYNC_PATH
                            || ids.contains(path.strip_prefix(MEDIA_STORE_PREFIX).unwrap_or(path.as_str()))
                    }
                })
                .map(|(source_id, (path, callback))| (source_id.clone(), path.clone(), Arc::clone(callback)))
                .collect()
        };
        for (source_id, path, callback) in &targets {
            callback(source_id.clone(), path.clone());
        }
        targets.len() as i64
    }
}

impl FolderWatcherPort for MediaStoreWatcher {
    fn watch(&self, source_id: &str, path: &str, on_change: FolderChangeCallback) -> Result<(), DomainError> {
        MediaStoreWatcher::watch(self, source_id, path, on_change);
        Ok(())
    }

    fn unwatch(&self, source_id: &str) {
        MediaStoreWatcher::unwatch(self, source_id);
    }

    fn stop(&self) {
        MediaStoreWatcher::stop(self);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Read;
    use std::path::PathBuf;

    use serde_json::json;

    use super::*;

    struct FakeItem {
        id: i64,
        bucket: String,
        name: String,
        path: PathBuf,
        size: i64,
    }

    /// `MediaStoreSource` over files in a temporary directory.
    pub(crate) struct FakeMediaStoreSource {
        root: PathBuf,
        buckets: Mutex<Vec<(String, String, String)>>,
        items: Mutex<Vec<FakeItem>>,
        pub calls: Mutex<Vec<String>>,
    }

    impl FakeMediaStoreSource {
        pub(crate) fn new(root: PathBuf) -> Self {
            Self {
                root,
                buckets: Mutex::default(),
                items: Mutex::default(),
                calls: Mutex::default(),
            }
        }

        pub(crate) fn add_bucket(&self, bucket_id: &str, name: &str, relative_path: &str) {
            self.buckets
                .lock()
                .push((bucket_id.into(), name.into(), relative_path.into()));
        }

        pub(crate) fn add(&self, bucket_id: &str, name: &str, content: &[u8]) -> i64 {
            let mut items = self.items.lock();
            let id = items.len() as i64 + 1;
            let path = self.root.join(format!("{id}-{name}"));
            std::fs::write(&path, content).unwrap();
            items.push(FakeItem {
                id,
                bucket: bucket_id.into(),
                name: name.into(),
                path,
                size: content.len() as i64,
            });
            id
        }

        fn remove(&self, id: i64) {
            self.items.lock().retain(|item| item.id != id);
        }

        fn relative_path(&self, bucket_id: &str) -> String {
            self.buckets
                .lock()
                .iter()
                .find(|bucket| bucket.0 == bucket_id)
                .map(|b| b.2.clone())
                .unwrap_or_default()
        }

        fn item_json(&self, item: &FakeItem) -> Value {
            json!({
                "media_id": item.id,
                "uri": format!("content://media/external/images/media/{}", item.id),
                "bucket_id": item.bucket,
                "display_name": item.name,
                "mime_type": "image/jpeg",
                "size_bytes": item.size,
                "generation": item.id,
                "relative_path": self.relative_path(&item.bucket),
            })
        }
    }

    impl MediaStoreBridge for FakeMediaStoreSource {
        fn access(&self) -> Result<String, BridgeException> {
            Ok(json!({"full": true, "partial": false, "location": true}).to_string())
        }

        fn buckets(&self) -> Result<String, BridgeException> {
            let items = self.items.lock();
            let buckets: Vec<Value> = self
                .buckets
                .lock()
                .iter()
                .map(|(id, name, relative)| {
                    let mine: Vec<&FakeItem> = items.iter().filter(|item| &item.bucket == id).collect();
                    json!({
                        "bucket_id": id, "name": name, "relative_path": relative, "count": mine.len(),
                        "video_count": 0, "size_bytes": mine.iter().map(|item| item.size).sum::<i64>(),
                    })
                })
                .collect();
            Ok(Value::Array(buckets).to_string())
        }

        fn scan(&self, bucket_id: String, after: i64, limit: i64) -> Result<String, BridgeException> {
            self.calls.lock().push(format!("scan:{bucket_id}:{after}"));
            let items = self.items.lock();
            let page: Vec<&FakeItem> = items
                .iter()
                .filter(|item| item.bucket == bucket_id && item.id > after)
                .take(limit as usize)
                .collect();
            let next_after = if page.len() as i64 == limit {
                page.last().map(|item| item.id)
            } else {
                None
            };
            let rendered: Vec<Value> = page.iter().map(|item| self.item_json(item)).collect();
            Ok(json!({"items": rendered, "next_after": next_after}).to_string())
        }

        fn media_changes(&self, since_generation: i64) -> Result<String, BridgeException> {
            let items = self.items.lock();
            let changed: Vec<Value> = items
                .iter()
                .filter(|item| item.id > since_generation)
                .map(|item| self.item_json(item))
                .collect();
            let generation = items.iter().map(|item| item.id).max().unwrap_or(since_generation);
            Ok(
                json!({"generation": generation, "volume_version": "v1", "items": changed, "deleted_ids": []})
                    .to_string(),
            )
        }

        fn exists(&self, ids_json: String) -> Result<String, BridgeException> {
            let ids: Vec<i64> = serde_json::from_str(&ids_json).map_err(|_| BridgeException::new("io", ""))?;
            let items = self.items.lock();
            let present: Vec<i64> = ids
                .into_iter()
                .filter(|id| items.iter().any(|item| item.id == *id))
                .collect();
            Ok(json!(present).to_string())
        }

        #[cfg(unix)]
        fn open_fd(&self, uri: String, _require_original: bool) -> Result<i64, BridgeException> {
            use std::os::fd::IntoRawFd;
            let id: i64 = uri.rsplit('/').next().and_then(|id| id.parse().ok()).unwrap_or(-1);
            let items = self.items.lock();
            let item = items
                .iter()
                .find(|item| item.id == id)
                .ok_or_else(|| BridgeException::new("not_found", ""))?;
            let file = std::fs::File::open(&item.path).map_err(|_| BridgeException::new("io", ""))?;
            Ok(i64::from(file.into_raw_fd()))
        }

        #[cfg(not(unix))]
        fn open_fd(&self, _uri: String, _require_original: bool) -> Result<i64, BridgeException> {
            Err(BridgeException::new("unsupported", ""))
        }
    }

    #[test]
    fn media_library_pages_scans_checks_existence_and_opens_descriptors() {
        let dir = tempfile::tempdir().unwrap();
        let bridge = Arc::new(FakeMediaStoreSource::new(dir.path().to_path_buf()));
        bridge.add_bucket("cam", "Camera", "DCIM/Camera/");
        bridge.add_bucket("dl", "Download", "Download/");
        let ids: Vec<i64> = (0..7)
            .map(|index| bridge.add("cam", &format!("IMG_{index}.jpg"), format!("photo {index}").as_bytes()))
            .collect();
        let library = Arc::new(BridgeMediaLibrary::with_page_size(bridge.clone(), 3));
        let items: Vec<MediaItem> = library.scan("cam").collect::<Result<_, _>>().unwrap();
        assert_eq!(
            items.iter().map(|item| item.media_id.clone()).collect::<Vec<_>>(),
            ids.iter().map(|id| id.to_string()).collect::<Vec<_>>()
        );
        assert_eq!(
            bridge
                .calls
                .lock()
                .iter()
                .filter(|call| call.starts_with("scan:cam"))
                .count(),
            3
        );
        assert_eq!(items[0].generation, ids[0]);
        assert_eq!(items[0].relative_path, "DCIM/Camera/");
        bridge.remove(ids[0]);
        let existing = library.existing(&[ids[0].to_string(), ids[1].to_string()]).unwrap();
        assert_eq!(existing, HashSet::from([ids[1].to_string()]));
        if cfg!(unix) {
            let mut handle = library.open(&items[1], true).unwrap();
            let mut body = Vec::new();
            handle.read_to_end(&mut body).unwrap();
            assert_eq!(body, b"photo 1");
        }
        assert!(library.access().unwrap().location);
        let buckets = library.buckets().unwrap();
        assert_eq!(
            buckets
                .iter()
                .map(|bucket| (bucket.name.clone(), bucket.count))
                .collect::<Vec<_>>(),
            vec![("Camera".to_string(), 6), ("Download".to_string(), 0)]
        );
        let expected_size: i64 = (1..7).map(|index| format!("photo {index}").len() as i64).sum();
        assert_eq!(buckets[0].size_bytes, expected_size);
        assert_eq!(buckets[1].size_bytes, 0);
        let suggestions = MediaStoreSuggestions::new(library.clone()).suggestions().unwrap();
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].path, "media_store:cam");
        assert_eq!(suggestions[0].bucket_kind, Some(BucketKind::Camera));
        assert!(suggestions[0].recommended);
        assert_eq!(suggestions[0].size_bytes, Some(buckets[0].size_bytes));

        let changes = library.changes(5).unwrap();
        assert_eq!(changes.generation, 7);
        assert_eq!(changes.volume_version, "v1");
        assert_eq!(changes.items.len(), 2);
    }

    #[test]
    fn suggestions_list_a_camera_placeholder_without_camera_buckets() {
        let dir = tempfile::tempdir().unwrap();
        let bridge = Arc::new(FakeMediaStoreSource::new(dir.path().to_path_buf()));
        bridge.add_bucket("dl", "Download", "Download/");
        bridge.add("dl", "a.jpg", b"a");
        let library = Arc::new(BridgeMediaLibrary::new(bridge));
        let suggestions = MediaStoreSuggestions::new(library).suggestions().unwrap();
        assert_eq!(suggestions[0].path, CAMERA_PLACEHOLDER_PATH);
        assert_eq!(suggestions[0].bucket_id, None);
        assert_eq!(suggestions[1].path, "media_store:dl");
    }

    fn recorder(changes: &Arc<Mutex<Vec<(String, String)>>>) -> FolderChangeCallback {
        let changes = Arc::clone(changes);
        Arc::new(move |source, path| changes.lock().push((source, path)))
    }

    #[test]
    fn media_store_watcher_routes_changes_by_bucket() {
        let watcher = MediaStoreWatcher::new();
        let changes = Arc::new(Mutex::new(Vec::new()));
        watcher.watch("src_cam", "media_store:cam", recorder(&changes));
        watcher.watch("src_shots", "media_store:shots", recorder(&changes));
        assert_eq!(watcher.notify(Some(&HashSet::from(["cam".to_string()]))), 1);
        assert_eq!(watcher.notify(None), 2);
        watcher.unwatch("src_cam");
        assert_eq!(watcher.notify(Some(&HashSet::from(["cam".to_string()]))), 0);
        let mut seen = changes.lock().clone();
        seen.sort();
        assert_eq!(
            seen,
            vec![
                ("src_cam".to_string(), "media_store:cam".to_string()),
                ("src_cam".to_string(), "media_store:cam".to_string()),
                ("src_shots".to_string(), "media_store:shots".to_string()),
            ]
        );
    }

    #[test]
    fn media_store_watcher_sync_watch_hears_every_bucket() {
        let watcher = MediaStoreWatcher::new();
        let changes = Arc::new(Mutex::new(Vec::new()));
        watcher.watch(MEDIA_SYNC_PATH, MEDIA_SYNC_PATH, recorder(&changes));
        assert_eq!(
            watcher.notify(Some(&HashSet::from(["new-camera-bucket".to_string()]))),
            1
        );
        assert_eq!(watcher.notify(None), 1);
        assert_eq!(changes.lock().len(), 2);
    }
}
