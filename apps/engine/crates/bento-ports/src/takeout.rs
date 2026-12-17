//! Reading Google Takeout sources (`api/takeout-import-contract.md`, "Entries").
//!
//! `TakeoutArchivePort` is blocking (file IO, zip decompression): async callers wrap each call in
//! `tokio::task::spawn_blocking`.
//!
//! Errors are `DomainError`s:
//! - source problems: `validation_failed` with `details.reason` in [`SOURCE_ERROR_REASONS`] and `details.source_index`;
//! - entry problems: `content_unreadable` with `details.reason` in [`ENTRY_ERROR_REASONS`], `details.source_index` and
//!   `details.path`. They fail one item, never the whole import.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use bento_domain::errors::DomainError;
use bento_domain::imports::CONTENT_UNREADABLE;
use bento_domain::takeout_import::{TakeoutImport, TakeoutImportItem, TakeoutImportStatus, TakeoutItemError};

/// At most this many media and JSON entries across all the sources of one import (other files are not counted).
pub const MAX_TAKEOUT_ENTRIES: usize = bento_domain::takeout::MAX_ENTRIES;
/// Largest sidecar / `metadata.json` read with `read_small`.
pub const MAX_TAKEOUT_JSON_BYTES: u64 = bento_domain::takeout::MAX_JSON_BYTES;
/// Largest media entry `extract` accepts.
pub const MAX_TAKEOUT_MEDIA_BYTES: u64 = bento_domain::takeout::MAX_MEDIA_BYTES;

/// `details.reason` of source errors (`validation_failed`).
pub const REASON_NOT_ABSOLUTE: &str = "not_absolute";
pub const REASON_NOT_FOUND: &str = "not_found";
pub const REASON_UNREADABLE_ZIP: &str = "unreadable_zip";
pub const REASON_TOO_MANY_ENTRIES: &str = "too_many_entries";
/// `source_index` is not a position of `sources`.
pub const REASON_UNKNOWN_SOURCE: &str = "unknown_source";
/// The source variant cannot be opened on this platform.
pub const REASON_UNSUPPORTED_SOURCE: &str = "unsupported_source";
pub const SOURCE_ERROR_REASONS: &[&str] = &[
    REASON_NOT_ABSOLUTE,
    REASON_NOT_FOUND,
    REASON_UNREADABLE_ZIP,
    REASON_TOO_MANY_ENTRIES,
    REASON_UNKNOWN_SOURCE,
    REASON_UNSUPPORTED_SOURCE,
];

/// `details.reason` of entry errors (`content_unreadable`).
/// The path has `..`, `.` or empty components, is absolute, or holds NUL or a backslash.
pub const REASON_UNSAFE_PATH: &str = "unsafe_path";
pub const REASON_ENTRY_NOT_FOUND: &str = "entry_not_found";
/// The entry is larger than the limit of the call.
pub const REASON_TOO_LARGE: &str = "too_large";
/// The bytes read differ from the entry's declared size (truncated entry or zip bomb).
pub const REASON_SIZE_MISMATCH: &str = "size_mismatch";
/// Read/decompress failure (a failure writing the destination is `storage_unavailable` instead).
pub const REASON_IO: &str = "io";
/// `extract` stopped because its cancel flag was raised.
pub const REASON_CANCELLED: &str = "cancelled";
pub const ENTRY_ERROR_REASONS: &[&str] = &[
    REASON_UNSAFE_PATH,
    REASON_ENTRY_NOT_FOUND,
    REASON_TOO_LARGE,
    REASON_SIZE_MISMATCH,
    REASON_IO,
    REASON_CANCELLED,
];

/// Prefix of the Android document URIs a source may be (`content://<authority>/...`).
pub const CONTENT_URI_PREFIX: &str = "content://";

/// One source of an import.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeoutSourceRef {
    /// An absolute path to a `.zip` file or to an extracted folder.
    Path(PathBuf),
    /// An Android document (`content://` URI of a `.zip` the person picked with the system picker), opened through
    /// [`TakeoutDocumentOpener`] each time it is needed, so it can be read again after the process restarts.
    Document(String),
}

impl TakeoutSourceRef {
    pub fn path(path: impl Into<PathBuf>) -> Self {
        Self::Path(path.into())
    }

    /// The source a stored import names: a `content://` URI is a document, anything else a path.
    pub fn from_stored(text: &str) -> Self {
        if is_content_uri(text) {
            Self::Document(text.to_string())
        } else {
            Self::Path(PathBuf::from(text))
        }
    }
}

/// Whether `text` starts with `content://` (ASCII case-insensitive scheme).
pub fn is_content_uri(text: &str) -> bool {
    text.get(..CONTENT_URI_PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(CONTENT_URI_PREFIX))
}

/// Opens Android documents ([`TakeoutSourceRef::Document`]) for reading. Blocking.
///
/// The host only opens URIs the app holds a persisted read grant for, so a document can be opened again after a
/// process restart, and nothing else (the app's own files included) can be named this way.
pub trait TakeoutDocumentOpener: Send + Sync {
    /// A new read-only handle on the document; the caller owns and closes it. `NotFound` when the document is gone,
    /// `PermissionDenied` when the grant was revoked.
    fn open(&self, uri: &str) -> std::io::Result<std::fs::File>;
}

bento_domain::str_enum! {
    pub enum TakeoutSourceKind {
        Zip = "zip",
        Folder = "folder",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoutSourceInfo {
    /// A missing path is reported as `zip`.
    pub kind: TakeoutSourceKind,
    /// Files that `list` returns (directories, symlinks and refused paths excluded).
    pub entries: u64,
    /// Sum of the declared sizes of those files.
    pub total_bytes: u64,
    /// Files left out because their path is unsafe (see `REASON_UNSAFE_PATH`) or not UTF-8.
    pub refused_entries: u64,
    pub readable: bool,
    /// One of [`SOURCE_ERROR_REASONS`] when `readable` is false.
    pub problem: Option<String>,
}

/// A file inside a source, addressed by `(source_index, path)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TakeoutEntry {
    /// Position of the source in the import's `sources`.
    pub source_index: usize,
    /// `/`-separated, relative to the zip root or the folder.
    pub path: String,
    /// Declared (uncompressed) size.
    pub size_bytes: u64,
}

/// Reads Takeout zips and extracted folders. Blocking; safe to call from several threads at once.
pub trait TakeoutArchivePort: Send + Sync {
    /// One info per source, same order. Never fails for a single bad source: it is reported as `readable: false`.
    fn inspect(&self, sources: &[TakeoutSourceRef]) -> Result<Vec<TakeoutSourceInfo>, DomainError>;

    /// Every media and JSON file of every source (the only files a plan uses), in source order. Fails on the first
    /// unreadable source or past [`MAX_TAKEOUT_ENTRIES`] such files in total. Unsafe paths are left out.
    fn list(&self, sources: &[TakeoutSourceRef]) -> Result<Vec<TakeoutEntry>, DomainError>;

    /// The whole entry, refused (`too_large`) when it is larger than `max_bytes` (capped at
    /// [`MAX_TAKEOUT_JSON_BYTES`]).
    fn read_small(
        &self,
        sources: &[TakeoutSourceRef],
        source_index: usize,
        path: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, DomainError>;

    /// Streams the entry into `dest` (created or truncated) and returns the bytes written, which always equal the
    /// declared size: a shorter or longer stream fails with `size_mismatch`. Entries above
    /// [`MAX_TAKEOUT_MEDIA_BYTES`] fail with `too_large`. A failure writing `dest` (disk full) is
    /// `storage_unavailable` (`details.reason` `storage_full` when the disk is full). `cancel` is checked between
    /// buffers: once raised, the copy stops with [`REASON_CANCELLED`]. On failure `dest` may hold partial content;
    /// the caller removes it.
    fn extract(
        &self,
        sources: &[TakeoutSourceRef],
        source_index: usize,
        path: &str,
        dest: &Path,
        cancel: &AtomicBool,
    ) -> Result<u64, DomainError>;

    /// `Ok` when source `source_index` can still be opened, else its source error (`validation_failed`). Used after
    /// an entry failed to read, to tell a bad entry from a source that went away (disk unplugged).
    fn check_source(&self, sources: &[TakeoutSourceRef], source_index: usize) -> Result<(), DomainError> {
        let infos = self.inspect(sources)?;
        match infos.get(source_index) {
            Some(info) if info.readable => Ok(()),
            Some(info) => Err(takeout_source_error(
                source_index,
                info.problem.as_deref().unwrap_or(REASON_NOT_FOUND),
                "Takeout source cannot be read",
            )),
            None => Err(takeout_source_error(
                source_index,
                REASON_UNKNOWN_SOURCE,
                "Unknown Takeout source",
            )),
        }
    }

    /// Closes what the reader keeps open between calls (pooled zips), so the person can move, delete or eject the
    /// sources while no import runs. The next call opens them again.
    fn release(&self) {}

    /// Whether [`TakeoutSourceRef::Document`] sources can be opened here (Android, with the host bridge). Elsewhere
    /// they fail with [`REASON_UNSUPPORTED_SOURCE`].
    fn opens_documents(&self) -> bool {
        false
    }
}

/// Takeout imports and their items (device-local, never synced).
///
/// Writes are targeted so a batch running in the worker and a pause/cancel arriving over HTTP never overwrite each
/// other: the status only changes through [`TakeoutImportRepositoryPort::set_status`] (compare and set).
#[async_trait]
pub trait TakeoutImportRepositoryPort: Send + Sync {
    /// Stores the import and all its items in one transaction.
    async fn create(&self, import: &TakeoutImport, items: &[TakeoutImportItem]) -> Result<(), DomainError>;

    /// Stores the plan of an import that is `planning`, in one transaction: its `sources`, `total`, counters,
    /// `status`, `reason` and `finished_at` as given, and `items`. Returns false (and writes nothing) when the import
    /// is no longer `planning` (cancelled meanwhile).
    async fn store_plan(&self, import: &TakeoutImport, items: &[TakeoutImportItem]) -> Result<bool, DomainError>;

    /// Removes an import and its items (a start whose planning failed).
    async fn delete(&self, import_id: &str) -> Result<(), DomainError>;

    async fn get(&self, import_id: &str) -> Result<Option<TakeoutImport>, DomainError>;

    /// Newest first.
    async fn list(&self, limit: usize) -> Result<Vec<TakeoutImport>, DomainError>;

    /// Imports in one of `statuses`, newest first.
    async fn with_status(&self, statuses: &[TakeoutImportStatus]) -> Result<Vec<TakeoutImport>, DomainError>;

    /// Moves the import to `to` when its status is one of `from`; returns whether it moved. `finished_at` and
    /// `reason` are written as given (None clears them); `current` is cleared unless `to` is `importing`.
    #[allow(clippy::too_many_arguments)]
    async fn set_status(
        &self,
        import_id: &str,
        from: &[TakeoutImportStatus],
        to: TakeoutImportStatus,
        reason: Option<&str>,
        finished_at: Option<DateTime<Utc>>,
        at: DateTime<Utc>,
    ) -> Result<bool, DomainError>;

    /// Failed items back to `pending` (error cleared, attempts reset), taking them off the `failed` counter.
    /// Returns how many.
    async fn retry_failed(&self, import_id: &str, at: DateTime<Utc>) -> Result<u64, DomainError>;

    /// Replaces the album title → album id map.
    async fn set_albums(
        &self,
        import_id: &str,
        albums: &BTreeMap<String, String>,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError>;

    /// Open items (`pending` or `importing`) in plan order.
    async fn open_items(&self, import_id: &str, limit: usize) -> Result<Vec<TakeoutImportItem>, DomainError>;

    /// Writes an item's status, asset, error and attempts; a settled status also bumps the import's counter.
    /// `current` is written to the import only while it is `importing` (a pause or cancel cleared it).
    async fn record_item(
        &self,
        import_id: &str,
        item: &TakeoutImportItem,
        current: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError>;

    /// The first `limit` failed items, in plan order.
    async fn errors(&self, import_id: &str, limit: usize) -> Result<Vec<TakeoutItemError>, DomainError>;
}

/// Whether `path` is an acceptable entry path: relative, `/`-separated, no empty, `.` or `..` components, no NUL, no
/// backslash, no drive prefix (`C:`).
pub fn is_safe_entry_path(path: &str) -> bool {
    if path.is_empty() || path.contains('\0') || path.contains('\\') || path.starts_with('/') {
        return false;
    }
    let first = path.split('/').next().unwrap_or_default().as_bytes();
    if first.len() == 2 && first[0].is_ascii_alphabetic() && first[1] == b':' {
        return false;
    }
    path.split('/')
        .all(|component| !component.is_empty() && component != "." && component != "..")
}

/// `validation_failed` for a source.
pub fn takeout_source_error(source_index: usize, reason: &str, message: impl Into<String>) -> DomainError {
    DomainError::validation_failed(
        message,
        bento_domain::details! {"reason" => reason, "source_index" => source_index},
    )
}

/// `content_unreadable` for an entry.
pub fn takeout_entry_error(source_index: usize, path: &str, reason: &str, message: impl Into<String>) -> DomainError {
    DomainError::new(
        CONTENT_UNREADABLE,
        message,
        bento_domain::details! {"reason" => reason, "source_index" => source_index, "path" => path},
    )
}

/// `details.reason` of an error built by [`takeout_source_error`] or [`takeout_entry_error`].
pub fn takeout_error_reason(error: &DomainError) -> Option<&str> {
    error.details.get("reason").and_then(|value| value.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_entry_paths() {
        for path in [
            "a.jpg",
            "Takeout/Google Fotos/Año 2019/niño.jpg",
            "a/b/c.json",
            "..a/b..",
            "a/.hidden",
        ] {
            assert!(is_safe_entry_path(path), "{path}");
        }
        for path in [
            "",
            "/etc/passwd",
            "../evil",
            "a/../../evil",
            "a/..",
            "./a",
            "a//b",
            "a/",
            "a\\b",
            "a\0b",
            "C:/x",
            "c:",
        ] {
            assert!(!is_safe_entry_path(path), "{path:?}");
        }
    }

    #[test]
    fn stored_sources() {
        assert_eq!(
            TakeoutSourceRef::from_stored("content://com.android.providers.downloads.documents/document/12"),
            TakeoutSourceRef::Document("content://com.android.providers.downloads.documents/document/12".into())
        );
        assert!(is_content_uri("CONTENT://a/b"));
        assert_eq!(
            TakeoutSourceRef::from_stored("/home/a/takeout.zip"),
            TakeoutSourceRef::path("/home/a/takeout.zip")
        );
        assert!(!is_content_uri("/content://x") && !is_content_uri("content:/"));
    }

    #[test]
    fn error_reasons() {
        let error = takeout_entry_error(1, "a.jpg", REASON_SIZE_MISMATCH, "Size mismatch");
        assert_eq!(error.code, CONTENT_UNREADABLE);
        assert_eq!(takeout_error_reason(&error), Some(REASON_SIZE_MISMATCH));
        let error = takeout_source_error(0, REASON_NOT_FOUND, "Missing");
        assert!(error.is(bento_domain::errors::VALIDATION_FAILED));
        assert_eq!(takeout_error_reason(&error), Some(REASON_NOT_FOUND));
    }
}
