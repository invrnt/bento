//! Phone backup from MediaStore buckets through the real backup service, with a fake MediaStoreSource bridge.
//!
//! At the service level (the HTTP shapes
//! of `/api/backup/*` are covered by `bento-http`). The Android host is process-wide, so the tests run one at a
//! time behind `HOST_LOCK`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bento_adapters::android::bridge::{BridgeException, TimeZoneBridge};
use bento_adapters::android::conditions::DeviceConditionsBridge;
use bento_adapters::android::host::{AndroidBridges, AndroidHost};
use bento_adapters::android::media_store::MediaStoreBridge;
use bento_adapters::android::notifier::NotifierBridge;
use bento_application::backup::UpdatePolicyOptions;
use bento_application::ingestion::assets::UploadedAssetFile;
use bento_infrastructure::db::migrate::run_migrations;
use bento_infrastructure::services::install_android_host;
use bento_infrastructure::settings::Settings;
use bento_infrastructure::storage_pipeline::{StoragePipelineComponents, get_storage_pipeline};
use parking_lot::Mutex;
use serde_json::{Value, json};

static HOST_LOCK: Mutex<()> = Mutex::new(());

const TAKEN_MS: i64 = 1_709_633_472_000;

struct Item {
    bucket: String,
    name: String,
    mime: String,
    size: i64,
    taken_ms: i64,
    generation: i64,
    path: PathBuf,
}

/// A bucketed media library over files in a directory; `open_fd` returns a real descriptor.
struct FakeMediaStore {
    root: PathBuf,
    buckets: Mutex<Vec<(String, String, String)>>,
    items: Mutex<BTreeMap<i64, Item>>,
    next_id: Mutex<i64>,
    opened: Mutex<Vec<i64>>,
}

impl FakeMediaStore {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            buckets: Mutex::default(),
            items: Mutex::default(),
            next_id: Mutex::new(1000),
            opened: Mutex::default(),
        }
    }

    fn add_bucket(&self, id: &str, name: &str, relative_path: &str) {
        std::fs::create_dir_all(self.root.join(id)).unwrap();
        self.buckets
            .lock()
            .push((id.to_owned(), name.to_owned(), relative_path.to_owned()));
    }

    fn next(&self) -> i64 {
        let mut next = self.next_id.lock();
        *next += 1;
        *next
    }

    fn add(&self, bucket: &str, name: &str, content: &[u8]) -> i64 {
        self.add_with(bucket, name, content, "image/jpeg", TAKEN_MS)
    }

    fn add_with(&self, bucket: &str, name: &str, content: &[u8], mime: &str, taken_ms: i64) -> i64 {
        let id = self.next();
        let path = self.root.join(bucket).join(name);
        std::fs::write(&path, content).unwrap();
        self.items.lock().insert(
            id,
            Item {
                bucket: bucket.to_owned(),
                name: name.to_owned(),
                mime: mime.to_owned(),
                size: content.len() as i64,
                taken_ms,
                generation: id,
                path,
            },
        );
        id
    }

    fn edit(&self, id: i64, content: &[u8]) {
        let generation = self.next();
        let mut items = self.items.lock();
        let item = items.get_mut(&id).unwrap();
        std::fs::write(&item.path, content).unwrap();
        item.generation = generation;
        item.size = content.len() as i64;
    }

    fn remove(&self, id: i64) {
        let item = self.items.lock().remove(&id).unwrap();
        std::fs::remove_file(item.path).unwrap();
    }

    fn relative_path(&self, bucket: &str) -> String {
        self.buckets
            .lock()
            .iter()
            .find(|(id, _, _)| id == bucket)
            .map(|(_, _, relative)| relative.clone())
            .unwrap_or_default()
    }

    fn render(&self, id: i64, item: &Item) -> Value {
        json!({
            "media_id": id,
            "uri": format!("content://media/external/images/media/{id}"),
            "bucket_id": item.bucket,
            "display_name": item.name,
            "mime_type": item.mime,
            "size_bytes": item.size,
            "date_taken_ms": item.taken_ms,
            "date_modified_s": item.taken_ms / 1000,
            "generation": item.generation,
            "width": 4000,
            "height": 3000,
            "duration_ms": null,
            "relative_path": self.relative_path(&item.bucket),
        })
    }
}

impl MediaStoreBridge for FakeMediaStore {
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
                let mine: Vec<&Item> = items.values().filter(|item| &item.bucket == id).collect();
                json!({
                    "bucket_id": id, "name": name, "relative_path": relative, "count": mine.len(),
                    "video_count": mine.iter().filter(|item| item.mime.starts_with("video/")).count(),
                    "size_bytes": mine.iter().map(|item| item.size).sum::<i64>(),
                })
            })
            .collect();
        Ok(Value::Array(buckets).to_string())
    }

    fn scan(&self, bucket_id: String, after: i64, limit: i64) -> Result<String, BridgeException> {
        let items = self.items.lock();
        let matching: Vec<(&i64, &Item)> = items
            .iter()
            .filter(|(id, item)| item.bucket == bucket_id && **id > after)
            .collect();
        let page: Vec<(&i64, &Item)> = matching.iter().take(limit as usize).cloned().collect();
        let next_after = if matching.len() > limit as usize {
            page.last().map(|(id, _)| **id)
        } else {
            None
        };
        let rendered: Vec<Value> = page.iter().map(|(id, item)| self.render(**id, item)).collect();
        Ok(json!({"items": rendered, "next_after": next_after}).to_string())
    }

    fn media_changes(&self, since_generation: i64) -> Result<String, BridgeException> {
        let items = self.items.lock();
        let mut changed: Vec<(&i64, &Item)> = items
            .iter()
            .filter(|(_, item)| item.generation > since_generation)
            .collect();
        changed.sort_by_key(|(_, item)| item.generation);
        let generation = changed
            .iter()
            .map(|(_, item)| item.generation)
            .max()
            .unwrap_or(since_generation);
        let rendered: Vec<Value> = changed.iter().map(|(id, item)| self.render(**id, item)).collect();
        Ok(json!({"generation": generation, "volume_version": "v1", "items": rendered, "deleted_ids": []}).to_string())
    }

    fn exists(&self, ids_json: String) -> Result<String, BridgeException> {
        let ids: Vec<i64> = serde_json::from_str(&ids_json).map_err(|_| BridgeException::new("io", ""))?;
        let items = self.items.lock();
        let present: Vec<i64> = ids.into_iter().filter(|id| items.contains_key(id)).collect();
        Ok(json!(present).to_string())
    }

    #[cfg(unix)]
    fn open_fd(&self, uri: String, _require_original: bool) -> Result<i64, BridgeException> {
        use std::os::fd::IntoRawFd;
        let id: i64 = uri.rsplit('/').next().and_then(|id| id.parse().ok()).unwrap_or(-1);
        let items = self.items.lock();
        let item = items.get(&id).ok_or_else(|| BridgeException::new("not_found", ""))?;
        let file = std::fs::File::open(&item.path).map_err(|_| BridgeException::new("io", ""))?;
        let descriptor = i64::from(file.into_raw_fd());
        self.opened.lock().push(descriptor);
        Ok(descriptor)
    }

    #[cfg(not(unix))]
    fn open_fd(&self, _uri: String, _require_original: bool) -> Result<i64, BridgeException> {
        Err(BridgeException::new("unsupported", ""))
    }
}

struct Conditions;

impl TimeZoneBridge for Conditions {
    fn time_zone_id(&self) -> Result<String, BridgeException> {
        Ok("UTC".into())
    }
}

impl DeviceConditionsBridge for Conditions {
    fn snapshot(&self) -> Result<String, BridgeException> {
        Ok(json!({
            "online": true, "metered": false, "unmetered": true, "charging": true, "battery_pct": 90,
            "power_save": false, "data_saver": false, "storage_free_bytes": 10_000_000_000_i64, "thermal": "none"
        })
        .to_string())
    }
}

#[derive(Default)]
struct Notifier {
    events: Mutex<Vec<String>>,
}

impl NotifierBridge for Notifier {
    fn emit(&self, event: String, _payload_json: String) -> Result<(), BridgeException> {
        self.events.lock().push(event);
        Ok(())
    }
}

struct Phone {
    _dir: tempfile::TempDir,
    data_dir: PathBuf,
    store: Arc<FakeMediaStore>,
    notifier: Arc<Notifier>,
    components: Arc<StoragePipelineComponents>,
}

impl Drop for Phone {
    fn drop(&mut self) {
        install_android_host(None);
    }
}

fn settings_for(data_dir: &Path, android: bool) -> Settings {
    Settings {
        data_dir: data_dir.to_string_lossy().into_owned(),
        storage_backend: "local".to_owned(),
        platform: if android { "android" } else { "linux" }.to_owned(),
        device_name: "Pixel 7a".to_owned(),
        ..Settings::default()
    }
}

fn phone() -> Phone {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(FakeMediaStore::new(dir.path().join("media")));
    store.add_bucket("cam", "Camera", "DCIM/Camera/");
    store.add_bucket("wa", "WhatsApp Images", "Pictures/WhatsApp/");
    store.add_bucket("empty", "Empty", "Empty/");
    let notifier = Arc::new(Notifier::default());
    install_android_host(Some(Arc::new(AndroidHost::from_bridges(AndroidBridges {
        media_store: Some(store.clone()),
        conditions: Some(Arc::new(Conditions)),
        notifier: Some(notifier.clone()),
        ..AndroidBridges::default()
    }))));
    let data_dir = dir.path().join("data");
    let settings = settings_for(&data_dir, true);
    run_migrations(&settings).unwrap();
    let components = get_storage_pipeline(&settings).unwrap();
    Phone {
        _dir: dir,
        data_dir,
        store,
        notifier,
        components,
    }
}

fn sql(data_dir: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(data_dir.join("db").join("bento.sqlite3")).unwrap()
}

/// `source_key -> (state, asset_id, error_code)` of every backup file.
fn files(data_dir: &Path) -> HashMap<String, (String, Option<String>, Option<String>)> {
    let connection = sql(data_dir);
    let mut statement = connection
        .prepare("SELECT source_key, state, asset_id, error_code FROM backup_files")
        .unwrap();
    statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn asset_count(data_dir: &Path) -> i64 {
    sql(data_dir)
        .query_row("SELECT count(*) FROM assets", [], |row| row.get(0))
        .unwrap()
}

async fn upload(components: &StoragePipelineComponents, dir: &Path, name: &str, content: &[u8]) -> String {
    let path = dir.join(format!("upload-{name}"));
    std::fs::write(&path, content).unwrap();
    let mut file = UploadedAssetFile::new(&path, name);
    file.declared_mime_type = Some("image/jpeg".to_owned());
    components.ingestion.upload_file(file).await.unwrap().asset.id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[cfg_attr(windows, ignore = "Android hands photos over as file descriptors")]
async fn media_store_buckets_back_up_with_dedupe_edits_removals_and_free_up_space() {
    let _lock = HOST_LOCK.lock();
    let phone = phone();
    let (store, backup, data_dir) = (&phone.store, &phone.components.backup, &phone.data_dir);
    let first = store.add("cam", "IMG_0001.jpg", b"\xff\xd8 first photo");
    let second = store.add("cam", "IMG_0002.jpg", b"\xff\xd8 second photo");
    let already = store.add("cam", "IMG_0003.jpg", b"\xff\xd8 already in the vault");
    store.add("wa", "IMG-WA0001.jpg", b"\xff\xd8 whatsapp");

    let suggestions = backup.suggestions().await.unwrap();
    let summary: Vec<(Option<String>, Option<i64>, bool, bool)> = suggestions
        .iter()
        .map(|s| (s.bucket_id.clone(), s.count, s.recommended, s.is_new))
        .collect();
    assert_eq!(
        summary,
        vec![
            (Some("cam".to_owned()), Some(3), true, false),
            (Some("wa".to_owned()), Some(1), false, false),
        ]
    );
    assert_eq!(suggestions[0].bucket_kind.map(|kind| kind.as_str()), Some("camera"));
    assert_eq!(suggestions[1].bucket_kind.map(|kind| kind.as_str()), Some("messaging"));
    assert_eq!(
        suggestions[0].size_bytes,
        Some(
            (b"\xff\xd8 first photo".len() + b"\xff\xd8 second photo".len() + b"\xff\xd8 already in the vault".len())
                as i64
        )
    );

    // The same bytes already uploaded from elsewhere: linked, never uploaded twice.
    let existing = upload(
        &phone.components,
        phone._dir.path(),
        "dup.jpg",
        b"\xff\xd8 already in the vault",
    )
    .await;

    let source = backup.add_media_source("cam", None, None, None).await.unwrap();
    assert_eq!(source.kind.as_str(), "media_store");
    assert_eq!(source.bucket_id.as_deref(), Some("cam"));
    assert_eq!(source.label, "Camera");
    assert_eq!(source.path, "media_store:cam");
    assert_eq!(source.bucket_kind.map(|kind| kind.as_str()), Some("camera"));
    let duplicate = backup.add_media_source("cam", None, None, None).await.unwrap_err();
    assert_eq!(duplicate.details.get("reason"), Some(&Value::from("duplicate")));
    let missing = backup.add_media_source("nope", None, None, None).await.unwrap_err();
    assert_eq!(missing.details.get("reason"), Some(&Value::from("not_found")));

    let summary = backup.scan_source(&source.id, None, false, false).await.unwrap();
    assert_eq!(summary.queued, 3);
    assert!(summary.full);
    assert_eq!(backup.upload_pending(100).await.unwrap(), 3);
    // Preparing files reports nothing by itself: the worker reports real upload progress.
    assert!(
        !phone
            .notifier
            .events
            .lock()
            .iter()
            .any(|event| event.starts_with("transfer_"))
    );

    let rows = files(data_dir);
    let states: HashMap<String, String> = rows.iter().map(|(key, row)| (key.clone(), row.0.clone())).collect();
    let expected: HashMap<String, String> = [first, second, already]
        .iter()
        .map(|id| (id.to_string(), "done".to_owned()))
        .collect();
    assert_eq!(states, expected);
    assert_eq!(rows[&already.to_string()].1.as_deref(), Some(existing.as_str()));
    assert_eq!(asset_count(data_dir), 3);

    let connection = sql(data_dir);
    let folder_names: Vec<String> = connection
        .prepare("SELECT name FROM folders")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(!folder_names.iter().any(|name| name == "Del teléfono"));
    let photo_id = rows[&first.to_string()].1.clone().unwrap();
    let (origin, placement, folder_id, taken_at): (String, String, String, Option<String>) = connection
        .query_row(
            "SELECT origin, placement, folder_id, taken_at FROM assets WHERE id = ?1",
            [&photo_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!((origin.as_str(), placement.as_str()), ("device", "auto"));
    let (month, parent): (String, String) = connection
        .query_row(
            "SELECT name, parent_id FROM folders WHERE id = ?1",
            [&folder_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(month.starts_with("2024-03 "), "{month}");
    let year: String = connection
        .query_row("SELECT name FROM folders WHERE id = ?1", [&parent], |row| row.get(0))
        .unwrap();
    assert_eq!(year, "2024");
    assert!(taken_at.unwrap().starts_with("2024-03-05 10:11:12"));
    let linked: Vec<(String, String, Option<String>)> = connection
        .prepare("SELECT kind, label, bucket_kind FROM asset_sources WHERE asset_id = ?1 AND kind = 'phone_folder'")
        .unwrap()
        .query_map([&existing], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        linked,
        vec![(
            "phone_folder".to_owned(),
            "Camera".to_owned(),
            Some("camera".to_owned())
        )]
    );
    #[cfg(target_os = "linux")]
    for descriptor in store.opened.lock().iter() {
        // Every adopted descriptor is closed (its number may since be reused, e.g. by SQLite).
        if let Ok(target) = std::fs::read_link(format!("/proc/self/fd/{descriptor}")) {
            assert!(!target.starts_with(&store.root), "descriptor {descriptor} still open");
        }
    }

    // Incremental: an in-place edit (new generation, new bytes) becomes one item, the old one in the trash.
    store.edit(second, b"\xff\xd8 second photo, edited");
    let previous_second = rows[&second.to_string()].1.clone().unwrap();
    let summary = backup.scan_source(&source.id, None, false, false).await.unwrap();
    assert_eq!((summary.queued, summary.full), (1, false));
    assert_eq!(backup.upload_pending(100).await.unwrap(), 1);
    let rows = files(data_dir);
    let new_second = rows[&second.to_string()].1.clone().unwrap();
    assert!(new_second != previous_second && new_second != existing);
    let (deleted_at, replaced_by): (Option<String>, Option<String>) = connection
        .query_row(
            "SELECT deleted_at, replaced_by FROM assets WHERE id = ?1",
            [&previous_second],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(deleted_at.is_some());
    assert_eq!(replaced_by.as_deref(), Some(new_second.as_str()));

    // Removals are only seen by the full reconcile (the generation diff reports no deletions).
    store.remove(first);
    let summary = backup.scan_source(&source.id, None, false, true).await.unwrap();
    assert_eq!((summary.queued, summary.removed), (0, 1));
    let mut keys: Vec<String> = files(data_dir).into_keys().collect();
    keys.sort();
    let mut expected_keys = vec![second.to_string(), already.to_string()];
    expected_keys.sort();
    assert_eq!(keys, expected_keys);

    // Free up space: only originals with a confirmed remote copy whose sha256 matches the phone file.
    assert!(backup.free_up_space_preview(None).await.unwrap().items.is_empty());
    connection
        .execute(
            "UPDATE blob_refs SET backend = 'telegram' WHERE asset_id = ?1",
            [&new_second],
        )
        .unwrap();
    let preview = backup.free_up_space_preview(None).await.unwrap();
    assert_eq!(preview.items.len(), 1);
    assert_eq!(preview.items[0].asset_id, new_second);
    assert_eq!(preview.items[0].media_id, second.to_string());
    assert_eq!(
        preview.items[0].size_bytes,
        b"\xff\xd8 second photo, edited".len() as i64
    );
    assert_eq!(preview.total_bytes(), preview.items[0].size_bytes);
    store.remove(second); // the system delete request removed it
    // `already` has no verified remote copy.
    assert_eq!(
        backup
            .free_up_space_confirm(&[second.to_string(), already.to_string()])
            .await
            .unwrap(),
        1
    );
    assert_eq!(files(data_dir)[&second.to_string()].0, "freed");
    let summary = backup.scan_source(&source.id, None, false, true).await.unwrap();
    assert_eq!(
        (summary.queued, summary.removed),
        (0, 0),
        "freed rows survive the vanished check"
    );
    let kept: i64 = connection
        .query_row(
            "SELECT count(*) FROM assets WHERE id = ?1 AND deleted_at IS NULL",
            [&new_second],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(kept, 1, "the asset stays");

    let media = backup.media_summary().await.unwrap();
    assert!(media.location_access && !media.partial_access);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[cfg_attr(windows, ignore = "Android hands photos over as file descriptors")]
async fn trashed_photo_seen_again_is_not_duplicated_nor_restored() {
    let _lock = HOST_LOCK.lock();
    let phone = phone();
    let (store, backup, data_dir) = (&phone.store, &phone.components.backup, &phone.data_dir);
    let trashed = upload(&phone.components, phone._dir.path(), "t.jpg", b"\xff\xd8 trashed").await;
    phone.components.files.delete_asset(&trashed).await.unwrap();
    let media_id = store.add("cam", "IMG_T.jpg", b"\xff\xd8 trashed");
    let source = backup.add_media_source("cam", None, None, None).await.unwrap();
    backup.scan_source(&source.id, None, false, false).await.unwrap();
    assert_eq!(backup.upload_pending(100).await.unwrap(), 1);
    assert_eq!(
        files(data_dir)[&media_id.to_string()].1.as_deref(),
        Some(trashed.as_str())
    );
    assert_eq!(asset_count(data_dir), 1);
    let deleted_at: Option<String> = sql(data_dir)
        .query_row("SELECT deleted_at FROM assets WHERE id = ?1", [&trashed], |row| {
            row.get(0)
        })
        .unwrap();
    assert!(deleted_at.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn camera_auto_since_and_videos() {
    let _lock = HOST_LOCK.lock();
    let phone = phone();
    let (store, backup, data_dir) = (&phone.store, &phone.components.backup, &phone.data_dir);
    store.add("cam", "IMG_1.jpg", b"\xff\xd8 cam");
    store.add_with(
        "cam",
        "VID_1.mp4",
        b"\x00\x00\x00\x18ftypmp42 clip",
        "video/mp4",
        TAKEN_MS,
    );
    let old = store.add_with("wa", "IMG-WA-old.jpg", b"\xff\xd8 old", "image/jpeg", 1_600_000_000_000);
    let new = store.add_with("wa", "IMG-WA-new.jpg", b"\xff\xd8 new", "image/jpeg", 1_800_000_000_000);

    let policy = backup
        .update_policy(UpdatePolicyOptions {
            include_videos: Some(false),
            ..UpdatePolicyOptions::default()
        })
        .await
        .unwrap();
    assert!(!policy.include_videos);
    let wa = backup
        .add_media_source("wa", None, Some(1_700_000_000_000), None)
        .await
        .unwrap();
    assert_eq!(wa.since_ms, Some(1_700_000_000_000));
    backup.scan_source(&wa.id, None, false, false).await.unwrap();

    let listed: HashMap<String, (bool, Option<String>)> = backup
        .list_sources()
        .await
        .unwrap()
        .into_iter()
        .filter_map(|source| {
            let kind = source.bucket_kind.map(|kind| kind.as_str().to_owned());
            source.bucket_id.map(|bucket| (bucket, (source.enabled, kind)))
        })
        .collect();
    let mut buckets: Vec<&String> = listed.keys().collect();
    buckets.sort();
    assert_eq!(buckets, vec!["cam", "wa"], "the camera bucket was added by camera_auto");
    assert_eq!(listed["cam"], (true, Some("camera".to_owned())));
    let rows = files(data_dir);
    assert_eq!(
        (rows[&old.to_string()].0.as_str(), rows[&old.to_string()].2.as_deref()),
        ("skipped", Some("before_since"))
    );
    assert_eq!(rows[&new.to_string()].0, "pending");
    assert_eq!(
        rows.values().filter(|row| row.0 == "skipped").count(),
        2,
        "old WhatsApp + the video"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn media_sources_need_a_media_library() {
    let _lock = HOST_LOCK.lock();
    install_android_host(None);
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_for(&dir.path().join("data"), false);
    run_migrations(&settings).unwrap();
    let components = get_storage_pipeline(&settings).unwrap();
    let rejected = components
        .backup
        .add_media_source("cam", None, None, None)
        .await
        .unwrap_err();
    assert_eq!(rejected.code, "backup_source_invalid");
    assert_eq!(
        rejected.details.get("reason"),
        Some(&Value::from("media_store_unavailable"))
    );
    assert!(
        components
            .backup
            .free_up_space_preview(None)
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(
        components
            .backup
            .free_up_space_confirm(&["1".to_owned()])
            .await
            .unwrap(),
        0
    );
}
