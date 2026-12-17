use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use chrono::{DateTime, Utc};
use parking_lot::Mutex;

use bento_domain::assets::{AssetKind, ProcessingState};
use bento_domain::errors::DomainError;
use bento_domain::takeout_import::{CONFLICT, REASON_INVALID_STATE};
use bento_ports::takeout::{
    REASON_ENTRY_NOT_FOUND, REASON_IO, TakeoutEntry, TakeoutSourceKind, takeout_entry_error, takeout_source_error,
};

use super::*;
use crate::media::test_support::make_asset;
use crate::upload::UploadAssetResult;
use crate::vault::tests_support::MemoryJobs;

const ROOT: &str = "Takeout/Google Fotos";

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn sidecar(title: &str, seconds: i64, location: Option<(f64, f64)>, favorited: bool, trashed: bool) -> Vec<u8> {
    let (lat, lon) = location.unwrap_or((0.0, 0.0));
    serde_json::json!({
        "title": title,
        "photoTakenTime": {"timestamp": seconds.to_string()},
        "geoData": {"latitude": lat, "longitude": lon},
        "favorited": favorited,
        "trashed": trashed,
    })
    .to_string()
    .into_bytes()
}

/// In-memory Takeout sources: `files[source]` maps entry paths to bytes. `missing` makes every source unreadable.
#[derive(Default)]
struct FakeArchive {
    files: Vec<BTreeMap<String, Vec<u8>>>,
    missing: AtomicBool,
    /// Opens `content://` documents (Android).
    documents: AtomicBool,
    /// Writing the extracted file fails: the disk is full.
    disk_full: AtomicBool,
    /// Reading entries fails (`io`), like an unplugged disk before the source looks gone.
    io_errors: AtomicBool,
    /// `inspect` (planning, resume) and `extract` calls.
    inspects: AtomicUsize,
    extracts: AtomicUsize,
    releases: AtomicUsize,
}

impl FakeArchive {
    fn check(&self, sources: &[TakeoutSourceRef], index: usize) -> Result<(), DomainError> {
        if self.missing.load(Ordering::SeqCst) || index >= sources.len() {
            return Err(takeout_source_error(index, REASON_NOT_FOUND, "Missing"));
        }
        Ok(())
    }
}

impl TakeoutArchivePort for FakeArchive {
    fn opens_documents(&self) -> bool {
        self.documents.load(Ordering::SeqCst)
    }

    fn inspect(&self, sources: &[TakeoutSourceRef]) -> Result<Vec<TakeoutSourceInfo>, DomainError> {
        self.inspects.fetch_add(1, Ordering::SeqCst);
        let missing = self.missing.load(Ordering::SeqCst);
        Ok(sources
            .iter()
            .enumerate()
            .map(|(index, _)| TakeoutSourceInfo {
                kind: TakeoutSourceKind::Zip,
                entries: self.files.get(index).map_or(0, |files| files.len() as u64),
                total_bytes: 0,
                refused_entries: 0,
                readable: !missing,
                problem: missing.then(|| REASON_NOT_FOUND.to_string()),
            })
            .collect())
    }

    fn list(&self, sources: &[TakeoutSourceRef]) -> Result<Vec<TakeoutEntry>, DomainError> {
        let mut entries = Vec::new();
        for index in 0..sources.len() {
            self.check(sources, index)?;
            for (path, bytes) in &self.files[index] {
                entries.push(TakeoutEntry {
                    source_index: index,
                    path: path.clone(),
                    size_bytes: bytes.len() as u64,
                });
            }
        }
        Ok(entries)
    }

    fn read_small(
        &self,
        sources: &[TakeoutSourceRef],
        source_index: usize,
        path: &str,
        _max_bytes: u64,
    ) -> Result<Vec<u8>, DomainError> {
        self.check(sources, source_index)?;
        self.files[source_index]
            .get(path)
            .cloned()
            .ok_or_else(|| takeout_entry_error(source_index, path, REASON_ENTRY_NOT_FOUND, "Missing entry"))
    }

    fn extract(
        &self,
        sources: &[TakeoutSourceRef],
        source_index: usize,
        path: &str,
        dest: &Path,
        cancel: &AtomicBool,
    ) -> Result<u64, DomainError> {
        self.check(sources, source_index)?;
        self.extracts.fetch_add(1, Ordering::SeqCst);
        if self.disk_full.load(Ordering::SeqCst) {
            let mut error = DomainError::storage_unavailable("filesystem");
            error.details.insert("reason".into(), "storage_full".into());
            return Err(error);
        }
        let bytes = self.files[source_index]
            .get(path)
            .ok_or_else(|| takeout_entry_error(source_index, path, REASON_ENTRY_NOT_FOUND, "Missing entry"))?;
        if bytes == b"broken" {
            return Err(takeout_entry_error(source_index, path, "size_mismatch", "Truncated"));
        }
        if self.io_errors.load(Ordering::SeqCst) {
            return Err(takeout_entry_error(source_index, path, REASON_IO, "Unreadable"));
        }
        if bytes == b"slow" {
            std::fs::write(dest, b"partial").unwrap();
            while !cancel.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            return Err(takeout_entry_error(source_index, path, "cancelled", "Cancelled"));
        }
        std::fs::write(dest, bytes).unwrap();
        Ok(bytes.len() as u64)
    }

    fn release(&self) {
        self.releases.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct MemoryRepo {
    imports: Mutex<BTreeMap<String, TakeoutImport>>,
    items: Mutex<BTreeMap<String, Vec<TakeoutImportItem>>>,
}

#[async_trait]
impl TakeoutImportRepositoryPort for MemoryRepo {
    async fn create(&self, import: &TakeoutImport, items: &[TakeoutImportItem]) -> Result<(), DomainError> {
        self.imports.lock().insert(import.id.clone(), import.clone());
        self.items.lock().insert(import.id.clone(), items.to_vec());
        Ok(())
    }

    async fn store_plan(&self, import: &TakeoutImport, items: &[TakeoutImportItem]) -> Result<bool, DomainError> {
        let mut imports = self.imports.lock();
        match imports.get_mut(&import.id) {
            Some(stored) if stored.status == TakeoutImportStatus::Planning => {
                let (albums, current) = (stored.albums.clone(), stored.current.clone());
                *stored = TakeoutImport {
                    albums,
                    current,
                    ..import.clone()
                };
                self.items.lock().insert(import.id.clone(), items.to_vec());
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    async fn retry_failed(&self, import_id: &str, at: DateTime<Utc>) -> Result<u64, DomainError> {
        let mut reset = 0;
        for item in self.items.lock().get_mut(import_id).into_iter().flatten() {
            if item.status == TakeoutItemStatus::Failed {
                item.status = TakeoutItemStatus::Pending;
                item.error = None;
                item.attempts = 0;
                reset += 1;
            }
        }
        if let Some(import) = self.imports.lock().get_mut(import_id) {
            import.counters.failed -= reset;
            import.updated_at = at;
        }
        Ok(reset)
    }

    async fn delete(&self, import_id: &str) -> Result<(), DomainError> {
        self.imports.lock().remove(import_id);
        self.items.lock().remove(import_id);
        Ok(())
    }

    async fn get(&self, import_id: &str) -> Result<Option<TakeoutImport>, DomainError> {
        Ok(self.imports.lock().get(import_id).cloned())
    }

    async fn list(&self, limit: usize) -> Result<Vec<TakeoutImport>, DomainError> {
        let mut all: Vec<TakeoutImport> = self.imports.lock().values().cloned().collect();
        all.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        all.truncate(limit);
        Ok(all)
    }

    async fn with_status(&self, statuses: &[TakeoutImportStatus]) -> Result<Vec<TakeoutImport>, DomainError> {
        Ok(self
            .list(usize::MAX)
            .await?
            .into_iter()
            .filter(|import| statuses.contains(&import.status))
            .collect())
    }

    async fn set_status(
        &self,
        import_id: &str,
        from: &[TakeoutImportStatus],
        to: TakeoutImportStatus,
        reason: Option<&str>,
        finished_at: Option<DateTime<Utc>>,
        at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let mut imports = self.imports.lock();
        let Some(import) = imports
            .get_mut(import_id)
            .filter(|import| from.contains(&import.status))
        else {
            return Ok(false);
        };
        import.status = to;
        import.reason = reason.map(str::to_string);
        import.finished_at = finished_at;
        import.updated_at = at;
        if to != TakeoutImportStatus::Importing {
            import.current = None;
        }
        Ok(true)
    }

    async fn set_albums(
        &self,
        import_id: &str,
        albums: &BTreeMap<String, String>,
        _at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        if let Some(import) = self.imports.lock().get_mut(import_id) {
            import.albums = albums.clone();
        }
        Ok(())
    }

    async fn open_items(&self, import_id: &str, limit: usize) -> Result<Vec<TakeoutImportItem>, DomainError> {
        Ok(self
            .items
            .lock()
            .get(import_id)
            .map(|items| {
                items
                    .iter()
                    .filter(|item| item.status.is_open())
                    .take(limit)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn record_item(
        &self,
        import_id: &str,
        item: &TakeoutImportItem,
        current: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let mut items = self.items.lock();
        let stored = items
            .get_mut(import_id)
            .and_then(|items| items.iter_mut().find(|stored| stored.idx == item.idx))
            .unwrap();
        let was_open = stored.status.is_open();
        *stored = item.clone();
        let mut imports = self.imports.lock();
        let import = imports.get_mut(import_id).unwrap();
        if was_open {
            import.counters.count(item.status);
        }
        if import.status == TakeoutImportStatus::Importing {
            import.current = current.map(str::to_string);
        }
        import.updated_at = at;
        Ok(())
    }

    async fn errors(&self, import_id: &str, limit: usize) -> Result<Vec<TakeoutItemError>, DomainError> {
        Ok(self.items.lock()[import_id]
            .iter()
            .filter(|item| item.status == TakeoutItemStatus::Failed)
            .take(limit)
            .map(|item| TakeoutItemError {
                path: item.rel_path.clone(),
                error: item.error.clone().unwrap_or_default(),
            })
            .collect())
    }
}

/// Dedup by content, like the real upload (sha256); `trashed` holds content whose asset is in the trash.
#[derive(Default)]
struct FakeIngestion {
    by_content: Mutex<HashMap<Vec<u8>, Asset>>,
    uploads: Mutex<Vec<UploadedAssetFile>>,
}

impl FakeIngestion {
    fn seed(&self, content: &[u8], id: &str, deleted: bool) {
        let mut asset = make_asset(id, AssetKind::Image, ProcessingState::BlobStored);
        if deleted {
            asset.deleted_at = Some(asset.created_at);
        }
        self.by_content.lock().insert(content.to_vec(), asset);
    }
}

#[async_trait]
impl IngestionPort for FakeIngestion {
    async fn upload_file(&self, file: UploadedAssetFile) -> Result<UploadAssetResult, DomainError> {
        let content = std::fs::read(&file.source_path).unwrap();
        self.uploads.lock().push(file.clone());
        let mut by_content = self.by_content.lock();
        if let Some(asset) = by_content.get(&content) {
            return Ok(UploadAssetResult {
                asset: asset.clone(),
                blob_ref: None,
                duplicate: true,
            });
        }
        let asset = make_asset(
            &format!("asset_{}", by_content.len() + 1),
            AssetKind::Image,
            ProcessingState::BlobStored,
        );
        by_content.insert(content, asset.clone());
        Ok(UploadAssetResult {
            asset,
            blob_ref: None,
            duplicate: false,
        })
    }
}

#[derive(Default)]
struct FakeLibrary {
    favorites: Mutex<BTreeSet<String>>,
    /// Album id → (title, members).
    albums: Mutex<BTreeMap<String, (String, BTreeSet<String>)>>,
}

impl FakeLibrary {
    fn album(&self, title: &str) -> Vec<(String, BTreeSet<String>)> {
        self.albums
            .lock()
            .iter()
            .filter(|(_, (album_title, _))| album_title == title)
            .map(|(id, (_, members))| (id.clone(), members.clone()))
            .collect()
    }
}

#[async_trait]
impl TakeoutLibraryPort for FakeLibrary {
    async fn set_favorite(&self, asset_id: &str) -> Result<(), DomainError> {
        self.favorites.lock().insert(asset_id.to_string());
        Ok(())
    }

    async fn create_album(&self, title: &str) -> Result<String, DomainError> {
        let mut albums = self.albums.lock();
        let id = format!("album_{}", albums.len() + 1);
        albums.insert(id.clone(), (title.to_string(), BTreeSet::new()));
        Ok(id)
    }

    async fn add_to_album(&self, album_id: &str, asset_ids: &[String]) -> Result<(), DomainError> {
        match self.albums.lock().get_mut(album_id) {
            Some((_, members)) => {
                members.extend(asset_ids.iter().cloned());
                Ok(())
            }
            None => Err(DomainError::album_not_found(album_id)),
        }
    }
}

struct WaitingJobs(Arc<MemoryJobs>);

#[async_trait]
impl BackupJobsPort for WaitingJobs {
    async fn has_waiting(&self, type_: JobType, _source_id: Option<&str>) -> Result<bool, DomainError> {
        Ok(self
            .0
            .jobs()
            .iter()
            .any(|job| job.type_ == type_ && job.status == bento_domain::jobs::JobStatus::Queued))
    }

    async fn has_running(&self, type_: JobType) -> Result<bool, DomainError> {
        Ok(self
            .0
            .jobs()
            .iter()
            .any(|job| job.type_ == type_ && job.status == bento_domain::jobs::JobStatus::Running))
    }

    async fn has_parked_retry(&self, _source_id: &str) -> Result<bool, DomainError> {
        Ok(false)
    }

    async fn scanning_source_ids(&self) -> Result<HashSet<String>, DomainError> {
        Ok(HashSet::new())
    }
}

struct Clock;

impl ClockPort for Clock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

struct Harness {
    dir: tempfile::TempDir,
    archive: Arc<FakeArchive>,
    repo: Arc<MemoryRepo>,
    ingestion: Arc<FakeIngestion>,
    library: Arc<FakeLibrary>,
    jobs: Arc<MemoryJobs>,
    service: TakeoutImportService,
}

impl Harness {
    fn new(files: Vec<BTreeMap<String, Vec<u8>>>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("data")).unwrap();
        for index in 0..files.len() {
            std::fs::write(dir.path().join(format!("takeout-{index}.zip")), b"zip").unwrap();
        }
        let archive = Arc::new(FakeArchive {
            files,
            ..FakeArchive::default()
        });
        let repo = Arc::new(MemoryRepo::default());
        let ingestion = Arc::new(FakeIngestion::default());
        let library = Arc::new(FakeLibrary::default());
        let jobs = Arc::new(MemoryJobs::default());
        let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let service = TakeoutImportService::new(
            archive.clone(),
            repo.clone(),
            ingestion.clone(),
            library.clone(),
            jobs.clone(),
            Arc::new(WaitingJobs(jobs.clone())),
            Arc::new(Clock),
            dir.path().join("data"),
            dir.path().join("data").join("cache").join("takeout"),
            Arc::new(move || format!("tki_{}", counter.fetch_add(1, Ordering::SeqCst) + 1)),
        )
        .with_batch_size(2);
        Self {
            dir,
            archive,
            repo,
            ingestion,
            library,
            jobs,
            service,
        }
    }

    fn paths(&self) -> Vec<String> {
        (0..self.archive.files.len())
            .map(|index| path_text(&self.dir.path().join(format!("takeout-{index}.zip"))))
            .collect()
    }

    /// Starts an import of every zip and plans it, like the first job would.
    async fn start(&self) -> String {
        let view = self.service.start(&self.paths()).await.unwrap();
        assert_eq!(view.import.status, TakeoutImportStatus::Planning);
        let id = view.import.id;
        let import = self.repo.get(&id).await.unwrap().unwrap();
        self.service.plan_import(&import).await.unwrap();
        id
    }

    async fn run_all(&self, id: &str) {
        for _ in 0..50 {
            if !self.service.run_batch(id).await.unwrap() {
                return;
            }
        }
        panic!("the import never ended");
    }

    fn uploads_by_name(&self) -> HashMap<String, UploadedAssetFile> {
        self.ingestion
            .uploads
            .lock()
            .iter()
            .map(|file| (file.original_filename.clone(), file.clone()))
            .collect()
    }
}

/// Two zips: the year folder and an album (one file in both), a favorite, a trashed file, a cut sidecar name, a
/// media without sidecar, an unreadable entry.
fn library_zips() -> Vec<BTreeMap<String, Vec<u8>>> {
    let year = format!("{ROOT}/Photos from 2019");
    let album = format!("{ROOT}/Cartagena 2019");
    let long = "PXL_20190704_222222123.MP.jpg";
    let first = BTreeMap::from([
        (format!("{year}/IMG_1.jpg"), b"one".to_vec()),
        (
            format!("{year}/IMG_1.jpg.supplemental-metadata.json"),
            sidecar("IMG_1.jpg", 1_562_235_072, Some((10.4, -75.5)), true, false),
        ),
        (format!("{year}/{long}"), b"long".to_vec()),
        (
            // Cut to 51 characters, like Takeout does.
            format!("{year}/PXL_20190704_222222123.MP.jpg.supplemental-met.json"),
            sidecar(long, 1_562_278_942, None, false, false),
        ),
        (format!("{year}/no_sidecar.jpg"), b"plain".to_vec()),
        (format!("{year}/broken.jpg"), b"broken".to_vec()),
        (format!("{year}/trashed.jpg"), b"trash".to_vec()),
        (
            format!("{year}/trashed.jpg.supplemental-metadata.json"),
            sidecar("trashed.jpg", 1_562_235_000, None, false, true),
        ),
    ]);
    let second = BTreeMap::from([
        (format!("{album}/metadata.json"), br#"{"title": "Cartagena"}"#.to_vec()),
        (format!("{album}/IMG_1.jpg"), b"one".to_vec()),
        (
            format!("{album}/IMG_1.jpg.supplemental-metadata.json"),
            sidecar("IMG_1.jpg", 1_562_235_072, Some((10.4, -75.5)), true, false),
        ),
        (format!("{album}/IMG_2.jpg"), b"two".to_vec()),
        (
            format!("{album}/IMG_2.jpg.supplemental-me.json"),
            sidecar("IMG_2.jpg", 1_562_300_000, None, false, false),
        ),
    ]);
    vec![first, second]
}

#[tokio::test]
async fn preview_counts_the_library_without_importing() {
    let h = Harness::new(library_zips());
    let result = h.service.preview(&h.paths()).await.unwrap();
    assert_eq!(result.sources.len(), 2);
    assert_eq!(result.sources[0].kind, "zip");
    // IMG_1 (year + album merged), the long name, no_sidecar, broken, IMG_2; trashed.jpg left out.
    assert_eq!(result.preview.photos, 5);
    assert_eq!(result.preview.skipped_trash, 1);
    assert_eq!(result.preview.favorites, 1);
    assert_eq!(result.preview.albums.len(), 1);
    assert_eq!(result.preview.albums[0].title, "Cartagena");
    assert_eq!(result.preview.albums[0].items, 2);
    assert!(h.ingestion.uploads.lock().is_empty());
    assert!(h.repo.imports.lock().is_empty());
}

#[tokio::test]
async fn an_import_ingests_every_item_with_sidecar_metadata_favorites_and_albums() {
    let h = Harness::new(library_zips());
    // Already in Bento: counted as a duplicate, still added to its album.
    h.ingestion.seed(b"two", "asset_existing", false);
    let id = h.start().await;
    let view = h.service.get(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::Importing);
    assert_eq!(view.import.total, 6);
    assert_eq!(view.import.counters.skipped, 1);
    assert_eq!(h.jobs.enqueued().len(), 1);
    assert_eq!(h.jobs.enqueued()[0].0, JobType::TakeoutImport);
    assert_eq!(h.jobs.enqueued()[0].1["import_id"], id.as_str());

    h.run_all(&id).await;

    let view = h.service.get(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::Done);
    assert!(view.import.finished_at.is_some() && view.import.current.is_none());
    assert_eq!(
        view.import.counters,
        TakeoutCounters {
            imported: 3,
            duplicates: 1,
            failed: 1,
            skipped: 1
        }
    );
    assert_eq!(view.import.counters.settled(), view.import.total);
    assert_eq!(view.errors.len(), 1);
    assert_eq!(view.errors[0].path, "Photos from 2019/broken.jpg");
    assert_eq!(view.errors[0].error, "content_unreadable");
    assert_eq!(view.available, vec![true, true]);

    let uploads = h.uploads_by_name();
    let first = &uploads["IMG_1.jpg"];
    assert_eq!(first.sidecar_taken_ms, Some(1_562_235_072_000));
    assert_eq!(first.sidecar_gps, Some((10.4, -75.5)));
    assert_eq!(first.mode, Some(AssetMode::Photos));
    assert_eq!(first.placement, Some(Placement::Auto));
    assert_eq!(first.file_mtime, None);
    assert_eq!(first.source.as_ref().unwrap().kind, AssetSourceKind::Takeout);
    assert_eq!(uploads["IMG_2.jpg"].sidecar_taken_ms, Some(1_562_300_000_000));
    assert_eq!(uploads["no_sidecar.jpg"].sidecar_taken_ms, None);
    // Matched through the sidecar name Takeout cut to 51 characters.
    assert_eq!(
        uploads["PXL_20190704_222222123.MP.jpg"].sidecar_taken_ms,
        Some(1_562_278_942_000)
    );
    assert!(!uploads.contains_key("trashed.jpg"));
    // IMG_1 is in two folders but ingested once.
    assert_eq!(h.ingestion.uploads.lock().len(), 4);

    let img1 = h.repo.items.lock()[&id]
        .iter()
        .find(|item| item.file_name == "IMG_1.jpg")
        .and_then(|item| item.asset_id.clone())
        .unwrap();
    assert_eq!(*h.library.favorites.lock(), BTreeSet::from([img1.clone()]));
    let albums = h.library.album("Cartagena");
    assert_eq!(albums.len(), 1);
    assert_eq!(albums[0].1, BTreeSet::from([img1, "asset_existing".to_string()]));
    // Keyed by the album's folder, named after its title.
    assert_eq!(view.import.albums["Cartagena 2019"], albums[0].0);
    // No temporary file is left behind.
    let temp = h.dir.path().join("data").join("cache").join("takeout");
    assert_eq!(std::fs::read_dir(temp).map(|dir| dir.count()).unwrap_or(0), 0);
}

#[tokio::test]
async fn a_trashed_duplicate_is_skipped_and_a_deleted_album_is_made_again() {
    let h = Harness::new(library_zips());
    h.ingestion.seed(b"one", "asset_trashed", true);
    let id = h.start().await;
    // First batch (IMG_1 skipped, the long name imported) makes no album yet: IMG_1 was skipped.
    h.service.run_batch(&id).await.unwrap();
    assert!(h.library.album("Cartagena").is_empty());
    h.run_all(&id).await;
    let albums = h.library.album("Cartagena");
    assert_eq!(albums.len(), 1);
    assert!(!albums[0].1.contains("asset_trashed"));
    assert!(h.library.favorites.lock().is_empty());
    let view = h.service.get(&id).await.unwrap();
    assert_eq!(view.import.counters.skipped, 2);

    // The person deleted the album: a later item of the same import makes it again.
    let mut import = h.repo.get(&id).await.unwrap().unwrap();
    h.library.albums.lock().clear();
    h.service
        .add_to_album(
            &mut import,
            &TakeoutAlbumRef {
                key: "Cartagena 2019".into(),
                title: "Cartagena".into(),
            },
            "asset_9",
        )
        .await
        .unwrap();
    assert_eq!(
        h.library.album("Cartagena")[0].1,
        BTreeSet::from(["asset_9".to_string()])
    );
}

#[tokio::test]
async fn a_missing_source_stops_the_import_until_it_is_back() {
    let h = Harness::new(library_zips());
    let id = h.start().await;
    h.service.run_batch(&id).await.unwrap();
    h.archive.missing.store(true, Ordering::SeqCst);
    assert!(!h.service.run_batch(&id).await.unwrap());
    let view = h.service.get(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::SourceMissing);
    assert_eq!(view.import.counters.failed, 0);

    // Still missing: resume lands in source_missing again.
    let view = h.service.resume(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::SourceMissing);

    h.archive.missing.store(false, Ordering::SeqCst);
    let jobs_before = h.jobs.jobs().len();
    let view = h.service.resume(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::Importing);
    // The first job is still queued in this fake queue, so no second one.
    assert_eq!(h.jobs.jobs().len(), jobs_before);
    h.run_all(&id).await;
    let view = h.service.get(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::Done);
    assert_eq!(view.import.counters.imported, 4);
}

#[tokio::test]
async fn pause_resume_cancel_follow_the_transitions_and_one_import_runs_at_a_time() {
    let h = Harness::new(library_zips());
    let id = h.start().await;
    let error = h.service.start(&h.paths()).await.unwrap_err();
    assert_eq!(error.code, CONFLICT);
    assert_eq!(error.details["reason"], REASON_IMPORT_RUNNING);

    let view = h.service.pause(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::Paused);
    // A batch of a paused import does nothing.
    assert!(!h.service.run_batch(&id).await.unwrap());
    assert!(h.ingestion.uploads.lock().is_empty());
    let error = h.service.pause(&id).await.unwrap_err();
    assert_eq!(error.details["reason"], REASON_INVALID_STATE);

    // While paused another import may start; the paused one cannot resume until it ends.
    let other = h.start().await;
    assert_eq!(h.service.resume(&id).await.unwrap_err().code, CONFLICT);
    let view = h.service.cancel(&other).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::Cancelled);
    assert!(view.import.finished_at.is_some());
    assert_eq!(h.service.cancel(&other).await.unwrap_err().code, CONFLICT);

    assert_eq!(
        h.service.resume(&id).await.unwrap().import.status,
        TakeoutImportStatus::Importing
    );
    assert_eq!(h.service.get("tki_unknown").await.unwrap_err().code, "not_found");
    let listed = h.service.list().await.unwrap();
    assert_eq!(listed.len(), 2);
}

#[tokio::test]
async fn the_job_runs_the_importing_import_and_queues_the_next_batch() {
    let h = Harness::new(library_zips());
    let id = h.service.start(&h.paths()).await.unwrap().import.id;
    // Simulate the worker: the queued job is now running. Its first run plans the import.
    let mut first = h.jobs.jobs()[0].clone();
    first.status = bento_domain::jobs::JobStatus::Running;
    JobQueuePort::save(h.jobs.as_ref(), &first).await.unwrap();
    assert!(h.service.run_job().await.unwrap());
    assert_eq!(h.jobs.jobs().len(), 2);
    let view = h.service.get(&id).await.unwrap();
    assert_eq!(
        (view.import.status, view.import.total),
        (TakeoutImportStatus::Importing, 6)
    );
    assert_eq!(view.import.counters.settled(), 1);
    let mut second = h.jobs.jobs()[1].clone();
    second.status = bento_domain::jobs::JobStatus::Running;
    JobQueuePort::save(h.jobs.as_ref(), &second).await.unwrap();
    assert!(h.service.run_job().await.unwrap());
    assert_eq!(h.jobs.jobs().len(), 3);
    assert_eq!(h.service.get(&id).await.unwrap().import.counters.settled(), 3);
}

#[tokio::test]
async fn a_restart_queues_a_batch_for_an_import_left_importing() {
    let h = Harness::new(library_zips());
    let id = h.start().await;
    // The crash happened mid-item: the item is still `importing`, its job is gone.
    let item = h.repo.open_items(&id, 1).await.unwrap().remove(0);
    let mut taken = item.clone();
    taken.status = TakeoutItemStatus::Importing;
    h.repo
        .record_item(&id, &taken, Some(&item.rel_path), Utc::now())
        .await
        .unwrap();
    let mut job = h.jobs.jobs()[0].clone();
    job.status = bento_domain::jobs::JobStatus::Failed;
    JobQueuePort::save(h.jobs.as_ref(), &job).await.unwrap();
    let temp = h.dir.path().join("data").join("cache").join("takeout");
    std::fs::create_dir_all(&temp).unwrap();
    std::fs::write(temp.join("takeout-leftover"), b"x").unwrap();

    assert_eq!(h.service.resume_after_restart().await.unwrap(), 1);
    assert_eq!(h.service.resume_after_restart().await.unwrap(), 0);
    assert!(!temp.exists());
    h.run_all(&id).await;
    let view = h.service.get(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::Done);
    assert_eq!(view.import.counters.settled(), view.import.total);
}

#[tokio::test]
async fn paths_must_be_absolute_existing_takeouts_outside_the_data_dir() {
    let h = Harness::new(library_zips());
    let reason = |error: DomainError| error.details["reason"].as_str().unwrap().to_string();
    assert_eq!(
        reason(h.service.preview(&["relative.zip".into()]).await.unwrap_err()),
        "not_absolute"
    );
    let gone = path_text(&h.dir.path().join("gone.zip"));
    assert_eq!(reason(h.service.preview(&[gone]).await.unwrap_err()), "not_found");
    let inside = h.dir.path().join("data").join("copy.zip");
    std::fs::write(&inside, b"zip").unwrap();
    assert_eq!(
        reason(h.service.preview(&[path_text(&inside)]).await.unwrap_err()),
        REASON_INSIDE_DATA_DIR
    );
    assert_eq!(reason(h.service.preview(&[]).await.unwrap_err()), "invalid_paths");

    let other = Harness::new(vec![BTreeMap::from([("Documents/a.jpg".to_string(), b"a".to_vec())])]);
    assert_eq!(
        reason(other.service.preview(&other.paths()).await.unwrap_err()),
        REASON_NOT_A_TAKEOUT
    );
    // A start answers before reading the zips: the job's planning fails the import with the reason.
    let id = other.service.start(&other.paths()).await.unwrap().import.id;
    assert!(!other.service.run_job().await.unwrap());
    let failed = other.service.get(&id).await.unwrap().import;
    assert_eq!(failed.status, TakeoutImportStatus::Failed);
    assert_eq!(failed.reason.as_deref(), Some(REASON_NOT_A_TAKEOUT));
    assert!(failed.finished_at.is_some());
    other.archive.missing.store(true, Ordering::SeqCst);
    let id = other.service.start(&other.paths()).await.unwrap().import.id;
    other.service.run_job().await.unwrap();
    assert_eq!(
        other.service.get(&id).await.unwrap().import.reason.as_deref(),
        Some("not_found")
    );
    assert!(other.archive.releases.load(Ordering::SeqCst) > 0);
}

#[tokio::test]
async fn android_documents_are_sources_kept_as_their_uri() {
    let h = Harness::new(library_zips());
    let uris: Vec<String> = vec![
        "content://com.android.providers.downloads.documents/document/msf%3A31".into(),
        "content://com.android.externalstorage.documents/document/primary%3ADownload%2Ftakeout-2.zip".into(),
    ];
    let reason = |error: DomainError| error.details["reason"].as_str().unwrap().to_string();
    // Desktop and CLI: no document opener.
    assert_eq!(
        reason(h.service.preview(&uris).await.unwrap_err()),
        REASON_UNSUPPORTED_SOURCE
    );

    h.archive.documents.store(true, Ordering::SeqCst);
    for bad in [
        "content://",
        "content:///x",
        "content://auth",
        "content://auth/a b",
        "content://auth/a\nb",
    ] {
        assert_eq!(
            reason(h.service.preview(&[bad.to_string()]).await.unwrap_err()),
            "not_found",
            "{bad:?}"
        );
    }
    let mut repeated = uris.clone();
    repeated.push(uris[0].clone());
    let preview = h.service.preview(&repeated).await.unwrap();
    let shown: Vec<&str> = preview.sources.iter().map(|source| source.path.as_str()).collect();
    assert_eq!(shown, [uris[0].as_str(), uris[1].as_str()]);
    assert_eq!(preview.preview.photos, 5);

    let view = h.service.start(&uris).await.unwrap();
    assert_eq!(view.import.sources[0].path, uris[0]);
    assert_eq!(view.available, [true, true]);
    let id = view.import.id;
    // The plan of the preview is reused: the documents are not listed again.
    let inspects = h.archive.inspects.load(Ordering::SeqCst);
    h.service.run_job().await.unwrap();
    assert_eq!(h.archive.inspects.load(Ordering::SeqCst), inspects);
    h.service.run_batch(&id).await.unwrap();
    h.archive.missing.store(true, Ordering::SeqCst);
    h.service.run_batch(&id).await.unwrap();
    let view = h.service.get(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::SourceMissing);
    assert_eq!(view.available, [false, false]);
    h.archive.missing.store(false, Ordering::SeqCst);
    assert_eq!(
        h.service.resume(&id).await.unwrap().import.status,
        TakeoutImportStatus::Importing
    );
    h.run_all(&id).await;
    let view = h.service.get(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::Done);
    assert_eq!(view.import.counters.imported, 4);
}

fn item_named(h: &Harness, id: &str, name: &str) -> TakeoutImportItem {
    h.repo.items.lock()[id]
        .iter()
        .find(|item| item.file_name == name)
        .cloned()
        .unwrap()
}

#[tokio::test]
async fn a_full_disk_pauses_the_import_and_keeps_the_item_pending() {
    let h = Harness::new(library_zips());
    let id = h.start().await;
    h.archive.disk_full.store(true, Ordering::SeqCst);
    assert!(!h.service.run_batch(&id).await.unwrap());
    let view = h.service.get(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::Paused);
    assert_eq!(view.import.reason.as_deref(), Some(REASON_STORAGE_FULL));
    assert_eq!(view.import.counters.settled(), 1, "only the trashed file");
    // One file was tried, then the import stopped; the file spent no attempt.
    assert_eq!(h.archive.extracts.load(Ordering::SeqCst), 1);
    let first = h.repo.open_items(&id, 1).await.unwrap().remove(0);
    assert_eq!((first.status, first.attempts), (TakeoutItemStatus::Pending, 0));

    h.archive.disk_full.store(false, Ordering::SeqCst);
    let view = h.service.resume(&id).await.unwrap();
    assert_eq!(
        (view.import.status, view.import.reason),
        (TakeoutImportStatus::Importing, None)
    );
    h.run_all(&id).await;
    let view = h.service.get(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::Done);
    assert_eq!(view.import.counters.imported, 4);
}

#[test]
fn storage_errors_pause_and_other_errors_do_not() {
    let mut error = DomainError::storage_unavailable("filesystem");
    assert_eq!(storage_stop_reason(&error), Some(REASON_STORAGE_UNAVAILABLE));
    error.message = "database or disk is full".into();
    assert_eq!(storage_stop_reason(&error), Some(REASON_STORAGE_FULL));
    let unreadable = takeout_entry_error(0, "a.jpg", REASON_IO, "Unreadable");
    assert_eq!(storage_stop_reason(&unreadable), None);
}

#[tokio::test]
async fn read_errors_fail_items_while_the_source_is_there_and_retry_failed_brings_them_back() {
    let h = Harness::new(library_zips());
    let id = h.start().await;
    // Entries fail to read while the source is still there: the items fail (a bad entry).
    h.archive.io_errors.store(true, Ordering::SeqCst);
    assert!(h.service.run_batch(&id).await.unwrap());
    let view = h.service.get(&id).await.unwrap();
    assert_eq!(view.import.counters.failed, 2);
    assert_eq!(view.errors[0].error, "content_unreadable");

    h.archive.io_errors.store(false, Ordering::SeqCst);
    h.run_all(&id).await;
    let view = h.service.get(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::Done);
    assert_eq!(view.import.counters.failed, 3, "two read errors and the broken entry");

    let view = h.service.retry_failed(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::Importing);
    assert!(view.import.finished_at.is_none());
    assert_eq!(view.import.counters.failed, 0);
    h.run_all(&id).await;
    let view = h.service.get(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::Done);
    assert_eq!(view.import.counters.failed, 1, "the broken entry fails again");
    assert_eq!(view.import.counters.settled(), view.import.total);

    let cancelled = h.start_other_and_cancel().await;
    let error = h.service.retry_failed(&cancelled).await.unwrap_err();
    assert_eq!(error.details["reason"], REASON_INVALID_STATE);
}

impl Harness {
    async fn start_other_and_cancel(&self) -> String {
        let id = self.service.start(&self.paths()).await.unwrap().import.id;
        self.service.cancel(&id).await.unwrap();
        id
    }
}

#[tokio::test]
async fn a_read_error_on_an_unplugged_source_stops_as_source_missing() {
    struct GoneAfterRead(FakeArchive);
    impl TakeoutArchivePort for GoneAfterRead {
        fn inspect(&self, sources: &[TakeoutSourceRef]) -> Result<Vec<TakeoutSourceInfo>, DomainError> {
            self.0.inspect(sources)
        }
        fn list(&self, sources: &[TakeoutSourceRef]) -> Result<Vec<TakeoutEntry>, DomainError> {
            self.0.list(sources)
        }
        fn read_small(
            &self,
            sources: &[TakeoutSourceRef],
            source_index: usize,
            path: &str,
            max_bytes: u64,
        ) -> Result<Vec<u8>, DomainError> {
            self.0.read_small(sources, source_index, path, max_bytes)
        }
        fn extract(
            &self,
            _sources: &[TakeoutSourceRef],
            source_index: usize,
            path: &str,
            _dest: &Path,
            _cancel: &AtomicBool,
        ) -> Result<u64, DomainError> {
            Err(takeout_entry_error(source_index, path, REASON_IO, "Input/output error"))
        }
        fn check_source(&self, _sources: &[TakeoutSourceRef], source_index: usize) -> Result<(), DomainError> {
            Err(takeout_source_error(source_index, REASON_NOT_FOUND, "Gone"))
        }
    }
    let h = Harness::new(library_zips());
    let archive = Arc::new(GoneAfterRead(FakeArchive {
        files: library_zips(),
        ..FakeArchive::default()
    }));
    let service = h.service_with(archive);
    let id = service.start(&h.paths()).await.unwrap().import.id;
    let import = h.repo.get(&id).await.unwrap().unwrap();
    service.plan_import(&import).await.unwrap();
    assert!(!service.run_batch(&id).await.unwrap());
    let view = service.get(&id).await.unwrap();
    assert_eq!(view.import.status, TakeoutImportStatus::SourceMissing);
    assert_eq!(view.import.counters.failed, 0);
    let first = h.repo.open_items(&id, 1).await.unwrap().remove(0);
    assert_eq!((first.status, first.attempts), (TakeoutItemStatus::Pending, 0));
}

impl Harness {
    fn service_with(&self, archive: Arc<dyn TakeoutArchivePort>) -> TakeoutImportService {
        TakeoutImportService::new(
            archive,
            self.repo.clone(),
            self.ingestion.clone(),
            self.library.clone(),
            self.jobs.clone(),
            Arc::new(WaitingJobs(self.jobs.clone())),
            Arc::new(Clock),
            self.dir.path().join("data"),
            self.dir.path().join("data").join("cache").join("takeout"),
            Arc::new(|| "tki_other".to_string()),
        )
        .with_batch_size(2)
    }
}

#[tokio::test]
async fn an_item_that_keeps_crashing_the_engine_fails_after_three_attempts() {
    let h = Harness::new(library_zips());
    let id = h.start().await;
    let mut crashed = h.repo.open_items(&id, 1).await.unwrap().remove(0);
    crashed.status = TakeoutItemStatus::Importing;
    crashed.attempts = TAKEOUT_MAX_ATTEMPTS;
    h.repo.record_item(&id, &crashed, None, Utc::now()).await.unwrap();
    h.service.run_batch(&id).await.unwrap();
    let stored = item_named(&h, &id, &crashed.file_name);
    assert_eq!(stored.status, TakeoutItemStatus::Failed);
    assert_eq!(stored.error.as_deref(), Some(ERROR_TOO_MANY_ATTEMPTS));
    // The next item was taken once.
    let second = h.repo.items.lock()[&id][1].clone();
    assert_eq!((second.status, second.attempts), (TakeoutItemStatus::Done, 1));
}

#[tokio::test]
async fn a_file_ingested_before_a_crash_counts_as_imported() {
    let h = Harness::new(library_zips());
    let id = h.start().await;
    // The engine stopped after ingesting no_sidecar.jpg (asset made) but before the item settled.
    h.ingestion.seed(b"plain", "asset_made_here", false);
    let mut crashed = item_named(&h, &id, "no_sidecar.jpg");
    crashed.status = TakeoutItemStatus::Importing;
    crashed.attempts = 1;
    crashed.asset_id = Some("asset_made_here".into());
    h.repo.record_item(&id, &crashed, None, Utc::now()).await.unwrap();
    h.run_all(&id).await;
    let view = h.service.get(&id).await.unwrap();
    assert_eq!(item_named(&h, &id, "no_sidecar.jpg").status, TakeoutItemStatus::Done);
    assert_eq!((view.import.counters.imported, view.import.counters.duplicates), (4, 0));
}

#[tokio::test]
async fn a_new_file_records_its_asset_before_it_settles() {
    let h = Harness::new(library_zips());
    let id = h.start().await;
    h.service.run_batch(&id).await.unwrap();
    let first = h.repo.items.lock()[&id][0].clone();
    assert_eq!(first.status, TakeoutItemStatus::Done);
    assert!(first.asset_id.is_some());
}

#[tokio::test]
async fn reading_an_import_whose_job_is_gone_queues_a_new_one() {
    let h = Harness::new(library_zips());
    let id = h.start().await;
    let mut job = h.jobs.jobs()[0].clone();
    job.status = bento_domain::jobs::JobStatus::Failed;
    JobQueuePort::save(h.jobs.as_ref(), &job).await.unwrap();
    h.service.get(&id).await.unwrap();
    assert_eq!(h.jobs.jobs().len(), 2);
    // A running job is enough.
    let mut job = h.jobs.jobs()[1].clone();
    job.status = bento_domain::jobs::JobStatus::Running;
    JobQueuePort::save(h.jobs.as_ref(), &job).await.unwrap();
    h.service.list().await.unwrap();
    assert_eq!(h.jobs.jobs().len(), 2);
}

#[tokio::test]
async fn the_job_keeps_going_while_any_import_imports() {
    let h = Harness::new(library_zips());
    let first = h.start().await;
    // A second import running at the same time (as a lost race would leave it).
    let mut other = h.repo.get(&first).await.unwrap().unwrap();
    other.id = "tki_second".into();
    other.status = TakeoutImportStatus::Planning;
    other.created_at += chrono::TimeDelta::seconds(1);
    h.repo.create(&other, &[]).await.unwrap();
    let second = other.id;
    let mut rounds = 0;
    while h.service.run_job().await.unwrap() {
        rounds += 1;
        assert!(rounds < 50);
    }
    for id in [first, second] {
        assert_eq!(
            h.service.get(&id).await.unwrap().import.status,
            TakeoutImportStatus::Done
        );
    }
    assert!(h.archive.releases.load(Ordering::SeqCst) > 0);
}

#[tokio::test]
async fn a_changed_zip_is_planned_again() {
    let h = Harness::new(library_zips());
    h.service.preview(&h.paths()).await.unwrap();
    let inspects = h.archive.inspects.load(Ordering::SeqCst);
    std::fs::write(h.dir.path().join("takeout-0.zip"), b"rewritten zip").unwrap();
    let id = h.service.start(&h.paths()).await.unwrap().import.id;
    h.service.run_job().await.unwrap();
    assert_eq!(h.archive.inspects.load(Ordering::SeqCst), inspects + 1);
    assert_eq!(
        h.service.get(&id).await.unwrap().import.status,
        TakeoutImportStatus::Importing
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_batch_stops_the_copy_and_removes_its_temporary_file() {
    let year = format!("{ROOT}/Photos from 2019");
    let h = Harness::new(vec![BTreeMap::from([(format!("{year}/huge.mp4"), b"slow".to_vec())])]);
    let id = h.start().await;
    let batch = h.service.run_batch(&id);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), batch)
            .await
            .is_err()
    );
    let temp = h.dir.path().join("data").join("cache").join("takeout");
    for _ in 0..200 {
        if std::fs::read_dir(&temp).map(|dir| dir.count()).unwrap_or(0) == 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the temporary file was left behind");
}

#[tokio::test]
async fn albums_with_the_same_title_stay_apart() {
    let mut files = BTreeMap::new();
    for (folder, content) in [("Trip", b"one".as_slice()), ("Trip(1)", b"two".as_slice())] {
        files.insert(
            format!("{ROOT}/{folder}/metadata.json"),
            br#"{"title": "Trip"}"#.to_vec(),
        );
        files.insert(format!("{ROOT}/{folder}/IMG.jpg"), content.to_vec());
    }
    let h = Harness::new(vec![files]);
    let id = h.start().await;
    h.run_all(&id).await;
    let albums = h.library.album("Trip");
    assert_eq!(albums.len(), 2, "{albums:?}");
    assert!(albums.iter().all(|(_, members)| members.len() == 1));
    let import = h.service.get(&id).await.unwrap().import;
    assert_eq!(import.albums.keys().collect::<Vec<_>>(), ["Trip", "Trip(1)"]);
}
