//! Extracted Takeout folders. Symlinks are never followed, so nothing outside the folder is read.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};

use bento_domain::errors::DomainError;
use bento_ports::takeout::{REASON_ENTRY_NOT_FOUND, takeout_entry_error};

use super::{EntrySink, Source, io_error};

pub(super) fn list(source: &Source<'_>, sink: &mut EntrySink<'_>) -> Result<(), DomainError> {
    let walker = walkdir::WalkDir::new(source.path)
        .min_depth(1)
        .follow_links(false)
        .sort_by_file_name();
    for entry in walker {
        let Ok(entry) = entry else {
            // An unreadable directory: its files cannot be imported.
            sink.refuse();
            continue;
        };
        if !entry.file_type().is_file() {
            // Directories are walked; symlinks and special files are left out.
            continue;
        }
        let Some(path) = relative_entry_path(entry.relative_path()) else {
            sink.refuse();
            continue;
        };
        let Ok(metadata) = entry.metadata() else {
            sink.refuse();
            continue;
        };
        sink.push(path, metadata.len())?;
    }
    Ok(())
}

/// `/`-joined UTF-8 components, or `None`.
fn relative_entry_path(relative: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

pub(super) fn with_entry<T>(
    source: &Source<'_>,
    path: &str,
    f: impl FnOnce(&mut dyn Read, u64) -> Result<T, DomainError>,
) -> Result<T, DomainError> {
    let not_found = || takeout_entry_error(source.index, path, REASON_ENTRY_NOT_FOUND, "Takeout entry not found");
    // Check every component without following links: a symlinked directory or file inside the folder could point
    // anywhere.
    let mut full = PathBuf::from(source.path);
    let components: Vec<&str> = path.split('/').collect();
    for (position, part) in components.iter().enumerate() {
        full.push(part);
        let metadata = std::fs::symlink_metadata(&full).map_err(|_| not_found())?;
        let last = position + 1 == components.len();
        let expected = if last { metadata.is_file() } else { metadata.is_dir() };
        if metadata.file_type().is_symlink() || !expected {
            return Err(not_found());
        }
    }
    let file = File::open(&full).map_err(|error| io_error(source.index, path, &error))?;
    let declared = file
        .metadata()
        .map_err(|error| io_error(source.index, path, &error))?
        .len();
    let mut reader = BufReader::new(file);
    f(&mut reader, declared)
}
