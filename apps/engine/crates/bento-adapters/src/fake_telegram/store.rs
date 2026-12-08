//! Port of `bento/adapters/fake_telegram/store.py`.
//!
//! Multi-process primitives for the fake cloud: an exclusive lock file and atomic file replacement. The lock is an
//! OS file lock (`flock` on Unix, `LockFileEx` on Windows) on `<dir>/.lock`, so Python and Rust processes sharing a
//! fake-cloud directory exclude each other.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::thread::{self, ThreadId};
use std::time::Duration;

use serde_json::{Map, Value};

const RETRY_ATTEMPTS: usize = 50;
const RETRY_DELAY: Duration = Duration::from_millis(20);

struct LockState {
    owner: Option<ThreadId>,
    depth: usize,
    file: Option<File>,
}

/// Exclusive inter-process lock, re-entrant within a thread.
pub struct FileLock {
    path: PathBuf,
    state: Mutex<LockState>,
    released: Condvar,
}

/// Held while alive; the outermost guard of a thread releases the OS lock.
pub struct FileLockGuard<'a> {
    lock: &'a FileLock,
}

fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl FileLock {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            state: Mutex::new(LockState {
                owner: None,
                depth: 0,
                file: None,
            }),
            released: Condvar::new(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn hold(&self) -> io::Result<FileLockGuard<'_>> {
        let me = thread::current().id();
        let mut state = guard(&self.state);
        loop {
            match state.owner {
                Some(owner) if owner == me => {
                    state.depth += 1;
                    return Ok(FileLockGuard { lock: self });
                }
                Some(_) => {
                    state = self
                        .released
                        .wait(state)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
                None => break,
            }
        }
        state.owner = Some(me);
        state.depth = 1;
        drop(state);
        let opened = self.open_locked();
        let mut state = guard(&self.state);
        match opened {
            Ok(file) => {
                state.file = Some(file);
                Ok(FileLockGuard { lock: self })
            }
            Err(error) => {
                state.owner = None;
                state.depth = 0;
                self.released.notify_all();
                Err(error)
            }
        }
    }

    fn open_locked(&self) -> io::Result<File> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&self.path)?;
        file.lock()?;
        Ok(file)
    }
}

impl Drop for FileLockGuard<'_> {
    fn drop(&mut self) {
        let mut state = guard(&self.lock.state);
        state.depth = state.depth.saturating_sub(1);
        if state.depth == 0 {
            if let Some(file) = state.file.take() {
                let _ = file.unlock();
            }
            state.owner = None;
            self.lock.released.notify_all();
        }
    }
}

/// Windows refuses to replace or open a file another process is replacing; retry briefly.
fn with_retries<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut attempt = 0;
    loop {
        match operation() {
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied && attempt + 1 < RETRY_ATTEMPTS => {
                attempt += 1;
                thread::sleep(RETRY_DELAY);
            }
            other => return other,
        }
    }
}

/// Removes a staged file when dropped (`finally: staged.unlink(missing_ok=True)`).
pub struct TempFile(pub PathBuf);

impl TempFile {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn temp_path(directory: &Path, suffix: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(directory)?;
    Ok(directory.join(format!(".{}{}", uuid::Uuid::new_v4().simple(), suffix)))
}

pub fn replace(source: &Path, target: &Path) -> io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    with_retries(|| fs::rename(source, target))
}

/// The JSON object at `path`; None when the file is missing or does not hold an object.
pub fn read_json(path: &Path) -> io::Result<Option<Map<String, Value>>> {
    with_retries(|| match fs::read(path) {
        Ok(data) => match serde_json::from_slice::<Value>(&data) {
            Ok(Value::Object(map)) => Ok(Some(map)),
            Ok(_) => Ok(None),
            Err(error) => Err(io::Error::new(io::ErrorKind::InvalidData, error)),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    })
}

/// Compact UTF-8 JSON (`separators=(",", ":")`, `ensure_ascii=False`), replaced atomically.
pub fn write_json(path: &Path, payload: &Map<String, Value>) -> io::Result<()> {
    let data = serde_json::to_vec(payload).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    write_bytes(path, &data)
}

pub fn write_bytes(path: &Path, data: &[u8]) -> io::Result<()> {
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    let staged = TempFile(temp_path(directory, ".tmp")?);
    fs::write(staged.path(), data)?;
    replace(staged.path(), path)
}

pub fn copy_file(source: &Path, target: &Path) -> io::Result<()> {
    let directory = target.parent().unwrap_or_else(|| Path::new("."));
    let staged = TempFile(temp_path(directory, ".tmp")?);
    with_retries(|| fs::copy(source, staged.path()))?;
    replace(staged.path(), target)
}

/// `(st_mtime_ns, st_size, st_ino)`; None when the file is missing.
pub fn stat_signature(path: &Path) -> io::Result<Option<(i64, i64, i64)>> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mtime_ns = metadata
            .mtime()
            .saturating_mul(1_000_000_000)
            .saturating_add(metadata.mtime_nsec());
        Ok(Some((mtime_ns, metadata.size() as i64, metadata.ino() as i64)))
    }
    #[cfg(not(unix))]
    {
        let mtime_ns = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|elapsed| elapsed.as_nanos() as i64)
            .unwrap_or(0);
        Ok(Some((mtime_ns, metadata.len() as i64, 0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn json_round_trip_and_missing_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nested").join("cloud.json");
        assert_eq!(read_json(&path).unwrap(), None);
        let mut payload = Map::new();
        payload.insert("title".to_owned(), Value::from("Bóveda"));
        write_json(&path, &payload).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"title\":\"Bóveda\"}");
        assert_eq!(read_json(&path).unwrap(), Some(payload));
        fs::write(&path, b"[1, 2]").unwrap();
        assert_eq!(read_json(&path).unwrap(), None);
        let signature = stat_signature(&path).unwrap().unwrap();
        assert_eq!(signature.1, 6);
        assert_eq!(stat_signature(&directory.path().join("missing")).unwrap(), None);
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with('.'))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn copy_file_replaces_the_target() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("a.bin");
        let target = directory.path().join("out").join("b.bin");
        fs::write(&source, b"payload").unwrap();
        copy_file(&source, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"payload");
    }

    #[test]
    fn lock_is_reentrant_within_a_thread_and_exclusive_across_threads() {
        let directory = tempfile::tempdir().unwrap();
        let lock = Arc::new(FileLock::new(directory.path().join(".lock")));
        let inside = Arc::new(AtomicUsize::new(0));
        let outer = lock.hold().unwrap();
        let inner = lock.hold().unwrap();
        drop(inner);
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let lock = Arc::clone(&lock);
                let inside = Arc::clone(&inside);
                thread::spawn(move || {
                    for _ in 0..20 {
                        let _held = lock.hold().unwrap();
                        assert_eq!(inside.fetch_add(1, Ordering::SeqCst), 0);
                        let _again = lock.hold().unwrap();
                        inside.fetch_sub(1, Ordering::SeqCst);
                    }
                })
            })
            .collect();
        thread::sleep(Duration::from_millis(20));
        assert_eq!(inside.load(Ordering::SeqCst), 0);
        drop(outer);
        for handle in handles {
            handle.join().unwrap();
        }
    }
}
