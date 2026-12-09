//! `ModelStorePort` on the local filesystem.
//!
//! Layout under `<data_dir>/models`:
//!
//! ```text
//! <model_id>/<revision>/<file>            verified model file (atomically renamed from `.part`)
//! <model_id>/<revision>/<file>.part       download in progress (resumable)
//! <model_id>/<revision>/<file>.part.meta  resume metadata written by the downloader (ETag)
//! <model_id>/<revision>/<file>.verified   marker: size + mtime + sha256 of the last full verification
//! <model_id>/<revision>/LICENSE           license text shipped next to the file (Apache-2.0 §4)
//! <model_id>/<revision>/NOTICE            per-model notice (source pin, use-policy link), when known
//! ```
//!
//! `model_id`, `revision` and file names are validated by the domain (`ModelSpec`/`ModelFile`); paths are
//! checked again here so nothing outside the root is ever written or deleted.

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use bento_domain::errors::DomainError;
use bento_domain::file_io::sha256_file;
use bento_domain::smart_search::{ModelFile, ModelFileRole, ModelSpec};
use bento_ports::models::{InstalledModel, ModelStorePort};
use serde_json::{Map, Value, json};

pub const PART_SUFFIX: &str = ".part";
pub const META_SUFFIX: &str = ".part.meta";
pub const MARKER_SUFFIX: &str = ".verified";
pub const LICENSE_NAME: &str = "LICENSE";
pub const NOTICE_NAME: &str = "NOTICE";

const MODEL_PATH_ESCAPE: &str = "model_path_escape";

#[derive(Debug, Clone)]
pub struct FilesystemModelStore {
    root: PathBuf,
}

impl FilesystemModelStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    // -- paths ---------------------------------------------------------------------------

    pub fn revision_dir(&self, spec: &ModelSpec) -> Result<PathBuf, DomainError> {
        self.inside(self.root.join(&spec.model_id).join(&spec.revision))
    }

    pub fn path_for(&self, spec: &ModelSpec, file: &ModelFile) -> Result<PathBuf, DomainError> {
        self.inside(self.revision_dir(spec)?.join(&file.name))
    }

    pub fn part_path_for(&self, spec: &ModelSpec, file: &ModelFile) -> Result<PathBuf, DomainError> {
        let final_path = self.path_for(spec, file)?;
        Ok(with_suffix(&final_path, PART_SUFFIX))
    }

    pub fn partial_bytes(&self, spec: &ModelSpec, file: &ModelFile) -> i64 {
        match self.part_path_for(spec, file) {
            Ok(part) => size_of(&part),
            Err(_) => 0,
        }
    }

    // -- state ---------------------------------------------------------------------------

    /// Weights files whose verification marker still matches the file on disk.
    pub fn installed(&self) -> Vec<InstalledModel> {
        let mut found = Vec::new();
        if !self.root.is_dir() {
            return found;
        }
        for model_dir in sorted_real_dirs(&self.root) {
            for revision_dir in sorted_real_dirs(&model_dir) {
                let mut markers: Vec<PathBuf> = match fs::read_dir(&revision_dir) {
                    Ok(entries) => entries
                        .filter_map(|entry| entry.ok().map(|e| e.path()))
                        .filter(|path| {
                            path.file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|name| name.ends_with(MARKER_SUFFIX))
                        })
                        .collect(),
                    Err(_) => continue,
                };
                markers.sort();
                for marker in markers {
                    let Some(data) = read_marker(&marker) else { continue };
                    if data.get("role").and_then(Value::as_str) != Some(ModelFileRole::Weights.as_str()) {
                        continue;
                    }
                    let Some(final_path) = strip_suffix(&marker, MARKER_SUFFIX) else {
                        continue;
                    };
                    if marker_matches(&final_path, &data) {
                        let size_bytes = data.get("size_bytes").and_then(Value::as_i64).unwrap_or(0);
                        found.push(InstalledModel {
                            model_id: file_name_of(&model_dir),
                            revision: file_name_of(&revision_dir),
                            path: final_path,
                            size_bytes,
                        });
                    }
                }
            }
        }
        found
    }

    pub fn free_bytes(&self) -> i64 {
        let mut probe = self.root.clone();
        while !probe.exists() {
            match probe.parent() {
                Some(parent) if parent != probe => probe = parent.to_path_buf(),
                _ => break,
            }
        }
        fs4::available_space(&probe)
            .map(|free| i64::try_from(free).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }

    /// The weights file is complete and matches its pinned sha256.
    ///
    /// A full re-hash happens only when the size or mtime differs from the last verification marker.
    pub fn verify(&self, spec: &ModelSpec) -> bool {
        self.verify_file(spec, spec.weights())
    }

    pub fn verify_file(&self, spec: &ModelSpec, file: &ModelFile) -> bool {
        let Ok(final_path) = self.path_for(spec, file) else {
            return false;
        };
        let marker = with_suffix(&final_path, MARKER_SUFFIX);
        let Ok(metadata) = fs::metadata(&final_path) else {
            return false;
        };
        if i64::try_from(metadata.len()).unwrap_or(-1) != file.size_bytes {
            unlink(&marker);
            return false;
        }
        if let Some(data) = read_marker(&marker)
            && data.get("sha256").and_then(Value::as_str) == Some(file.sha256.as_str())
            && marker_matches(&final_path, &data)
        {
            return true;
        }
        match sha256_file(&final_path) {
            Ok(actual) if actual == file.sha256 => {}
            _ => {
                unlink(&marker);
                return false;
            }
        }
        write_marker(&marker, &final_path, file).is_ok()
    }

    // -- writes --------------------------------------------------------------------------

    pub fn ensure_dir(&self, spec: &ModelSpec) -> Result<PathBuf, DomainError> {
        let directory = self.revision_dir(spec)?;
        fs::create_dir_all(&directory).map_err(|err| io_error("Model directory could not be created", &err))?;
        Ok(directory)
    }

    /// Delete the `.part` file and its resume metadata; return the bytes freed.
    pub fn discard_partial(&self, spec: &ModelSpec, file: &ModelFile) -> i64 {
        let Ok(part) = self.part_path_for(spec, file) else {
            return 0;
        };
        let freed = size_of(&part);
        unlink(&part);
        if let Some(base) = strip_suffix(&part, PART_SUFFIX) {
            unlink(&with_suffix(&base, META_SUFFIX));
        }
        freed
    }

    pub fn write_license(
        &self,
        spec: &ModelSpec,
        license_text: &str,
        notice_text: Option<&str>,
    ) -> Result<(), DomainError> {
        let directory = self.ensure_dir(spec)?;
        write_text_atomic(&directory.join(LICENSE_NAME), license_text)
            .map_err(|err| io_error("Model license could not be written", &err))?;
        if let Some(notice) = notice_text.filter(|text| !text.is_empty()) {
            write_text_atomic(&directory.join(NOTICE_NAME), notice)
                .map_err(|err| io_error("Model notice could not be written", &err))?;
        }
        Ok(())
    }

    /// Delete everything stored for `spec`'s revision (final, partial, markers, license); return bytes freed.
    ///
    /// Files that cannot be deleted right now (Windows keeps a mapped file open) are skipped; the next
    /// `remove` deletes them.
    pub fn remove(&self, spec: &ModelSpec) -> i64 {
        let Ok(directory) = self.revision_dir(spec) else {
            return 0;
        };
        if !directory.exists() {
            return 0;
        }
        let mut entries: Vec<PathBuf> = walkdir::WalkDir::new(&directory)
            .min_depth(1)
            .follow_links(false)
            .into_iter()
            .filter_map(|entry| entry.ok().map(|e| e.into_path()))
            .collect();
        entries.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
        let mut freed = 0_i64;
        for path in entries {
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.file_type().is_symlink() || metadata.is_file() {
                let size = if metadata.file_type().is_symlink() {
                    0
                } else {
                    metadata.len() as i64
                };
                if fs::remove_file(&path).is_ok() {
                    freed += size;
                }
            } else if metadata.is_dir() {
                let _ = fs::remove_dir(&path);
            }
        }
        let _ = fs::remove_dir(&directory);
        if let Some(parent) = directory.parent() {
            let _ = fs::remove_dir(parent);
        }
        freed
    }

    fn inside(&self, path: PathBuf) -> Result<PathBuf, DomainError> {
        let root = resolve_lenient(&self.root);
        let resolved = resolve_lenient(&path);
        if resolved != root && !resolved.starts_with(&root) {
            return Err(DomainError {
                code: MODEL_PATH_ESCAPE.to_string(),
                message: "Model path escapes the models directory".to_string(),
                details: Map::new(),
            });
        }
        Ok(path)
    }
    pub fn remove_file(&self, spec: &ModelSpec, file: &ModelFile) -> i64 {
        let mut freed = 0_i64;
        if let Ok(final_path) = self.path_for(spec, file) {
            let marker = with_suffix(&final_path, MARKER_SUFFIX);
            for path in [final_path, marker] {
                if let Ok(meta) = fs::symlink_metadata(&path)
                    && meta.file_type().is_file()
                    && fs::remove_file(&path).is_ok()
                {
                    freed += meta.len() as i64;
                }
            }
        }
        if let Ok(part_path) = self.part_path_for(spec, file)
            && let Ok(meta) = fs::symlink_metadata(&part_path)
            && meta.file_type().is_file()
            && fs::remove_file(&part_path).is_ok()
        {
            freed += meta.len() as i64;
        }
        freed
    }
}

impl ModelStorePort for FilesystemModelStore {
    fn installed(&self) -> Result<Vec<InstalledModel>, DomainError> {
        Ok(FilesystemModelStore::installed(self))
    }

    fn path_for(&self, spec: &ModelSpec, file: &ModelFile) -> PathBuf {
        // The domain validates ids and names; an escape is only possible through a planted symlink. Such a
        // path is replaced by one inside the root that never holds a model, so nothing outside is touched.
        FilesystemModelStore::path_for(self, spec, file).unwrap_or_else(|_| self.root.join(".rejected"))
    }

    fn part_path_for(&self, spec: &ModelSpec, file: &ModelFile) -> PathBuf {
        FilesystemModelStore::part_path_for(self, spec, file)
            .unwrap_or_else(|_| self.root.join(format!(".rejected{PART_SUFFIX}")))
    }

    fn free_bytes(&self) -> Result<i64, DomainError> {
        Ok(FilesystemModelStore::free_bytes(self))
    }

    fn remove(&self, spec: &ModelSpec) -> Result<i64, DomainError> {
        Ok(FilesystemModelStore::remove(self, spec))
    }

    fn remove_file(&self, spec: &ModelSpec, file: &ModelFile) -> Result<i64, DomainError> {
        Ok(FilesystemModelStore::remove_file(self, spec, file))
    }

    fn verify(&self, spec: &ModelSpec) -> Result<bool, DomainError> {
        Ok(FilesystemModelStore::verify(self, spec))
    }

    fn verify_file(&self, spec: &ModelSpec, file: &ModelFile) -> Result<bool, DomainError> {
        Ok(FilesystemModelStore::verify_file(self, spec, file))
    }
}

// ---------------------------------------------------------------------------------------

fn io_error(message: &str, err: &std::io::Error) -> DomainError {
    let mut details = Map::new();
    details.insert("error".to_string(), Value::String(format!("{:?}", err.kind())));
    DomainError {
        code: "model_store_io".to_string(),
        message: message.to_string(),
        details,
    }
}

/// `path` with every existing prefix canonicalized (like `Path.resolve(strict=False)`).
pub(crate) fn resolve_lenient(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut existing = absolute.clone();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(canonical) = existing.canonicalize() {
            let mut out = canonical;
            for part in rest.iter().rev() {
                out.push(part);
            }
            return normalize(&out);
        }
        match (existing.file_name().map(|n| n.to_os_string()), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                existing = parent.to_path_buf();
            }
            _ => return normalize(&absolute),
        }
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn sorted_real_dirs(parent: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = match fs::read_dir(parent) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_type()
                    .map(|t| t.is_dir() && !t.is_symlink())
                    .unwrap_or(false)
            })
            .map(|entry| entry.path())
            .collect(),
        Err(_) => Vec::new(),
    };
    dirs.sort();
    dirs
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

fn strip_suffix(path: &Path, suffix: &str) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    let base = name.strip_suffix(suffix)?;
    Some(path.with_file_name(base))
}

fn size_of(path: &Path) -> i64 {
    fs::metadata(path).map(|m| m.len() as i64).unwrap_or(0)
}

fn unlink(path: &Path) {
    let _ = fs::remove_file(path);
}

fn mtime_ns(metadata: &fs::Metadata) -> Option<i64> {
    let modified = metadata.modified().ok()?;
    let since = modified.duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(since.as_nanos()).ok()
}

fn read_marker(marker: &Path) -> Option<Map<String, Value>> {
    let text = fs::read_to_string(marker).ok()?;
    match serde_json::from_str::<Value>(&text).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn marker_matches(final_path: &Path, data: &Map<String, Value>) -> bool {
    let Ok(metadata) = fs::metadata(final_path) else {
        return false;
    };
    let size_ok = data.get("size_bytes").and_then(Value::as_i64) == Some(metadata.len() as i64);
    let mtime_ok = match (data.get("mtime_ns").and_then(Value::as_i64), mtime_ns(&metadata)) {
        (Some(stored), Some(actual)) => stored == actual,
        _ => false,
    };
    size_ok && mtime_ok
}

fn write_marker(marker: &Path, final_path: &Path, file: &ModelFile) -> std::io::Result<()> {
    let metadata = fs::metadata(final_path)?;
    let payload = json!({
        "mtime_ns": mtime_ns(&metadata).unwrap_or(0),
        "name": file.name,
        "role": file.role.as_str(),
        "sha256": file.sha256,
        "size_bytes": metadata.len(),
    });
    write_text_atomic(marker, &payload.to_string())
}

pub(crate) fn write_text_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let temporary = with_suffix(path, ".tmp");
    {
        let mut handle = fs::File::create(&temporary)?;
        handle.write_all(text.as_bytes())?;
        handle.flush()?;
        handle.sync_all()?;
    }
    fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::smart_search::parse_manifest;
    use sha2::{Digest, Sha256};

    const MANIFEST: &str = include_str!("../../../bento-infrastructure/src/models/manifest.json");

    fn blob() -> Vec<u8> {
        (0..256 * 1024).map(|i| ((i * 7 + 13) % 251) as u8).collect()
    }

    fn tiny_spec(data: &[u8]) -> ModelSpec {
        let map = match serde_json::from_str::<Value>(MANIFEST).expect("json") {
            Value::Object(map) => map,
            _ => panic!("object"),
        };
        let (specs, _) = parse_manifest(&map).expect("manifest");
        let mut spec = specs.into_iter().next().expect("spec");
        let mut weights = spec.files[0].clone();
        weights.name = "tiny-model.gguf".to_string();
        weights.size_bytes = data.len() as i64;
        weights.sha256 = hex::encode(Sha256::digest(data));
        spec.files = vec![weights].into_iter().collect();
        spec
    }

    fn install(store: &FilesystemModelStore, data: &[u8]) -> PathBuf {
        let spec = tiny_spec(&blob());
        let final_path = store.path_for(&spec, spec.weights()).expect("path");
        fs::create_dir_all(final_path.parent().expect("parent")).expect("mkdir");
        fs::write(&final_path, data).expect("write");
        final_path
    }

    fn files_under(root: &Path) -> Vec<PathBuf> {
        walkdir::WalkDir::new(root)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .map(|e| e.into_path())
            .collect()
    }

    #[test]
    fn layout_is_model_revision_file_under_data_dir_models() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FilesystemModelStore::new(dir.path().join("models"));
        let spec = tiny_spec(&blob());
        let final_path = store.path_for(&spec, spec.weights()).expect("path");
        let part = store.part_path_for(&spec, spec.weights()).expect("part");
        assert_eq!(
            final_path,
            dir.path()
                .join("models")
                .join(&spec.model_id)
                .join(&spec.revision)
                .join("tiny-model.gguf")
        );
        assert_eq!(part, final_path.with_file_name("tiny-model.gguf.part"));
    }

    #[test]
    fn verify_writes_a_marker_then_trusts_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FilesystemModelStore::new(dir.path().join("models"));
        let data = blob();
        let spec = tiny_spec(&data);
        let final_path = install(&store, &data);
        assert!(store.verify(&spec));
        assert!(with_suffix(&final_path, MARKER_SUFFIX).exists());
        assert!(store.verify(&spec));
        let installed = store.installed();
        assert_eq!(installed.len(), 1);
        assert_eq!(installed[0].model_id, spec.model_id);
        assert_eq!(installed[0].size_bytes, data.len() as i64);
    }

    #[test]
    fn verify_hashes_once_then_trusts_the_size_and_mtime_marker() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FilesystemModelStore::new(dir.path().join("models"));
        let data = blob();
        let spec = tiny_spec(&data);
        let final_path = install(&store, &data);
        assert!(store.verify(&spec));
        // Same size and mtime but different bytes: a second verify trusts the marker instead of hashing again.
        let mtime = fs::metadata(&final_path).expect("meta").modified().expect("mtime");
        let mut other = data.clone();
        other[0] ^= 0xFF;
        fs::write(&final_path, &other).expect("rewrite");
        fs::File::options()
            .write(true)
            .open(&final_path)
            .expect("open")
            .set_modified(mtime)
            .expect("set mtime");
        assert!(store.verify(&spec));
        assert_eq!(store.installed()[0].model_id, spec.model_id);
        assert_eq!(store.installed()[0].size_bytes, data.len() as i64);
    }

    #[test]
    fn verify_rejects_a_wrong_or_changed_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FilesystemModelStore::new(dir.path().join("models"));
        let data = blob();
        let spec = tiny_spec(&data);
        let final_path = install(&store, &vec![0_u8; data.len()]);
        assert!(!store.verify(&spec));
        fs::write(&final_path, &data[..data.len() - 1]).expect("write");
        assert!(!store.verify(&spec));
        assert!(store.installed().is_empty());
    }

    #[test]
    fn verify_without_a_file_is_false() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FilesystemModelStore::new(dir.path().join("models"));
        assert!(!store.verify(&tiny_spec(&blob())));
        assert!(store.installed().is_empty());
    }

    #[test]
    fn remove_frees_every_byte_and_leaves_no_directories() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("models");
        let store = FilesystemModelStore::new(&root);
        let data = blob();
        let spec = tiny_spec(&data);
        install(&store, &data);
        assert!(store.verify(&spec));
        store
            .write_license(&spec, "Apache License\n", Some("notice\n"))
            .expect("license");
        let part = store.part_path_for(&spec, spec.weights()).expect("part");
        fs::write(&part, vec![b'x'; 1000]).expect("part");
        let expected: i64 = files_under(&root)
            .iter()
            .map(|p| fs::metadata(p).expect("meta").len() as i64)
            .sum();

        assert_eq!(store.remove(&spec), expected);
        assert!(files_under(&root).is_empty());
        assert!(!root.join(&spec.model_id).exists());
        assert_eq!(store.remove(&spec), 0);
    }

    #[test]
    fn discard_partial_keeps_the_final_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FilesystemModelStore::new(dir.path().join("models"));
        let data = blob();
        let spec = tiny_spec(&data);
        let final_path = install(&store, &data);
        let part = store.part_path_for(&spec, spec.weights()).expect("part");
        fs::write(&part, vec![b'x'; 10]).expect("part");
        fs::write(with_suffix(&part, ".meta"), "{}").expect("meta");

        assert_eq!(store.discard_partial(&spec, spec.weights()), 10);
        assert!(final_path.exists());
        assert!(!part.exists());
        assert!(!with_suffix(&part, ".meta").exists());
        assert_eq!(store.partial_bytes(&spec, spec.weights()), 0);
    }

    #[test]
    fn write_license_ships_the_text_next_to_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FilesystemModelStore::new(dir.path().join("models"));
        let spec = tiny_spec(&blob());
        store.write_license(&spec, "Apache License\n", None).expect("license");
        let directory = store.revision_dir(&spec).expect("dir");
        assert_eq!(
            fs::read_to_string(directory.join(LICENSE_NAME)).expect("read"),
            "Apache License\n"
        );
        assert!(!directory.join(NOTICE_NAME).exists());
    }

    #[test]
    fn free_bytes_probes_the_nearest_existing_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FilesystemModelStore::new(dir.path().join("not").join("yet").join("models"));
        assert!(store.free_bytes() > 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_root_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).expect("mkdir");
        let root = dir.path().join("models");
        fs::create_dir_all(&root).expect("mkdir");
        let spec = tiny_spec(&blob());
        std::os::unix::fs::symlink(&outside, root.join(&spec.model_id)).expect("symlink");
        let store = FilesystemModelStore::new(&root);
        assert_eq!(store.revision_dir(&spec).expect_err("escape").code, MODEL_PATH_ESCAPE);
    }
}
