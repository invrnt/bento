//! Zip sources, read in place.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::PathBuf;
use std::time::SystemTime;

use parking_lot::Mutex;
use zip::ZipArchive;

use bento_domain::errors::DomainError;
use bento_ports::takeout::{
    REASON_ENTRY_NOT_FOUND, REASON_NOT_FOUND, REASON_UNREADABLE_ZIP, takeout_entry_error, takeout_source_error,
};

use super::{EntrySink, Location, Source, io_error};

/// Parsed archives kept between calls.
const POOL_CAPACITY: usize = 8;

type Archive = ZipArchive<BufReader<File>>;

/// Identifies one version of a zip on disk: a replaced or rewritten file is parsed again.
///
/// A document (`content://`) has no cheap way to be checked without opening it: its parsed archive keeps the open
/// descriptor, so it reads the bytes it was opened on until it leaves the pool.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Fingerprint {
    Path {
        path: PathBuf,
        len: u64,
        modified: Option<SystemTime>,
    },
    Document(String),
}

impl Fingerprint {
    /// Same source, maybe another version of it.
    fn same_source(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Path { path: a, .. }, Self::Path { path: b, .. }) => a == b,
            (Self::Document(a), Self::Document(b)) => a == b,
            _ => false,
        }
    }
}

/// Idle parsed archives. A call takes one out (or opens a new one) and gives it back when done, so an archive is
/// never shared between threads.
#[derive(Default)]
pub(super) struct ZipPool {
    idle: Mutex<Vec<(Fingerprint, Archive)>>,
}

impl ZipPool {
    fn checkout(&self, source: &Source<'_>) -> Result<(Fingerprint, Archive), DomainError> {
        let fingerprint = match source.location {
            Location::Path(path) => {
                let metadata = std::fs::metadata(path)
                    .map_err(|_| takeout_source_error(source.index, REASON_NOT_FOUND, "Takeout source not found"))?;
                Fingerprint::Path {
                    path: path.to_path_buf(),
                    len: metadata.len(),
                    modified: metadata.modified().ok(),
                }
            }
            Location::Document { uri, .. } => Fingerprint::Document(uri.to_string()),
        };
        {
            let mut idle = self.idle.lock();
            idle.retain(|(cached, _)| !cached.same_source(&fingerprint) || *cached == fingerprint);
            if let Some(position) = idle.iter().position(|(cached, _)| *cached == fingerprint) {
                return Ok(idle.swap_remove(position));
            }
        }
        let file = match source.location {
            Location::Path(path) => File::open(path),
            Location::Document { uri, opener } => opener.open(uri),
        }
        .map_err(|_| takeout_source_error(source.index, REASON_NOT_FOUND, "Takeout source not readable"))?;
        // A document can be a pipe or a socket (a streaming provider): only a regular file can be read in place.
        if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
            return Err(takeout_source_error(
                source.index,
                REASON_UNREADABLE_ZIP,
                "Takeout source is not a regular file",
            ));
        }
        let archive = ZipArchive::new(BufReader::new(file))
            .map_err(|_| takeout_source_error(source.index, REASON_UNREADABLE_ZIP, "Takeout zip is unreadable"))?;
        Ok((fingerprint, archive))
    }

    fn checkin(&self, fingerprint: Fingerprint, archive: Archive) {
        let mut idle = self.idle.lock();
        if idle.len() >= POOL_CAPACITY {
            idle.remove(0);
        }
        idle.push((fingerprint, archive));
    }

    pub(super) fn list(&self, source: &Source<'_>, sink: &mut EntrySink<'_>) -> Result<(), DomainError> {
        let (fingerprint, archive) = self.checkout(source)?;
        let result = list_archive(&archive, sink);
        self.checkin(fingerprint, archive);
        result
    }

    pub(super) fn with_entry<T>(
        &self,
        source: &Source<'_>,
        path: &str,
        f: impl FnOnce(&mut dyn Read, u64) -> Result<T, DomainError>,
    ) -> Result<T, DomainError> {
        let (fingerprint, mut archive) = self.checkout(source)?;
        let result = read_entry(&mut archive, source.index, path, f);
        // A failed read can leave the reader anywhere; ZipArchive seeks before every entry, so it stays reusable.
        // A document that failed to read is opened again next time (its provider may have lost it).
        if result.is_ok() || matches!(fingerprint, Fingerprint::Path { .. }) {
            self.checkin(fingerprint, archive);
        }
        result
    }
}

fn list_archive(archive: &Archive, sink: &mut EntrySink<'_>) -> Result<(), DomainError> {
    for index in 0..archive.len() {
        let Ok(entry) = archive.by_index_data(index) else {
            sink.refuse();
            continue;
        };
        if entry.is_dir() {
            continue;
        }
        if entry.is_symlink() || !entry.is_file() {
            sink.refuse();
            continue;
        }
        let Ok(name) = entry.name() else {
            sink.refuse();
            continue;
        };
        let name = name.into_owned();
        sink.push(name, entry.size())?;
    }
    Ok(())
}

fn read_entry<T>(
    archive: &mut Archive,
    source_index: usize,
    path: &str,
    f: impl FnOnce(&mut dyn Read, u64) -> Result<T, DomainError>,
) -> Result<T, DomainError> {
    let not_found = || takeout_entry_error(source_index, path, REASON_ENTRY_NOT_FOUND, "Takeout entry not found");
    let index = match archive.index_for_name(path) {
        Some(index) => index,
        // Names that are not UTF-8 (CP437) are listed decoded.
        None => (0..archive.len())
            .find(|&index| {
                archive
                    .name_for_index(index)
                    .and_then(Result::ok)
                    .is_some_and(|name| name == path)
            })
            .ok_or_else(not_found)?,
    };
    let mut file = archive
        .by_index(index)
        .map_err(|error| io_error(source_index, path, &error.into()))?;
    if !file.is_file() || file.is_symlink() {
        return Err(not_found());
    }
    let declared = file.size();
    f(&mut file, declared)
}
