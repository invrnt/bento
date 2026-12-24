//! Also holds the small filesystem helpers the storage and backup adapters share (paths,
//! temporary files and blocking work off the runtime).
pub mod cache;
pub mod local_blob_store;
pub mod maintenance;
pub mod orphan_sweep;
pub mod stream_chunks;
pub mod telegram_vault_blob_store;

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};

use bento_domain::errors::DomainError;
use serde_json::Map;

/// `asyncio.to_thread(f)`: run blocking IO off the async runtime.
pub(crate) async fn to_thread<T, F>(f: F) -> Result<T, DomainError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f).await.map_err(|err| DomainError {
        code: "internal_error".to_owned(),
        message: format!("Background task failed: {err}"),
        details: Map::new(),
    })
}

/// Free bytes of the disk that holds `path` (or its closest existing parent); `None` when the system does not say.
pub fn free_bytes(path: &Path) -> Option<i64> {
    let mut probe = path;
    while !probe.exists() {
        match probe.parent() {
            Some(parent) => probe = parent,
            None => break,
        }
    }
    let free = fs4::available_space(probe).ok()?;
    Some(i64::try_from(free).unwrap_or(i64::MAX))
}

/// `Path.resolve()` (non-strict): absolute, symlinks of the existing prefix resolved, `.`/`..` collapsed.
pub(crate) fn resolve_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut current = PathBuf::new();
    let mut exists = true;
    for component in absolute.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => current.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                current.pop();
            }
            Component::Normal(part) => {
                current.push(part);
                if exists {
                    match std::fs::canonicalize(&current) {
                        Ok(resolved) => current = resolved,
                        Err(_) => exists = false,
                    }
                }
            }
        }
    }
    current
}

/// `PurePath.is_relative_to` on already resolved paths.
pub(crate) fn is_relative_to(path: &Path, base: &Path) -> bool {
    path.starts_with(base)
}

fn temp_name(prefix: &str, suffix: &str) -> OsString {
    let token = uuid::Uuid::new_v4().simple().to_string();
    OsString::from(format!("{prefix}{}{suffix}", &token[..16]))
}

/// `tempfile.mkstemp(prefix=..., suffix=..., dir=...)`: a new, empty, exclusively created file.
pub(crate) fn make_temp_file(dir: &Path, prefix: &str, suffix: &str) -> io::Result<(File, PathBuf)> {
    for _ in 0..64 {
        let path = dir.join(temp_name(prefix, suffix));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "No usable temporary file name found",
    ))
}

/// `tempfile.mkdtemp(prefix=..., dir=...)`.
pub(crate) fn make_temp_dir(dir: &Path, prefix: &str) -> io::Result<PathBuf> {
    for _ in 0..64 {
        let path = dir.join(temp_name(prefix, ""));
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "No usable temporary directory name found",
    ))
}

/// A temp path deleted on drop (`NamedTemporaryFile(delete=False)` + `unlink(missing_ok=True)` in `finally`).
pub(crate) struct TempPath {
    path: PathBuf,
}

impl TempPath {
    pub(crate) fn create(dir: &Path, prefix: &str, suffix: &str) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let (_, path) = make_temp_file(dir, prefix, suffix)?;
        Ok(Self { path })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_path_collapses_parents_and_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        assert_eq!(resolve_path(&root.join("a/b/../b/./")), root.join("a/b"));
        assert_eq!(resolve_path(&root.join("a/missing/../x")), root.join("a/x"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("a"), root.join("link")).unwrap();
            assert_eq!(resolve_path(&root.join("link/b")), root.join("a/b"));
        }
    }

    #[test]
    fn free_space_is_read_from_the_closest_folder_that_exists() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(free_bytes(&tmp.path().join("not/yet/here")).unwrap() > 0);
    }

    #[test]
    fn temp_path_is_removed_on_drop() {
        let tmp = tempfile::tempdir().unwrap();
        let kept;
        {
            let temp = TempPath::create(&tmp.path().join("nested"), "blob-", ".bcipher").unwrap();
            kept = temp.path().to_path_buf();
            assert!(kept.is_file());
            assert!(kept.file_name().unwrap().to_string_lossy().starts_with("blob-"));
            assert!(kept.extension().unwrap() == "bcipher");
        }
        assert!(!kept.exists());
    }
}
