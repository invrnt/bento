//! Folder backup through the real storage pipeline components, worker dispatcher and housekeeping loop (local
//! storage, migrated SQLite data dir, real filesystem).
//!
//! Covered elsewhere: policy pause/battery/
//! bandwidth (`bento-application/src/backup.rs` `policy_updates_validate_bandwidth_and_pause_scans`, settings
//! locking in `bento-adapters/src/backup/repositories.rs`), backup-sourced originals served from the source
//! (`bento-application/src/storage_pipeline.rs` `originals_backed_up_from_a_source_folder_drop_the_local_copy`), the
//! watcher's ignored paths (`bento-adapters/src/backup/watcher.rs`), the debounced wait
//! (`debouncer_says_when_the_next_source_is_due`) and the staging budget (`android_bounded_runs.rs`,
//! `bento-infrastructure/src/storage_pipeline.rs`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bento_application::backup::{ScanDebouncer, ScanDebouncerOptions};
use bento_application::jobs::JobsUseCases;
use bento_application::storage_pipeline::RemoteStoreProvider;
use bento_domain::backup::BackupSourceState;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_infrastructure::db::migrate::run_migrations;
use bento_infrastructure::settings::Settings;
use bento_infrastructure::storage_pipeline::{
    BuildStoragePipelineOptions, StoragePipelineComponents, build_storage_pipeline,
};
use bento_ports::backup::{FolderChangeCallback, FolderWatcherPort};
use bento_ports::jobs::JobQueuePort;
use bento_worker::dispatch::{MediaJobHandler, ProcessOptions, WorkerDispatcher};
use bento_worker::runtime::SecondsClock;
use bento_worker::storage_pipeline::{StoragePipelineJobHandler, StoragePipelineLoop};

const JPEG: &[u8] = b"\xff\xd8\xff\xe0photophotophotophotophotophotophotophotophotophoto";

struct NoMedia;

#[async_trait]
impl MediaJobHandler for NoMedia {
    async fn process_asset_media(&self, _asset_id: &str) -> anyhow::Result<()> {
        Ok(())
    }
}

struct Library {
    dir: tempfile::TempDir,
    components: Arc<StoragePipelineComponents>,
}

fn library() -> Library {
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings {
        data_dir: dir.path().join("data").to_string_lossy().into_owned(),
        storage_backend: "local".to_owned(),
        ..Settings::default()
    };
    run_migrations(&settings).unwrap();
    let offline: RemoteStoreProvider = Arc::new(|| None);
    let options = BuildStoragePipelineOptions {
        remote: Some(offline),
        ..BuildStoragePipelineOptions::default()
    };
    let components = build_storage_pipeline(&settings, options).unwrap();
    Library { dir, components }
}

/// Backdate a file's mtime so it counts as settled.
fn age(path: &Path, seconds: u64) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(seconds))
        .unwrap();
}

fn write(path: &Path, content: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
    age(path, 3600);
}

fn tree(root: &Path) -> PathBuf {
    write(&root.join("playa.jpg"), JPEG);
    write(&root.join("viajes/2024/copia.jpg"), JPEG);
    age(&root.join("viajes/2024/copia.jpg"), 7200);
    write(&root.join("viajes/2024/itinerario.pdf"), b"%PDF-1.4 plan");
    write(&root.join("notas.txt"), b"hola");
    write(&root.join(".cache/x.txt"), b"hidden");
    write(&root.join("borrador.docx.tmp"), b"temp");
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("notas.txt"), root.join("enlace.txt")).unwrap();
    root.to_path_buf()
}

impl Library {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Run due backup jobs through the real dispatcher (failures go to retry with backoff, so the loop ends).
    async fn run_jobs(&self) -> usize {
        let components = self.components.clone();
        let mut dispatcher = WorkerDispatcher::new(
            components.jobs.clone(),
            Arc::new(NoMedia),
            components.clock.clone(),
            "test-worker",
        );
        dispatcher.storage_pipeline = Some(Arc::new(StoragePipelineJobHandler::new(components)));
        let options = ProcessOptions {
            types: Some(HashSet::from([JobType::BackupScan, JobType::BackupUpload])),
            ..ProcessOptions::default()
        };
        let mut processed = 0;
        while processed < 100 && dispatcher.process_one(options.clone()).await.unwrap() {
            processed += 1;
        }
        processed
    }

    async fn jobs(&self, job_type: JobType, status: JobStatus) -> Vec<Job> {
        let (jobs, _) = self.components.jobs.list(None, 1000).await.unwrap();
        jobs.into_iter()
            .filter(|job| job.type_ == job_type && job.status == status)
            .collect()
    }

    async fn queued(&self, job_type: JobType) -> usize {
        self.jobs(job_type, JobStatus::Queued).await.len()
    }

    /// `(filename, folder path, mode, placement, taken_local)` of every asset, by filename.
    fn assets(&self) -> Vec<(String, String, String, String, Option<String>)> {
        let rows: Vec<(String, Option<String>, String, String, Option<String>)> = self
            .components
            .session_factory
            .with_conn(|connection| {
                let mut statement = connection.prepare(
                    "SELECT filename, folder_id, mode, placement, taken_local FROM assets ORDER BY filename",
                )?;
                let rows = statement.query_map([], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
                })?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })
            .unwrap();
        rows.into_iter()
            .map(|(name, folder, mode, placement, taken)| (name, self.folder_path(folder), mode, placement, taken))
            .collect()
    }

    fn folder_path(&self, mut folder_id: Option<String>) -> String {
        let mut names = Vec::new();
        while let Some(id) = folder_id {
            let (name, parent): (String, Option<String>) = self
                .components
                .session_factory
                .with_conn(move |connection| {
                    Ok(connection.query_row(
                        "SELECT name, parent_id FROM folders WHERE id = ?1",
                        [id.as_str()],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )?)
                })
                .unwrap();
            names.push(name);
            folder_id = parent;
        }
        names.reverse();
        names.join("/")
    }

    /// `relative_path -> (asset_id, state)` of the backup file rows.
    fn backup_files(&self) -> BTreeMap<String, (Option<String>, String)> {
        self.components
            .session_factory
            .with_conn(|connection| {
                let mut statement = connection.prepare("SELECT relative_path, asset_id, state FROM backup_files")?;
                let rows = statement.query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?;
                Ok(rows.collect::<Result<BTreeMap<_, _>, _>>()?)
            })
            .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backup_scans_incrementally_and_files_photos_and_drive_folders() {
    let library = library();
    let backup = &library.components.backup;
    let root = tree(&library.path("Fotos de Ana"));

    let source = backup
        .add_source(root.to_str().unwrap(), None, None, false, None)
        .await
        .unwrap();
    assert_eq!(
        (source.label.as_str(), source.state),
        ("Fotos de Ana", BackupSourceState::Scanning)
    );
    library.run_jobs().await;

    let assets = library.assets();
    let names: Vec<&str> = assets.iter().map(|asset| asset.0.as_str()).collect();
    assert_eq!(names, vec!["itinerario.pdf", "notas.txt", "playa.jpg"]);
    let (_, photo_folder, mode, placement, taken_local) = &assets[2];
    assert_eq!((mode.as_str(), placement.as_str()), ("photos", "auto"));
    let taken_local = taken_local.as_deref().expect("photos get a capture time");
    let prefix = format!("Fotos/{}/{} ", &taken_local[..4], &taken_local[..7]);
    assert!(photo_folder.starts_with(&prefix), "{photo_folder} vs {prefix}"); // D1 date layout
    assert_eq!(assets[1].1, "Respaldo/Fotos de Ana");
    assert_eq!(assets[0].1, "Respaldo/Fotos de Ana/viajes/2024");
    let rows = library.backup_files();
    assert_eq!(
        rows.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        BTreeSet::from([
            "playa.jpg",
            "notas.txt",
            "viajes/2024/copia.jpg",
            "viajes/2024/itinerario.pdf"
        ])
    );
    assert_eq!(rows["viajes/2024/copia.jpg"].0, rows["playa.jpg"].0); // sha256 dedupe
    assert!(rows.values().all(|(_, state)| state == "done"));
    let listed = backup.list_sources().await.unwrap().remove(0);
    assert_eq!(
        (
            listed.files_total,
            listed.files_done,
            listed.files_pending,
            listed.state
        ),
        (4, 4, 0, BackupSourceState::Idle)
    );

    // Unchanged: nothing new is queued.
    let summary = backup.scan_source(&source.id, None, false, false).await.unwrap();
    assert_eq!(summary.queued, 0);
    assert_eq!(library.queued(JobType::BackupUpload).await, 0);

    // Edited file -> new asset; deleted file -> row dropped, asset kept (one-way).
    std::fs::write(root.join("notas.txt"), b"hola de nuevo").unwrap();
    age(&root.join("notas.txt"), 60);
    std::fs::remove_file(root.join("playa.jpg")).unwrap();
    let summary = backup.scan_source(&source.id, None, false, false).await.unwrap();
    assert_eq!((summary.queued, summary.removed), (1, 1));
    library.run_jobs().await;
    let names: BTreeSet<String> = library.assets().into_iter().map(|asset| asset.0).collect();
    // The edited copy is a new asset in the same folder, renamed by `unique_filename`.
    for name in ["notas.txt", "notas (2).txt", "playa.jpg"] {
        assert!(names.contains(name), "{name} missing from {names:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn watcher_paths_trigger_partial_scans() {
    let library = library();
    let backup = &library.components.backup;
    let root = library.path("Docs");
    std::fs::create_dir_all(&root).unwrap();
    let source = backup
        .add_source(root.to_str().unwrap(), None, None, false, None)
        .await
        .unwrap();
    // The watcher watches the resolved folder and reports paths under it (macOS keeps temporary folders behind a link).
    let root = std::path::PathBuf::from(&source.path);
    library.run_jobs().await;

    write(&root.join("nuevo/a.txt"), b"a");
    write(&root.join("b.txt"), b"b");
    write(&root.join(".oculto.txt"), b"c");
    let paths: Vec<String> = [root.join("nuevo"), root.join("b.txt"), root.join(".oculto.txt")]
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .chain(["/etc/passwd".to_owned()])
        .collect();
    let summary = backup
        .scan_source(&source.id, Some(paths.as_slice()), false, false)
        .await
        .unwrap();
    assert_eq!(summary.queued, 2);
    assert_eq!(
        library.backup_files().into_keys().collect::<BTreeSet<_>>(),
        BTreeSet::from(["nuevo/a.txt".to_owned(), "b.txt".to_owned()])
    );

    std::fs::remove_file(root.join("b.txt")).unwrap();
    let gone = [root.join("b.txt").to_string_lossy().into_owned()];
    let summary = backup
        .scan_source(&source.id, Some(&gone[..]), false, false)
        .await
        .unwrap();
    assert_eq!(summary.removed, 1);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_files_are_retryable_through_a_parked_scan_job() {
    use std::os::unix::fs::PermissionsExt;

    let library = library();
    let components = &library.components;
    let root = library.path("Docs");
    let file = root.join("a.txt");
    write(&file, b"a");
    let source = components
        .backup
        .add_source(root.to_str().unwrap(), None, None, false, None)
        .await
        .unwrap();

    // The scan records the file; the upload then cannot read it.
    let scan = Some(HashSet::from([JobType::BackupScan]));
    let mut dispatcher = WorkerDispatcher::new(
        components.jobs.clone(),
        Arc::new(NoMedia),
        components.clock.clone(),
        "test-worker",
    );
    dispatcher.storage_pipeline = Some(Arc::new(StoragePipelineJobHandler::new(components.clone())));
    while dispatcher
        .process_one(ProcessOptions {
            types: scan.clone(),
            ..ProcessOptions::default()
        })
        .await
        .unwrap()
    {}
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&file).is_ok() {
        return; // running as root: permissions do not stop reads
    }
    library.run_jobs().await;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(library.backup_files()["a.txt"].1, "failed");

    let activity = components.activity.current().await.unwrap();
    let [item] = activity.attention.as_slice() else {
        panic!("one attention item expected: {:?}", activity.attention);
    };
    assert_eq!((item.kind.as_str(), item.action.as_str()), ("upload_failed", "retry"));
    assert_eq!(item.params["source_id"], serde_json::json!(source.id));
    assert_eq!(item.params["count"], serde_json::json!(1));

    let job_id = item.params["job_id"].as_str().expect("parked job id").to_owned();
    JobsUseCases::new(components.jobs.clone(), components.clock.clone())
        .retry_failed_job(&job_id)
        .await
        .unwrap();
    library.run_jobs().await;
    assert_eq!(library.backup_files()["a.txt"].1, "done");
    assert!(components.activity.current().await.unwrap().attention.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sources_crud_never_deletes_backed_up_assets() {
    let library = library();
    let backup = &library.components.backup;
    let root = tree(&library.path("Fotos"));
    let source = backup
        .add_source(root.to_str().unwrap(), Some("Mis fotos"), None, false, None)
        .await
        .unwrap();
    library.run_jobs().await;

    let renamed = backup
        .update_source(&source.id, Some(false), Some(" Viajes / 2024 "), None, None)
        .await
        .unwrap();
    assert_eq!(renamed.label, "Viajes 2024");
    assert!(!renamed.enabled);
    assert_eq!(renamed.state, BackupSourceState::Paused);
    backup.remove_source(&source.id).await.unwrap();
    assert!(backup.list_sources().await.unwrap().is_empty());
    assert_eq!(library.assets().len(), 3);
}

// Housekeeping loop -------------------------------------------------------------------------------------------

#[derive(Default)]
struct FakeWatcher {
    watches: Mutex<HashMap<String, (String, FolderChangeCallback)>>,
    /// Watch attempts to fail first (an inotify limit, an unplugged drive).
    failures: AtomicUsize,
}

impl FakeWatcher {
    fn watched(&self) -> HashMap<String, String> {
        let watches = self.watches.lock().unwrap();
        watches
            .iter()
            .map(|(id, (path, _))| (id.clone(), path.clone()))
            .collect()
    }

    fn callback(&self, source_id: &str) -> FolderChangeCallback {
        self.watches.lock().unwrap()[source_id].1.clone()
    }
}

impl FolderWatcherPort for FakeWatcher {
    fn watch(&self, source_id: &str, path: &str, on_change: FolderChangeCallback) -> Result<(), DomainError> {
        if self
            .failures
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1))
            .is_ok()
        {
            return Err(DomainError::invalid("inotify watch limit reached"));
        }
        self.watches
            .lock()
            .unwrap()
            .insert(source_id.to_owned(), (path.to_owned(), on_change));
        Ok(())
    }

    fn unwatch(&self, source_id: &str) {
        self.watches.lock().unwrap().remove(source_id);
    }

    fn stop(&self) {}
}

/// A settable clock shared by the loop and its debouncer.
fn manual_clock(start: f64) -> (Arc<Mutex<f64>>, SecondsClock) {
    let now = Arc::new(Mutex::new(start));
    let reader = now.clone();
    (now, Arc::new(move || *reader.lock().unwrap()))
}

fn advance(now: &Mutex<f64>, seconds: f64) {
    *now.lock().unwrap() += seconds;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn housekeeping_loop_watches_sources_and_debounces_events_into_scans() {
    let library = library();
    let components = library.components.clone();
    let root = library.path("Docs");
    std::fs::create_dir_all(&root).unwrap();
    let source = components
        .backup
        .add_source(root.to_str().unwrap(), None, None, false, None)
        .await
        .unwrap();
    library.run_jobs().await;
    let (now, clock) = manual_clock(100.0);
    let watcher = Arc::new(FakeWatcher::default());
    let woken = Arc::new(AtomicUsize::new(0));
    let mut housekeeping = StoragePipelineLoop::new(components.clone(), Some(watcher.clone()));
    housekeeping.clock = clock.clone();
    housekeeping.debouncer = Arc::new(Mutex::new(ScanDebouncer::new(ScanDebouncerOptions {
        clock,
        ..ScanDebouncerOptions::default()
    })));
    let counter = woken.clone();
    housekeeping = housekeeping.with_on_scans_queued(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    }));

    housekeeping.tick().await.unwrap();
    assert_eq!(watcher.watched()[&source.id], source.path);
    let scans_before = library.queued(JobType::BackupScan).await;
    let on_change = watcher.callback(&source.id);
    on_change(source.id.clone(), root.join("a.txt").to_string_lossy().into_owned());
    advance(&now, 1.0);
    on_change(source.id.clone(), root.join("b.txt").to_string_lossy().into_owned());
    advance(&now, 1.5);
    housekeeping.tick().await.unwrap();
    assert_eq!(library.queued(JobType::BackupScan).await, scans_before);
    assert_eq!(woken.load(Ordering::SeqCst), 0);
    advance(&now, 1.0);
    housekeeping.tick().await.unwrap();
    assert_eq!(woken.load(Ordering::SeqCst), 1); // the job loop is woken for the debounced scan
    let mut scans = library.jobs(JobType::BackupScan, JobStatus::Queued).await;
    scans.sort_by_key(|job| job.created_at);
    let paths = &scans.last().expect("debounced scan").payload["paths"];
    assert_eq!(
        paths,
        &serde_json::json!([
            root.join("a.txt").to_string_lossy(),
            root.join("b.txt").to_string_lossy()
        ])
    );
    assert_eq!(library.queued(JobType::TrashPurge).await, 1);

    components
        .backup
        .update_source(&source.id, Some(false), None, None, None)
        .await
        .unwrap();
    advance(&now, 31.0);
    housekeeping.tick().await.unwrap();
    assert!(watcher.watched().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unwatchable_folders_are_retried_and_errored_sources_rescanned() {
    let library = library();
    let components = library.components.clone();
    let root = library.path("USB");
    std::fs::create_dir_all(&root).unwrap();
    let source = components
        .backup
        .add_source(root.to_str().unwrap(), None, None, false, None)
        .await
        .unwrap();
    library.run_jobs().await;

    let (now, clock) = manual_clock(0.0);
    let watcher = Arc::new(FakeWatcher::default());
    watcher.failures.store(1, Ordering::SeqCst);
    let mut housekeeping = StoragePipelineLoop::new(components.clone(), Some(watcher.clone()));
    housekeeping.clock = clock;
    housekeeping.tick().await.unwrap();
    assert!(watcher.watched().is_empty());
    advance(&now, 31.0);
    housekeeping.tick().await.unwrap();
    assert!(watcher.watched().contains_key(&source.id));
    library.run_jobs().await; // the startup full scan

    let unplugged = library.path("USB-unplugged");
    std::fs::rename(&root, &unplugged).unwrap();
    components
        .backup
        .scan_source(&source.id, None, false, false)
        .await
        .unwrap();
    assert_eq!(
        components.backup.get_source(&source.id).await.unwrap().state,
        BackupSourceState::Error
    );
    std::fs::rename(&unplugged, &root).unwrap();
    let scans = library.queued(JobType::BackupScan).await;
    advance(&now, 301.0);
    housekeeping.tick().await.unwrap();
    assert_eq!(library.queued(JobType::BackupScan).await, scans + 1);
    library.run_jobs().await;
    assert_eq!(
        components.backup.get_source(&source.id).await.unwrap().state,
        BackupSourceState::Idle
    );
}

// Space-scoped job payloads (remote uploads and deferred purges are
// covered in `bento-application/src/storage_pipeline.rs` and `trash.rs`, `job_space_id` in `bento-domain`).

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backup_upload_jobs_name_the_personal_space_and_old_payloads_still_run() {
    let library = library();
    let components = library.components.clone();

    assert!(components.backup.ensure_upload_job(0.0).await.unwrap());
    let [upload] = library
        .jobs(JobType::BackupUpload, JobStatus::Queued)
        .await
        .try_into()
        .unwrap();
    assert_eq!(
        serde_json::Value::Object(upload.payload),
        serde_json::json!({"space_id": "personal"})
    );

    // Payloads queued before spaces existed carry no `space_id` and mean the personal space.
    let mut expired = serde_json::Map::new();
    expired.insert("expired".to_owned(), serde_json::Value::Bool(true));
    let mut queued = Vec::new();
    for (job_type, payload) in [
        (JobType::PackThumbnails, serde_json::Map::new()),
        (JobType::TrashPurge, expired),
    ] {
        let job = components
            .jobs
            .enqueue(job_type, 1, payload, bento_ports::jobs::EnqueueOptions::default())
            .await
            .unwrap();
        queued.push(job.id);
    }
    let mut dispatcher = WorkerDispatcher::new(
        components.jobs.clone(),
        Arc::new(NoMedia),
        components.clock.clone(),
        "test-worker",
    );
    dispatcher.storage_pipeline = Some(Arc::new(StoragePipelineJobHandler::new(components.clone())));
    let options = ProcessOptions {
        types: Some(HashSet::from([JobType::PackThumbnails, JobType::TrashPurge])),
        ..ProcessOptions::default()
    };
    while dispatcher.process_one(options.clone()).await.unwrap() {}
    for job_id in queued {
        let job = components.jobs.get(&job_id).await.unwrap().unwrap();
        assert_eq!(job.status, JobStatus::Succeeded, "{:?}: {:?}", job.type_, job.error);
    }
}
