//! Imports of shared/SAF content handed over as file descriptors (`api/android-endpoints.md` §4).
//!
//! Kotlin opens the content URI, detaches the fd, and registers it under a one-time handle; this service adopts the
//! fd, streams it once into a staging file, and ingests it local-first with `origin=device` (the existing upload
//! rules sanitize the display name). Imports run in the background; their state is persisted item by item, so
//! `GET /android/imports/{id}` still answers after a restart. A restart kills the fds, so the unfinished items of
//! an earlier process are failed with `import_interrupted` (the app offers to share them again), and every import
//! with failures shows as an Activity item until it is dismissed.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use parking_lot::Mutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use bento_domain::asset_sources::AssetSourceKind;
use bento_domain::errors::DomainError;
use bento_domain::filenames::sanitize_filename;
use bento_domain::imports::{ALBUM_UNAVAILABLE, CONTENT_UNREADABLE, ImportItemState, ImportItemStatus, PROCESS_OWNER};
use bento_ports::device::{
    ContentDescription, ContentImportsPort, NotifierPort, TransferProgressOptions, transfer_finished, transfer_progress,
};
use bento_ports::imports::ContentImportStorePort;
use bento_ports::repositories::ClockPort;

pub use bento_domain::imports::ContentImport;

use crate::ingestion::assets::{AssetIngestionService, UploadedAssetFile};
use crate::upload::{UploadAssetResult, source_hint};

pub const MAX_IMPORT_ITEMS: usize = 500;
pub const KEEP_FINISHED_IMPORTS: i64 = 50;
/// Activity item code of imports with failed items (the Activity announcer notifies `attention` for it).
pub const IMPORT_FAILED_ATTENTION: &str = "import_failed";

/// Read buffer of an adopted descriptor (1 MiB).
const STREAM_BUFFER_BYTES: usize = 1024 * 1024;

#[async_trait]
pub trait ImportIngestionPort: Send + Sync {
    async fn upload_file(&self, file: UploadedAssetFile) -> Result<UploadAssetResult, DomainError>;
}

#[async_trait]
impl ImportIngestionPort for AssetIngestionService {
    async fn upload_file(&self, file: UploadedAssetFile) -> Result<UploadAssetResult, DomainError> {
        AssetIngestionService::upload_file(self, file).await
    }
}

/// Writes a stream into a private staging file and returns its path.
pub trait ImportStagingPort: Send + Sync {
    fn stage(&self, stream: &mut dyn Read, filename: &str) -> io::Result<PathBuf>;
}

/// Any `Fn(stream, filename)` stages (wraps an adapter such as `LocalMediaStaging::stage`, which lives in a crate
/// that cannot implement this trait).
impl<F> ImportStagingPort for F
where
    F: Fn(&mut dyn Read, &str) -> io::Result<PathBuf> + Send + Sync,
{
    fn stage(&self, stream: &mut dyn Read, filename: &str) -> io::Result<PathBuf> {
        self(stream, filename)
    }
}

/// Adds an imported asset to an album: `(album_id, asset_id)`.
pub type AddToAlbum = Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<(), DomainError>> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentImportItem {
    pub fd_handle: i64,
    pub display_name: Option<String>,
    pub mime_type: Option<String>,
    pub size_bytes: Option<i64>,
    /// MediaStore `DATE_TAKEN` (epoch ms) the host read for a gallery item, as the gallery backup sends it.
    pub date_taken_ms: Option<i64>,
}

/// Why one item failed (a domain error, then a content handle or OS error).
enum ImportOneError {
    Domain(DomainError),
    Unreadable,
}

impl From<DomainError> for ImportOneError {
    fn from(error: DomainError) -> Self {
        ImportOneError::Domain(error)
    }
}

/// How a run ended when it did not finish normally.
enum RunStop {
    Cancelled,
    Failed(DomainError),
}

struct Inner {
    imports: Arc<dyn ContentImportsPort>,
    ingestion: Arc<dyn ImportIngestionPort>,
    staging: Arc<dyn ImportStagingPort>,
    notifier: Arc<dyn NotifierPort>,
    store: Arc<dyn ContentImportStorePort>,
    clock: Arc<dyn ClockPort>,
    add_to_album: Option<AddToAlbum>,
    owner: String,
    running: Mutex<HashMap<String, Arc<Mutex<ContentImport>>>>,
    tasks: Mutex<HashMap<String, (JoinHandle<()>, CancellationToken)>>,
    recovered: tokio::sync::Mutex<bool>,
}

/// Background imports of host content handles; cheap to clone (shared state).
#[derive(Clone)]
pub struct ContentImportService {
    inner: Arc<Inner>,
}

impl ContentImportService {
    pub fn new(
        imports: Arc<dyn ContentImportsPort>,
        ingestion: Arc<dyn ImportIngestionPort>,
        staging: Arc<dyn ImportStagingPort>,
        notifier: Arc<dyn NotifierPort>,
        store: Arc<dyn ContentImportStorePort>,
        clock: Arc<dyn ClockPort>,
        add_to_album: Option<AddToAlbum>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                imports,
                ingestion,
                staging,
                notifier,
                store,
                clock,
                add_to_album,
                owner: PROCESS_OWNER.to_string(),
                running: Mutex::new(HashMap::new()),
                tasks: Mutex::new(HashMap::new()),
                recovered: tokio::sync::Mutex::new(false),
            }),
        }
    }

    /// The same service owned by `owner` instead of this process (tests simulate restarts).
    pub fn with_owner(self, owner: impl Into<String>) -> Self {
        let inner = Arc::try_unwrap(self.inner).unwrap_or_else(|shared| Inner {
            imports: shared.imports.clone(),
            ingestion: shared.ingestion.clone(),
            staging: shared.staging.clone(),
            notifier: shared.notifier.clone(),
            store: shared.store.clone(),
            clock: shared.clock.clone(),
            add_to_album: shared.add_to_album.clone(),
            owner: shared.owner.clone(),
            running: Mutex::new(HashMap::new()),
            tasks: Mutex::new(HashMap::new()),
            recovered: tokio::sync::Mutex::new(false),
        });
        Self {
            inner: Arc::new(Inner {
                owner: owner.into(),
                ..inner
            }),
        }
    }

    /// `space_id` is the space of the folder and the album (`PhotosUseCases::import_space`).
    pub async fn start(
        &self,
        items: Vec<ContentImportItem>,
        folder_id: Option<String>,
        album_id: Option<String>,
        space_id: String,
    ) -> Result<ContentImport, DomainError> {
        if items.is_empty() || items.len() > MAX_IMPORT_ITEMS {
            return Err(DomainError::validation_failed(
                "An import needs between 1 and 500 items",
                bento_domain::details! {"maximum" => MAX_IMPORT_ITEMS},
            ));
        }
        self.recover().await?;
        let job = ContentImport {
            folder_id,
            album_id,
            space_id,
            ..ContentImport::new(
                format!("imp_{}", uuid::Uuid::new_v4().simple()),
                (0..items.len() as i64).map(ImportItemState::new).collect(),
            )
        };
        let inner = &self.inner;
        inner.store.create(&job, &inner.owner, inner.clock.now()).await?;
        inner.store.prune(KEEP_FINISHED_IMPORTS).await?;
        let shared = Arc::new(Mutex::new(job.clone()));
        inner.running.lock().insert(job.id.clone(), shared.clone());
        let token = CancellationToken::new();
        let task_inner = inner.clone();
        let task_token = token.clone();
        let import_id = job.id.clone();
        // Hold the task map while spawning so a quick task cannot remove its entry before it is inserted.
        let mut tasks = inner.tasks.lock();
        let handle = tokio::spawn(async move {
            let outcome = run(&task_inner, shared, items, task_token).await;
            task_inner.tasks.lock().remove(&import_id);
            if let Err(RunStop::Failed(error)) = outcome {
                tracing::error!(code = %error.code, "Content import stopped by an unexpected error");
            }
        });
        tasks.insert(job.id.clone(), (handle, token));
        Ok(job)
    }

    pub async fn get(&self, import_id: &str) -> Result<Option<ContentImport>, DomainError> {
        let running = self.inner.running.lock().get(import_id).cloned();
        if let Some(job) = running {
            return Ok(Some(job.lock().clone()));
        }
        self.recover().await?;
        self.inner.store.get(import_id).await
    }

    /// Hides a finished import's Activity item; running imports cannot be dismissed.
    pub async fn dismiss(&self, import_id: &str) -> Result<bool, DomainError> {
        if self.inner.running.lock().contains_key(import_id) {
            return Ok(false);
        }
        self.inner.store.dismiss(import_id, self.inner.clock.now()).await
    }

    /// Once per process: fails the unfinished items of imports an earlier process started (their fds are gone).
    /// Returns how many items it failed.
    pub async fn recover(&self) -> Result<i64, DomainError> {
        let mut recovered = self.inner.recovered.lock().await;
        if *recovered {
            return Ok(0);
        }
        *recovered = true;
        let mut interrupted = 0;
        for mut job in self.inner.store.unfinished(&self.inner.owner).await? {
            interrupted += job.interrupt();
            self.inner.store.replace_items(&job, self.inner.clock.now()).await?;
        }
        Ok(interrupted)
    }

    /// Stops every running import (the engine is stopping): their remaining items fail with `import_interrupted`,
    /// since the fds close with the process. Waits for the tasks to record that.
    pub async fn shutdown(&self) {
        let tasks: Vec<(JoinHandle<()>, CancellationToken)> =
            self.inner.tasks.lock().drain().map(|(_, task)| task).collect();
        for (_, token) in &tasks {
            token.cancel();
        }
        for (handle, _) in tasks {
            let _ = handle.await;
        }
    }
}

async fn run(
    inner: &Arc<Inner>,
    shared: Arc<Mutex<ContentImport>>,
    items: Vec<ContentImportItem>,
    token: CancellationToken,
) -> Result<(), RunStop> {
    let import_id = shared.lock().id.clone();
    let outcome = tokio::select! {
        biased;
        _ = token.cancelled() => Err(RunStop::Cancelled),
        result = run_items(inner, &shared, &items) => result.map_err(RunStop::Failed),
    };
    let finished_at = inner.clock.now();
    match outcome {
        Ok(()) => {
            let finish = inner.store.finish(&import_id, finished_at).await;
            let failed = {
                let mut job = shared.lock();
                job.done = true;
                job.failed()
            };
            forget(inner, &import_id);
            finish.map_err(RunStop::Failed)?;
            let total = items.len() as i64;
            inner.notifier.emit(transfer_finished("import", total - failed, failed));
            Ok(())
        }
        Err(stop) => {
            // Stopping mid-import: the rest cannot resume (the fds close with the process).
            let job = {
                let mut job = shared.lock();
                job.interrupt();
                job.clone()
            };
            let saved = inner.store.replace_items(&job, finished_at).await;
            forget(inner, &import_id);
            match (stop, saved) {
                (RunStop::Cancelled, Ok(())) => Err(RunStop::Cancelled),
                (RunStop::Cancelled, Err(error)) => Err(RunStop::Failed(error)),
                (RunStop::Failed(error), _) => Err(RunStop::Failed(error)),
            }
        }
    }
}

async fn run_items(
    inner: &Arc<Inner>,
    shared: &Arc<Mutex<ContentImport>>,
    items: &[ContentImportItem],
) -> Result<(), DomainError> {
    let total = items.len() as i64;
    let (import_id, folder_id, album_id, space_id) = {
        let job = shared.lock();
        (
            job.id.clone(),
            job.folder_id.clone(),
            job.album_id.clone(),
            job.space_id.clone(),
        )
    };
    for (index, item) in items.iter().enumerate() {
        let state = {
            let mut job = shared.lock();
            job.items[index].status = ImportItemStatus::Importing.as_str().to_string();
            job.items[index].clone()
        };
        inner.store.save_item(&import_id, &state).await?;
        let mut state = state;
        match import_one(inner, item, folder_id.clone(), space_id.clone()).await {
            Err(ImportOneError::Domain(error)) => {
                state.status = ImportItemStatus::Failed.as_str().to_string();
                state.error = Some(error.code.chars().take(64).collect());
            }
            Err(ImportOneError::Unreadable) => {
                state.status = ImportItemStatus::Failed.as_str().to_string();
                state.error = Some(CONTENT_UNREADABLE.to_string());
            }
            Ok(result) => {
                state.asset_id = Some(result.asset.id.clone());
                state.status = if result.duplicate {
                    ImportItemStatus::Duplicate.as_str().to_string()
                } else {
                    ImportItemStatus::Done.as_str().to_string()
                };
                if let (Some(album_id), Some(add_to_album)) = (&album_id, &inner.add_to_album) {
                    if add_to_album(album_id.clone(), result.asset.id.clone()).await.is_err() {
                        state.error = Some(ALBUM_UNAVAILABLE.to_string());
                    }
                }
            }
        }
        shared.lock().items[index] = state.clone();
        inner.store.save_item(&import_id, &state).await?;
        inner.notifier.emit(transfer_progress(
            "import",
            index as i64 + 1,
            total,
            TransferProgressOptions::default(),
        ));
    }
    Ok(())
}

fn forget(inner: &Inner, import_id: &str) {
    inner.running.lock().remove(import_id);
}

async fn import_one(
    inner: &Arc<Inner>,
    item: &ContentImportItem,
    folder_id: Option<String>,
    space_id: String,
) -> Result<UploadAssetResult, ImportOneError> {
    let mut description: Option<ContentDescription> = None;
    let has_name = item.display_name.as_deref().is_some_and(|name| !name.is_empty());
    let has_mime = item.mime_type.as_deref().is_some_and(|mime| !mime.is_empty());
    if !has_name || !has_mime {
        let imports = inner.imports.clone();
        let handle = item.fd_handle;
        description = Some(
            tokio::task::spawn_blocking(move || imports.describe(handle))
                .await
                .map_err(|_| ImportOneError::Unreadable)?
                .map_err(|_| ImportOneError::Unreadable)?,
        );
    }
    let display = if has_name {
        item.display_name.clone().unwrap_or_default()
    } else {
        description
            .as_ref()
            .map(|description| description.display_name.clone())
            .unwrap_or_default()
    };
    let mut name = sanitize_filename(&display);
    if name.is_empty() {
        name = "archivo".to_string();
    }
    let mime = if has_mime {
        item.mime_type.clone()
    } else {
        description
            .as_ref()
            .map(|description| description.mime_type.clone())
            .filter(|mime| !mime.is_empty())
    };

    let imports = inner.imports.clone();
    let staging = inner.staging.clone();
    let handle = item.fd_handle;
    let staged_name = name.clone();
    let staged = tokio::task::spawn_blocking(move || -> Result<PathBuf, ImportOneError> {
        let descriptor = imports.adopt(handle).map_err(|_| ImportOneError::Unreadable)?;
        let file = file_from_descriptor(descriptor).map_err(|_| ImportOneError::Unreadable)?;
        let mut stream = BufReader::with_capacity(STREAM_BUFFER_BYTES, file);
        staging
            .stage(&mut stream, &staged_name)
            .map_err(|_| ImportOneError::Unreadable)
    })
    .await
    .map_err(|_| ImportOneError::Unreadable)??;

    let file = UploadedAssetFile {
        declared_mime_type: mime,
        folder_id,
        space_id: Some(space_id),
        allow_duplicate: true,
        mediastore_taken_ms: item.date_taken_ms,
        source: Some(source_hint(AssetSourceKind::Share, None, None, "")),
        ..UploadedAssetFile::new(staged.clone(), name)
    };
    let result = inner.ingestion.upload_file(file).await;
    let _ = tokio::fs::remove_file(&staged).await;
    Ok(result?)
}

/// Takes ownership of a raw descriptor detached by the host; closing the `File` closes it.
#[cfg(unix)]
#[allow(unsafe_code)]
fn file_from_descriptor(descriptor: i64) -> io::Result<File> {
    use std::os::fd::{FromRawFd, RawFd};
    let fd = RawFd::try_from(descriptor)
        .ok()
        .filter(|fd| *fd >= 0)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid file descriptor"))?;
    // SAFETY: `ContentImportsPort::adopt` hands over a detached descriptor exactly once; this function becomes its
    // only owner, so wrapping it in a `File` (which closes it on drop) cannot double-close.
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(not(unix))]
fn file_from_descriptor(_descriptor: i64) -> io::Result<File> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "content imports need POSIX file descriptors",
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write;

    use chrono::{DateTime, Utc};

    use bento_domain::imports::IMPORT_INTERRUPTED;
    use bento_ports::device::{ContentHandleError, NotifierEvent};

    use crate::photo_placement::test_fakes::{Clock, PhotoOptions, at, photo};

    #[derive(Default)]
    struct Store {
        jobs: Mutex<HashMap<String, (ContentImport, String, bool)>>,
    }

    #[async_trait]
    impl ContentImportStorePort for Store {
        async fn create(&self, job: &ContentImport, owner: &str, _at: DateTime<Utc>) -> Result<(), DomainError> {
            self.jobs
                .lock()
                .insert(job.id.clone(), (job.clone(), owner.to_string(), false));
            Ok(())
        }

        async fn save_item(&self, import_id: &str, item: &ImportItemState) -> Result<(), DomainError> {
            if let Some((job, _, _)) = self.jobs.lock().get_mut(import_id) {
                job.items[item.client_index as usize] = item.clone();
            }
            Ok(())
        }

        async fn finish(&self, import_id: &str, _at: DateTime<Utc>) -> Result<(), DomainError> {
            if let Some((job, _, finished)) = self.jobs.lock().get_mut(import_id) {
                job.done = true;
                *finished = true;
            }
            Ok(())
        }

        async fn get(&self, import_id: &str) -> Result<Option<ContentImport>, DomainError> {
            Ok(self.jobs.lock().get(import_id).map(|(job, _, _)| job.clone()))
        }

        async fn unfinished(&self, other_than_owner: &str) -> Result<Vec<ContentImport>, DomainError> {
            Ok(self
                .jobs
                .lock()
                .values()
                .filter(|(_, owner, finished)| owner != other_than_owner && !finished)
                .map(|(job, _, _)| job.clone())
                .collect())
        }

        async fn replace_items(&self, job: &ContentImport, _finished_at: DateTime<Utc>) -> Result<(), DomainError> {
            if let Some((stored, _, finished)) = self.jobs.lock().get_mut(&job.id) {
                stored.items = job.items.clone();
                stored.done = true;
                *finished = true;
            }
            Ok(())
        }

        async fn dismiss(&self, import_id: &str, _at: DateTime<Utc>) -> Result<bool, DomainError> {
            Ok(self
                .jobs
                .lock()
                .get_mut(import_id)
                .map(|(job, _, _)| job.dismissed = true)
                .is_some())
        }

        async fn prune(&self, _keep: i64) -> Result<(), DomainError> {
            Ok(())
        }
    }

    /// Handles are indexes into `contents`; `None` is an unreadable handle.
    struct Imports {
        directory: tempfile::TempDir,
        contents: Vec<Option<&'static [u8]>>,
    }

    impl ContentImportsPort for Imports {
        fn describe(&self, handle: i64) -> Result<ContentDescription, ContentHandleError> {
            match self.contents.get(handle as usize) {
                Some(Some(_)) => Ok(ContentDescription {
                    display_name: format!("../IMG_{handle}.jpg"),
                    mime_type: "image/jpeg".to_string(),
                    size_bytes: None,
                }),
                _ => Err(ContentHandleError::new("unknown")),
            }
        }

        fn adopt(&self, handle: i64) -> Result<i64, ContentHandleError> {
            use std::os::fd::IntoRawFd;
            let Some(Some(bytes)) = self.contents.get(handle as usize) else {
                return Err(ContentHandleError::new("unknown"));
            };
            let path = self.directory.path().join(format!("content-{handle}"));
            let mut file = File::create(&path).map_err(|_| ContentHandleError::new("io"))?;
            file.write_all(bytes).map_err(|_| ContentHandleError::new("io"))?;
            let file = File::open(&path).map_err(|_| ContentHandleError::new("io"))?;
            Ok(i64::from(file.into_raw_fd()))
        }
    }

    struct Staging {
        directory: tempfile::TempDir,
    }

    impl ImportStagingPort for Staging {
        fn stage(&self, stream: &mut dyn Read, filename: &str) -> io::Result<PathBuf> {
            let path = self
                .directory
                .path()
                .join(format!("{}-{filename}", uuid::Uuid::new_v4().simple()));
            let mut file = File::create(&path)?;
            io::copy(stream, &mut file)?;
            Ok(path)
        }
    }

    #[derive(Default)]
    struct Ingestion {
        uploads: Mutex<Vec<(String, Option<String>, Vec<u8>)>>,
        taken: Mutex<Vec<Option<i64>>>,
    }

    #[async_trait]
    impl ImportIngestionPort for Ingestion {
        async fn upload_file(&self, file: UploadedAssetFile) -> Result<UploadAssetResult, DomainError> {
            let bytes = std::fs::read(&file.source_path).unwrap_or_default();
            if bytes == b"too-big" {
                return Err(DomainError::upload_too_large(7, 1));
            }
            let duplicate = self.uploads.lock().iter().any(|(_, _, existing)| existing == &bytes);
            self.taken.lock().push(file.mediastore_taken_ms);
            self.uploads
                .lock()
                .push((file.original_filename.clone(), file.declared_mime_type.clone(), bytes));
            let asset = photo(
                &format!("asset_{}", self.uploads.lock().len()),
                at(2026, 1, 1, 0, 0),
                PhotoOptions::default(),
            );
            Ok(UploadAssetResult {
                asset,
                blob_ref: None,
                duplicate,
            })
        }
    }

    #[derive(Default)]
    struct Notifier {
        events: Mutex<Vec<NotifierEvent>>,
    }

    impl NotifierPort for Notifier {
        fn emit(&self, event: NotifierEvent) {
            self.events.lock().push(event);
        }
    }

    struct World {
        service: ContentImportService,
        store: Arc<Store>,
        ingestion: Arc<Ingestion>,
        notifier: Arc<Notifier>,
    }

    fn world(contents: Vec<Option<&'static [u8]>>, add_to_album: Option<AddToAlbum>) -> World {
        let store = Arc::new(Store::default());
        let ingestion = Arc::new(Ingestion::default());
        let notifier = Arc::new(Notifier::default());
        let service = ContentImportService::new(
            Arc::new(Imports {
                directory: tempfile::tempdir().unwrap(),
                contents,
            }),
            ingestion.clone(),
            Arc::new(Staging {
                directory: tempfile::tempdir().unwrap(),
            }),
            notifier.clone(),
            store.clone(),
            Clock::at(at(2026, 1, 1, 0, 0)),
            add_to_album,
        );
        World {
            service,
            store,
            ingestion,
            notifier,
        }
    }

    fn item(handle: i64) -> ContentImportItem {
        ContentImportItem {
            fd_handle: handle,
            display_name: None,
            mime_type: None,
            size_bytes: None,
            date_taken_ms: None,
        }
    }

    async fn finished(service: &ContentImportService, import_id: &str) -> ContentImport {
        for _ in 0..200 {
            let job = service.get(import_id).await.unwrap().unwrap();
            if job.done {
                return job;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("import {import_id} did not finish");
    }

    #[tokio::test]
    async fn imports_items_and_reports_progress() {
        let world = world(vec![Some(b"one"), None, Some(b"one"), Some(b"too-big")], None);
        let job = world
            .service
            .start((0..4).map(item).collect(), None, None, "personal".to_string())
            .await
            .unwrap();
        let done = finished(&world.service, &job.id).await;
        let statuses: Vec<&str> = done.items.iter().map(|item| item.status.as_str()).collect();
        assert_eq!(statuses, ["done", "failed", "duplicate", "failed"]);
        assert_eq!(done.items[1].error.as_deref(), Some(CONTENT_UNREADABLE));
        assert_eq!(done.items[3].error.as_deref(), Some("upload_too_large"));
        // The display name from the host is sanitized before staging.
        assert_eq!(world.ingestion.uploads.lock()[0].0, "IMG_0.jpg");
        assert_eq!(world.ingestion.uploads.lock()[0].1.as_deref(), Some("image/jpeg"));
        let events = world.notifier.events.lock();
        assert_eq!(
            events.iter().filter(|event| event.name == "transfer_progress").count(),
            4
        );
        let last = events.last().unwrap();
        assert_eq!(last.name, "transfer_finished");
        assert_eq!(last.payload["count"], serde_json::json!(2));
        assert_eq!(last.payload["failed"], serde_json::json!(2));
        assert!(world.store.jobs.lock()[&job.id].2);
    }

    #[tokio::test]
    async fn gallery_capture_time_reaches_ingestion() {
        let world = world(vec![Some(b"one"), Some(b"two")], None);
        let items = vec![
            ContentImportItem {
                date_taken_ms: Some(1_600_000_000_000),
                ..item(0)
            },
            item(1),
        ];
        let job = world
            .service
            .start(items, None, None, "personal".to_string())
            .await
            .unwrap();
        finished(&world.service, &job.id).await;
        assert_eq!(*world.ingestion.taken.lock(), vec![Some(1_600_000_000_000), None]);
    }

    #[tokio::test]
    async fn rejects_empty_and_oversized_batches() {
        let world = world(vec![], None);
        assert_eq!(
            world
                .service
                .start(Vec::new(), None, None, "personal".to_string())
                .await
                .unwrap_err()
                .code,
            "validation_failed"
        );
        let many: Vec<ContentImportItem> = (0..501).map(item).collect();
        assert_eq!(
            world
                .service
                .start(many, None, None, "personal".to_string())
                .await
                .unwrap_err()
                .code,
            "validation_failed"
        );
    }

    #[tokio::test]
    async fn album_failures_keep_the_asset() {
        let failing: AddToAlbum = Arc::new(|_, _| Box::pin(async { Err(DomainError::album_not_found("album_1")) }));
        let world = world(vec![Some(b"x")], Some(failing));
        let job = world
            .service
            .start(vec![item(0)], None, Some("album_1".to_string()), "spc_a".to_string())
            .await
            .unwrap();
        let done = finished(&world.service, &job.id).await;
        assert_eq!(done.items[0].status, "done");
        assert_eq!(done.items[0].error.as_deref(), Some(ALBUM_UNAVAILABLE));
    }

    #[tokio::test]
    async fn recover_fails_unfinished_items_of_earlier_processes() {
        let world = world(vec![], None);
        let mut earlier = ContentImport::new("imp_old", (0..2).map(ImportItemState::new).collect());
        earlier.items[0].status = "done".to_string();
        world
            .store
            .create(&earlier, "another-process", at(2026, 1, 1, 0, 0))
            .await
            .unwrap();
        assert_eq!(world.service.recover().await.unwrap(), 1);
        assert_eq!(world.service.recover().await.unwrap(), 0);
        let job = world.service.get("imp_old").await.unwrap().unwrap();
        assert!(job.done);
        assert_eq!(job.items[1].error.as_deref(), Some(IMPORT_INTERRUPTED));
        assert!(world.service.dismiss("imp_old").await.unwrap());
    }

    /// Ingestion that waits until `open` is called (a long import).
    struct GatedIngestion {
        gate: tokio::sync::Semaphore,
    }

    impl GatedIngestion {
        fn closed() -> Arc<Self> {
            Arc::new(Self {
                gate: tokio::sync::Semaphore::new(0),
            })
        }

        fn open(&self) {
            self.gate.add_permits(1_000);
        }
    }

    #[async_trait]
    impl ImportIngestionPort for GatedIngestion {
        async fn upload_file(&self, _file: UploadedAssetFile) -> Result<UploadAssetResult, DomainError> {
            let _permit = self.gate.acquire().await.unwrap();
            Ok(UploadAssetResult {
                asset: photo("asset_1", at(2026, 1, 1, 0, 0), PhotoOptions::default()),
                blob_ref: None,
                duplicate: false,
            })
        }
    }

    fn service_with(
        store: Arc<Store>,
        ingestion: Arc<dyn ImportIngestionPort>,
        notifier: Arc<Notifier>,
    ) -> ContentImportService {
        ContentImportService::new(
            Arc::new(Imports {
                directory: tempfile::tempdir().unwrap(),
                contents: vec![Some(b"payload"), Some(b"payload")],
            }),
            ingestion,
            Arc::new(Staging {
                directory: tempfile::tempdir().unwrap(),
            }),
            notifier,
            store,
            Clock::at(at(2026, 1, 1, 0, 0)),
            None,
        )
    }

    #[tokio::test]
    async fn progress_is_persisted_and_failures_raise_attention() {
        let world = world(vec![Some(b"payload")], None);
        let job = world
            .service
            .start(vec![item(0), item(7)], None, None, "personal".to_string())
            .await
            .unwrap();
        finished(&world.service, &job.id).await;
        let stored = world.store.get(&job.id).await.unwrap().unwrap();
        assert!(stored.done);
        let items: Vec<(&str, Option<&str>)> = stored
            .items
            .iter()
            .map(|item| (item.status.as_str(), item.error.as_deref()))
            .collect();
        assert_eq!(items, [("done", None), ("failed", Some(CONTENT_UNREADABLE))]);
        let events = world.notifier.events.lock();
        let last = events.last().unwrap();
        assert_eq!(last.name, "transfer_finished");
        assert_eq!(
            serde_json::to_value(&last.payload).unwrap(),
            serde_json::json!({"kind": "import", "count": 1, "failed": 1})
        );
    }

    #[tokio::test]
    async fn a_restart_fails_the_unfinished_items_with_import_interrupted() {
        let store = Arc::new(Store::default());
        let ingestion = GatedIngestion::closed();
        // The first process never gets past the first item.
        let first = service_with(store.clone(), ingestion.clone(), Arc::new(Notifier::default())).with_owner("p1");
        let job = first
            .start(vec![item(0), item(1)], None, None, "personal".to_string())
            .await
            .unwrap();
        let mut statuses = Vec::new();
        for _ in 0..200 {
            let stored = store.get(&job.id).await.unwrap().unwrap();
            statuses = stored.items.iter().map(|item| item.status.clone()).collect();
            if statuses[0] == "importing" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert_eq!(
            statuses,
            ["importing", "pending"],
            "progress is persisted while it runs"
        );

        // A new process (another owner) finds it: the fds died with the old one.
        let notifier = Arc::new(Notifier::default());
        let second = service_with(store.clone(), Arc::new(Ingestion::default()), notifier.clone()).with_owner("p2");
        let recovered = second.get(&job.id).await.unwrap().unwrap();
        assert!(recovered.done);
        let items: Vec<(&str, Option<&str>)> = recovered
            .items
            .iter()
            .map(|item| (item.status.as_str(), item.error.as_deref()))
            .collect();
        assert_eq!(items, [("failed", Some(IMPORT_INTERRUPTED)); 2]);
        assert!(
            notifier.events.lock().is_empty(),
            "the Activity announcer notifies `import_failed`"
        );
        assert_eq!(second.recover().await.unwrap(), 0, "once per process");
        assert!(second.dismiss(&job.id).await.unwrap());
        ingestion.open();
        first.shutdown().await;
    }

    #[tokio::test]
    async fn running_imports_are_not_dismissed_nor_interrupted_by_their_own_process() {
        let store = Arc::new(Store::default());
        let ingestion = GatedIngestion::closed();
        let service = service_with(store.clone(), ingestion.clone(), Arc::new(Notifier::default())).with_owner("p1");
        let job = service
            .start(vec![item(0)], None, None, "personal".to_string())
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(!service.dismiss(&job.id).await.unwrap());
        assert_eq!(service.recover().await.unwrap(), 0);
        ingestion.open();
        let done = finished(&service, &job.id).await;
        assert_eq!(done.items[0].status, "done");
    }
}
