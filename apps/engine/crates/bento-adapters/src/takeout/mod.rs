//! Google Takeout sources: zip files and extracted folders (`api/takeout-import-contract.md`, "Entries").

mod folder;
mod zip;

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::Arc;

use bento_domain::errors::DomainError;
use bento_ports::takeout::{
    MAX_TAKEOUT_ENTRIES, MAX_TAKEOUT_JSON_BYTES, MAX_TAKEOUT_MEDIA_BYTES, REASON_IO, REASON_NOT_ABSOLUTE,
    REASON_NOT_FOUND, REASON_SIZE_MISMATCH, REASON_TOO_LARGE, REASON_TOO_MANY_ENTRIES, REASON_UNKNOWN_SOURCE,
    REASON_UNSAFE_PATH, REASON_UNSUPPORTED_SOURCE, TakeoutArchivePort, TakeoutDocumentOpener, TakeoutEntry,
    TakeoutSourceInfo, TakeoutSourceKind, TakeoutSourceRef, is_safe_entry_path, takeout_entry_error,
    takeout_error_reason, takeout_source_error,
};

use self::zip::ZipPool;

const COPY_BUFFER_BYTES: usize = 256 * 1024;

/// Reads Takeout zips in place (no unzipping) and extracted folders (symlinks are never followed).
///
/// Zips are opened per call; a small pool keeps parsed archives so per-item reads of a large zip do not re-read its
/// central directory. Each archive is used by one call at a time, so concurrent calls are safe. Android documents
/// (`content://` zips) are opened through the [`TakeoutDocumentOpener`] given with [`Self::with_documents`].
pub struct TakeoutArchiveReader {
    zips: ZipPool,
    max_entries: usize,
    documents: Option<Arc<dyn TakeoutDocumentOpener>>,
}

impl Default for TakeoutArchiveReader {
    fn default() -> Self {
        Self::new()
    }
}

impl TakeoutArchiveReader {
    pub fn new() -> Self {
        Self {
            zips: ZipPool::default(),
            max_entries: MAX_TAKEOUT_ENTRIES,
            documents: None,
        }
    }

    /// Reads [`TakeoutSourceRef::Document`] sources (always zips) through `opener`.
    pub fn with_documents(mut self, opener: Arc<dyn TakeoutDocumentOpener>) -> Self {
        self.documents = Some(opener);
        self
    }

    /// Lowers the entry limit (tests).
    pub fn with_max_entries(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries;
        self
    }

    fn entry_limit(&self) -> usize {
        self.max_entries.min(MAX_TAKEOUT_ENTRIES)
    }
}

/// Where a resolved source is read from.
enum Location<'a> {
    Path(&'a Path),
    Document {
        uri: &'a str,
        opener: &'a dyn TakeoutDocumentOpener,
    },
}

/// A resolved source.
struct Source<'a> {
    index: usize,
    location: Location<'a>,
    kind: TakeoutSourceKind,
}

fn resolve<'a>(
    sources: &'a [TakeoutSourceRef],
    index: usize,
    documents: Option<&'a dyn TakeoutDocumentOpener>,
) -> Result<Source<'a>, DomainError> {
    let Some(source) = sources.get(index) else {
        return Err(takeout_source_error(
            index,
            REASON_UNKNOWN_SOURCE,
            "Unknown Takeout source",
        ));
    };
    match source {
        TakeoutSourceRef::Path(path) => {
            if !path.is_absolute() {
                return Err(takeout_source_error(
                    index,
                    REASON_NOT_ABSOLUTE,
                    "Takeout source path is not absolute",
                ));
            }
            let metadata = std::fs::metadata(path)
                .map_err(|_| takeout_source_error(index, REASON_NOT_FOUND, "Takeout source not found"))?;
            let kind = if metadata.is_dir() {
                TakeoutSourceKind::Folder
            } else if metadata.is_file() {
                TakeoutSourceKind::Zip
            } else {
                return Err(takeout_source_error(
                    index,
                    REASON_NOT_FOUND,
                    "Takeout source is not a file or folder",
                ));
            };
            Ok(Source {
                index,
                location: Location::Path(path),
                kind,
            })
        }
        TakeoutSourceRef::Document(uri) => {
            let Some(opener) = documents else {
                return Err(takeout_source_error(
                    index,
                    REASON_UNSUPPORTED_SOURCE,
                    "Takeout documents cannot be opened here",
                ));
            };
            Ok(Source {
                index,
                location: Location::Document { uri, opener },
                kind: TakeoutSourceKind::Zip,
            })
        }
    }
}

/// Collects entries while enforcing the per-import entry limit.
struct EntrySink<'a> {
    entries: &'a mut Vec<TakeoutEntry>,
    limit: usize,
    source_index: usize,
    total_bytes: u64,
    refused: u64,
    /// `inspect` counts without keeping entries.
    keep: bool,
    count: usize,
}

impl EntrySink<'_> {
    fn push(&mut self, path: String, size_bytes: u64) -> Result<(), DomainError> {
        if !is_safe_entry_path(&path) {
            self.refused += 1;
            return Ok(());
        }
        if self.count >= self.limit {
            return Err(takeout_source_error(
                self.source_index,
                REASON_TOO_MANY_ENTRIES,
                "Takeout has too many entries",
            ));
        }
        self.count += 1;
        self.total_bytes = self.total_bytes.saturating_add(size_bytes);
        if self.keep {
            self.entries.push(TakeoutEntry {
                source_index: self.source_index,
                path,
                size_bytes,
            });
        }
        Ok(())
    }

    fn refuse(&mut self) {
        self.refused += 1;
    }
}

impl TakeoutArchiveReader {
    fn walk(&self, source: &Source<'_>, sink: &mut EntrySink<'_>) -> Result<(), DomainError> {
        match (&source.location, source.kind) {
            (Location::Path(root), TakeoutSourceKind::Folder) => folder::list(root, sink),
            _ => self.zips.list(source, sink),
        }
    }

    /// Runs `f` over the entry's reader and declared size.
    fn with_entry<T>(
        &self,
        sources: &[TakeoutSourceRef],
        source_index: usize,
        path: &str,
        f: impl FnOnce(&mut dyn Read, u64) -> Result<T, DomainError>,
    ) -> Result<T, DomainError> {
        let source = resolve(sources, source_index, self.documents.as_deref())?;
        if !is_safe_entry_path(path) {
            return Err(takeout_entry_error(
                source_index,
                path,
                REASON_UNSAFE_PATH,
                "Unsafe Takeout entry path",
            ));
        }
        match (&source.location, source.kind) {
            (Location::Path(root), TakeoutSourceKind::Folder) => folder::with_entry(source.index, root, path, f),
            _ => self.zips.with_entry(&source, path, f),
        }
    }
}

impl TakeoutArchivePort for TakeoutArchiveReader {
    fn inspect(&self, sources: &[TakeoutSourceRef]) -> Result<Vec<TakeoutSourceInfo>, DomainError> {
        let mut infos = Vec::with_capacity(sources.len());
        for index in 0..sources.len() {
            let source = match resolve(sources, index, self.documents.as_deref()) {
                Ok(source) => source,
                Err(error) => {
                    infos.push(unreadable(TakeoutSourceKind::Zip, &error));
                    continue;
                }
            };
            let mut entries = Vec::new();
            let mut sink = EntrySink {
                entries: &mut entries,
                // One past the limit so `list` reports the overflow; `inspect` only counts.
                limit: self.entry_limit().saturating_add(1),
                source_index: index,
                total_bytes: 0,
                refused: 0,
                keep: false,
                count: 0,
            };
            let result = self.walk(&source, &mut sink);
            let info = TakeoutSourceInfo {
                kind: source.kind,
                entries: sink.count as u64,
                total_bytes: sink.total_bytes,
                refused_entries: sink.refused,
                readable: true,
                problem: None,
            };
            match result {
                Ok(()) => infos.push(info),
                Err(error) if takeout_error_reason(&error) == Some(REASON_TOO_MANY_ENTRIES) => infos.push(info),
                Err(error) => infos.push(unreadable(source.kind, &error)),
            }
        }
        Ok(infos)
    }

    fn list(&self, sources: &[TakeoutSourceRef]) -> Result<Vec<TakeoutEntry>, DomainError> {
        let mut entries = Vec::new();
        let limit = self.entry_limit();
        for index in 0..sources.len() {
            let source = resolve(sources, index, self.documents.as_deref())?;
            let mut sink = EntrySink {
                limit,
                count: entries.len(),
                entries: &mut entries,
                source_index: index,
                total_bytes: 0,
                refused: 0,
                keep: true,
            };
            self.walk(&source, &mut sink)?;
        }
        Ok(entries)
    }

    fn read_small(
        &self,
        sources: &[TakeoutSourceRef],
        source_index: usize,
        path: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, DomainError> {
        let max_bytes = max_bytes.min(MAX_TAKEOUT_JSON_BYTES);
        self.with_entry(sources, source_index, path, |reader, declared| {
            if declared > max_bytes {
                return Err(takeout_entry_error(
                    source_index,
                    path,
                    REASON_TOO_LARGE,
                    "Takeout entry too large",
                ));
            }
            let mut bytes = Vec::with_capacity(declared as usize);
            let mut limited = reader.take(declared + 1);
            limited
                .read_to_end(&mut bytes)
                .map_err(|error| io_error(source_index, path, &error))?;
            check_size(source_index, path, bytes.len() as u64, declared)?;
            Ok(bytes)
        })
    }

    fn extract(
        &self,
        sources: &[TakeoutSourceRef],
        source_index: usize,
        path: &str,
        dest: &Path,
    ) -> Result<u64, DomainError> {
        self.with_entry(sources, source_index, path, |reader, declared| {
            if declared > MAX_TAKEOUT_MEDIA_BYTES {
                return Err(takeout_entry_error(
                    source_index,
                    path,
                    REASON_TOO_LARGE,
                    "Takeout entry too large",
                ));
            }
            let mut output = File::create(dest).map_err(|error| io_error(source_index, path, &error))?;
            // One byte past the declared size is enough to detect an entry that inflates beyond it.
            let written = copy_streaming(&mut reader.take(declared + 1), &mut output)
                .map_err(|error| io_error(source_index, path, &error))?;
            check_size(source_index, path, written, declared)?;
            output.flush().map_err(|error| io_error(source_index, path, &error))?;
            Ok(written)
        })
    }

    fn opens_documents(&self) -> bool {
        self.documents.is_some()
    }
}

fn unreadable(kind: TakeoutSourceKind, error: &DomainError) -> TakeoutSourceInfo {
    TakeoutSourceInfo {
        kind,
        entries: 0,
        total_bytes: 0,
        refused_entries: 0,
        readable: false,
        problem: takeout_error_reason(error).map(str::to_string),
    }
}

fn copy_streaming(reader: &mut dyn Read, writer: &mut dyn Write) -> io::Result<u64> {
    let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
    let mut total = 0u64;
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => return Ok(total),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        writer.write_all(&buffer[..read])?;
        total += read as u64;
    }
}

fn check_size(source_index: usize, path: &str, actual: u64, declared: u64) -> Result<(), DomainError> {
    if actual == declared {
        return Ok(());
    }
    let mut error = takeout_entry_error(source_index, path, REASON_SIZE_MISMATCH, "Takeout entry size mismatch");
    error.details.insert("declared_bytes".into(), declared.into());
    Err(error)
}

fn io_error(source_index: usize, path: &str, error: &io::Error) -> DomainError {
    // The zip crate stops an entry that inflates past its declared size with this `InvalidData` error.
    if error.kind() == io::ErrorKind::InvalidData && error.to_string().contains("larger than its declared") {
        return takeout_entry_error(source_index, path, REASON_SIZE_MISMATCH, "Takeout entry size mismatch");
    }
    takeout_entry_error(
        source_index,
        path,
        REASON_IO,
        format!("Takeout entry unreadable: {error}"),
    )
}

#[cfg(test)]
mod tests;
