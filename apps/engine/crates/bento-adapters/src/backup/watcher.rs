//! `FolderWatcherPort` on `notify`. Events arrive
//! on notify's thread and are debounced by the caller.
//!
//! One recursive watcher per source. Dropping a watcher
//! stops it, so `unwatch` and `stop` only drop entries.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use notify::event::{AccessKind, AccessMode};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use serde_json::{Map, Value as JsonValue};

use bento_domain::errors::DomainError;
use bento_ports::backup::{FolderChangeCallback, FolderWatcherPort};

use crate::backup::scanner::is_ignored_name;
use bento_domain::dev_content::dev_folder_name;

/// Error code of a folder that cannot be watched (missing folder, inotify limits); the caller retries later.
pub const FOLDER_WATCH_FAILED: &str = "folder_watch_failed";

/// What notify calls with every event of one watcher.
pub type EventHandlerFn = Box<dyn FnMut(notify::Result<Event>) + Send + 'static>;

/// Builds an unstarted watcher around an event handler; the default is
/// `notify::recommended_watcher` (inotify, FSEvents, ReadDirectoryChangesW).
pub type WatcherFactory = Box<dyn Fn(EventHandlerFn) -> notify::Result<Box<dyn Watcher + Send>> + Send + Sync>;

struct Watch {
    path: String,
    // Kept alive for as long as the source is watched; dropping it stops the watch.
    _watcher: Box<dyn Watcher + Send>,
}

pub struct WatchdogFolderWatcher {
    factory: Option<WatcherFactory>,
    watches: Mutex<HashMap<String, Watch>>,
}

impl Default for WatchdogFolderWatcher {
    fn default() -> Self {
        Self::new(None)
    }
}

impl WatchdogFolderWatcher {
    pub fn new(factory: Option<WatcherFactory>) -> Self {
        Self {
            factory,
            watches: Mutex::new(HashMap::new()),
        }
    }

    pub fn watch(&self, source_id: &str, path: &str, on_change: FolderChangeCallback) -> Result<(), DomainError> {
        let mut watches = self.watches.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if watches.get(source_id).is_some_and(|current| current.path == path) {
            return Ok(());
        }
        watches.remove(source_id);
        let handler = source_event_handler(source_id.to_owned(), on_change);
        let mut watcher = match &self.factory {
            Some(factory) => factory(handler),
            None => notify::recommended_watcher(handler).map(|watcher| Box::new(watcher) as Box<dyn Watcher + Send>),
        }
        .map_err(watch_error)?;
        // A missing folder or exhausted inotify watches fails here so the caller retries later.
        watcher
            .watch(Path::new(path), RecursiveMode::Recursive)
            .map_err(watch_error)?;
        watches.insert(
            source_id.to_owned(),
            Watch {
                path: path.to_owned(),
                _watcher: watcher,
            },
        );
        Ok(())
    }

    pub fn unwatch(&self, source_id: &str) {
        let removed = self
            .watches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(source_id);
        // Dropped outside the lock: stopping a backend thread may block briefly.
        drop(removed);
    }

    pub fn stop(&self) {
        let watches = std::mem::take(&mut *self.watches.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        drop(watches);
    }

    /// Source ids currently watched (for diagnostics and tests).
    pub fn watched(&self) -> Vec<(String, String)> {
        let watches = self.watches.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut result: Vec<(String, String)> = watches
            .iter()
            .map(|(source_id, watch)| (source_id.clone(), watch.path.clone()))
            .collect();
        result.sort();
        result
    }
}

impl FolderWatcherPort for WatchdogFolderWatcher {
    fn watch(&self, source_id: &str, path: &str, on_change: FolderChangeCallback) -> Result<(), DomainError> {
        WatchdogFolderWatcher::watch(self, source_id, path, on_change)
    }

    fn unwatch(&self, source_id: &str) {
        WatchdogFolderWatcher::unwatch(self, source_id);
    }

    fn stop(&self) {
        WatchdogFolderWatcher::stop(self);
    }
}

/// watchdog's `opened` and `closed_no_write` (plus plain reads, which watchdog does not report) change nothing.
pub fn is_ignored_event(kind: &EventKind) -> bool {
    matches!(kind, EventKind::Access(access) if !matches!(access, AccessKind::Close(AccessMode::Write)))
}

/// Paths of an event that are worth a rescan: every path (source and destination of a rename) whose basename is
/// not an ignored name and that is not inside a developer folder known by name (`node_modules`, `__pycache__`...).
pub fn changed_paths(event: &Event) -> Vec<String> {
    if is_ignored_event(&event.kind) {
        return Vec::new();
    }
    event
        .paths
        .iter()
        .filter(|path| !path.as_os_str().is_empty())
        .filter(|path| {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            !is_ignored_name(&name)
                && !path
                    .components()
                    .any(|part| dev_folder_name(&part.as_os_str().to_string_lossy()).is_some())
        })
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

fn source_event_handler(source_id: String, on_change: FolderChangeCallback) -> EventHandlerFn {
    Box::new(move |event: notify::Result<Event>| {
        // Backend errors (queue overflow, a vanished root) carry no path: the periodic scan catches up.
        let Ok(event) = event else { return };
        for path in changed_paths(&event) {
            on_change(source_id.clone(), path);
        }
    })
}

fn watch_error(error: notify::Error) -> DomainError {
    let reason = match &error.kind {
        notify::ErrorKind::PathNotFound => "path_not_found",
        notify::ErrorKind::MaxFilesWatch => "max_files_watch",
        notify::ErrorKind::Io(_) => "io_error",
        notify::ErrorKind::WatchNotFound => "watch_not_found",
        notify::ErrorKind::InvalidConfig(_) => "invalid_config",
        _ => "generic",
    };
    let mut details = Map::new();
    details.insert("reason".into(), JsonValue::String(reason.into()));
    DomainError::new(FOLDER_WATCH_FAILED, "The backup folder cannot be watched", details)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::time::Duration;

    use notify::event::{CreateKind, ModifyKind, RenameMode};

    use super::*;

    fn event(kind: EventKind, paths: &[&str]) -> Event {
        let mut event = Event::new(kind);
        for path in paths {
            event = event.add_path(PathBuf::from(path));
        }
        event
    }

    #[test]
    fn opens_and_reads_are_ignored_but_writes_are_not() {
        assert!(is_ignored_event(&EventKind::Access(AccessKind::Open(AccessMode::Any))));
        assert!(is_ignored_event(&EventKind::Access(AccessKind::Close(
            AccessMode::Read
        ))));
        assert!(is_ignored_event(&EventKind::Access(AccessKind::Read)));
        assert!(!is_ignored_event(&EventKind::Access(AccessKind::Close(
            AccessMode::Write
        ))));
        assert!(!is_ignored_event(&EventKind::Create(CreateKind::File)));
    }

    #[test]
    fn renames_report_both_paths_and_skip_ignored_names() {
        let renamed = event(
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
            &["/p/a.jpg", "/p/b.jpg"],
        );
        assert_eq!(
            changed_paths(&renamed),
            vec!["/p/a.jpg".to_owned(), "/p/b.jpg".to_owned()]
        );
        let partial = event(EventKind::Create(CreateKind::File), &["/p/video.part", "/p/Thumbs.db"]);
        assert!(changed_paths(&partial).is_empty());
    }

    #[test]
    fn missing_folders_fail_with_a_domain_error() {
        let watcher = WatchdogFolderWatcher::default();
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let error = watcher
            .watch("src", missing.to_str().unwrap(), Arc::new(|_, _| {}))
            .unwrap_err();
        assert_eq!(error.code, FOLDER_WATCH_FAILED);
        assert!(watcher.watched().is_empty());
    }

    #[test]
    fn rewatching_the_same_path_is_a_no_op_and_unwatch_forgets_it() {
        let built = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&built);
        let factory: WatcherFactory = Box::new(move |handler| {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let watcher = notify::PollWatcher::new(handler, notify::Config::default())?;
            Ok(Box::new(watcher) as Box<dyn Watcher + Send>)
        });
        let watcher = WatchdogFolderWatcher::new(Some(factory));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap().to_owned();
        watcher.watch("src", &path, Arc::new(|_, _| {})).unwrap();
        watcher.watch("src", &path, Arc::new(|_, _| {})).unwrap();
        assert_eq!(built.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(watcher.watched(), vec![("src".to_owned(), path.clone())]);
        watcher.unwatch("src");
        watcher.unwatch("src");
        assert!(watcher.watched().is_empty());
        watcher.watch("src", &path, Arc::new(|_, _| {})).unwrap();
        watcher.stop();
        assert!(watcher.watched().is_empty());
    }

    #[test]
    fn reports_new_files_with_their_source() {
        let watcher = WatchdogFolderWatcher::default();
        let dir = tempfile::tempdir().unwrap();
        let (sender, receiver) = mpsc::channel::<(String, String)>();
        let sender = Mutex::new(sender);
        let on_change: FolderChangeCallback = Arc::new(move |source_id, path| {
            let _ = sender.lock().unwrap().send((source_id, path));
        });
        watcher
            .watch("photos", dir.path().to_str().unwrap(), on_change)
            .unwrap();
        let file = dir.path().join("new.jpg");
        std::fs::write(&file, b"jpeg").unwrap();
        let expected = file.to_string_lossy().into_owned();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut seen = false;
        while std::time::Instant::now() < deadline {
            if let Ok((source_id, path)) = receiver.recv_timeout(Duration::from_millis(200)) {
                assert_eq!(source_id, "photos");
                if path == expected {
                    seen = true;
                    break;
                }
            }
        }
        watcher.stop();
        assert!(seen, "no change reported for the new file");
    }
}
