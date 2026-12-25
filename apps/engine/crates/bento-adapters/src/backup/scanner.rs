//! Filesystem scanning for folder backup; hidden/system/temp files, developer bulk and `.gitignore`d paths
//! (`bento_domain::dev_content`) skipped, symlinks never followed.

use std::collections::HashSet;
use std::io;
use std::path::{Component, Path, PathBuf};

use bento_domain::dev_content::{GITIGNORE, IgnoreRules, MAX_GITIGNORE_BYTES, dev_folder_reason};
use bento_domain::file_io::sha256_file;
use bento_ports::backup::{PathInfo, ScannedFile};

pub const IGNORED_NAMES: [&str; 7] = [
    "desktop.ini",
    "thumbs.db",
    "ehthumbs.db",
    "$recycle.bin",
    "system volume information",
    "lost+found",
    "icon\r",
];
pub const IGNORED_PATTERNS: [&str; 11] = [
    "~$*",
    "*.tmp",
    "*.temp",
    "*.part",
    "*.partial",
    "*.crdownload",
    "*.download",
    "*.swp",
    "*.swx",
    "*~",
    ".~lock.*#",
];
#[cfg(windows)]
const WINDOWS_SKIP_ATTRIBUTES: u32 = 0x2 | 0x4; // FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM

/// `ValueError` raised by `LocalFolderScanner.inspect` for malformed input.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScannerError {
    #[error("Backup folders must be absolute paths")]
    NotAbsolute,
    #[error("Invalid path")]
    InvalidPath,
}

pub fn is_ignored_name(name: &str) -> bool {
    let lowered = name.to_lowercase();
    if name.is_empty() || name.starts_with('.') || IGNORED_NAMES.contains(&lowered.as_str()) {
        return true;
    }
    IGNORED_PATTERNS.iter().any(|pattern| fnmatch(&lowered, pattern))
}

/// `fnmatch.fnmatchcase` for the `*`/`?` patterns used here (no character classes).
fn fnmatch(name: &str, pattern: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    let pattern: Vec<char> = pattern.chars().collect();
    let (mut n, mut p) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            n += 1;
            p += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if let Some((star_p, star_n)) = star {
            p = star_p + 1;
            n = star_n + 1;
            star = Some((star_p, star_n + 1));
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LocalFolderScanner;

impl LocalFolderScanner {
    pub fn new() -> Self {
        Self
    }

    /// Resolve a user-supplied absolute path (symlinks resolved); `~` expands to the home directory.
    pub fn inspect(&self, raw_path: &str) -> Result<PathInfo, ScannerError> {
        let expanded = expand_user(raw_path.trim());
        if !expanded.is_absolute() {
            return Err(ScannerError::NotAbsolute);
        }
        let resolved = match std::fs::canonicalize(&expanded) {
            Ok(resolved) => resolved,
            Err(err) if matches!(err.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                return Ok(PathInfo {
                    path: expanded,
                    exists: false,
                    is_dir: false,
                    readable: false,
                    is_root: false,
                });
            }
            Err(_) => return Err(ScannerError::InvalidPath),
        };
        let is_dir = resolved.is_dir();
        // `os.access(R_OK | X_OK)` plus reading one entry: a directory we can list.
        let readable = is_dir
            && match std::fs::read_dir(&resolved) {
                Ok(mut entries) => !matches!(entries.next(), Some(Err(_))),
                Err(_) => false,
            };
        let is_root = resolved.parent().is_none();
        Ok(PathInfo {
            path: resolved,
            exists: true,
            is_dir,
            readable,
            is_root,
        })
    }

    /// Every eligible regular file under `root` (or under `root/start`), skipping `exclude` trees.
    pub fn scan(&self, root: &Path, start: Option<&str>, exclude: &[PathBuf]) -> Vec<ScannedFile> {
        let base = match start {
            None => root.to_path_buf(),
            Some(start) => match join(root, start) {
                Some(base) => base,
                None => return Vec::new(),
            },
        };
        let Ok(base_relative) = base.strip_prefix(root).map(posix) else {
            return Vec::new();
        };
        let Some(mut rules) = parent_rules(root, &base_relative) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        let mut stack = vec![base];
        while let Some(directory) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&directory) else {
                continue;
            };
            let mut items: Vec<std::fs::DirEntry> = entries.flatten().collect();
            items.sort_by_key(|entry| entry.file_name());
            let names: HashSet<String> = items
                .iter()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            let directory_relative = directory.strip_prefix(root).map(posix).unwrap_or_default();
            if names.contains(GITIGNORE) {
                add_gitignore(&mut rules, &directory, &directory_relative);
            }
            for entry in items {
                let name = entry.file_name().to_string_lossy().into_owned();
                if is_ignored_name(&name) {
                    continue;
                }
                let Ok(info) = std::fs::symlink_metadata(entry.path()) else {
                    continue;
                };
                if info.file_type().is_symlink() || hidden_by_attributes(&info) {
                    continue;
                }
                let path = entry.path();
                let Ok(relative) = path.strip_prefix(root) else {
                    continue;
                };
                if info.is_dir() {
                    let skipped = dev_folder_reason(
                        &name,
                        |child| path.join(child).exists(),
                        |sibling| names.contains(sibling),
                    )
                    .is_some()
                        || rules.is_ignored(&posix(relative), true);
                    if !skipped && !exclude.iter().any(|item| path.starts_with(item)) {
                        stack.push(path);
                    }
                } else if info.is_file() {
                    if rules.is_ignored(&posix(relative), false) {
                        continue;
                    }
                    found.push(ScannedFile {
                        relative_path: posix(relative),
                        size_bytes: i64::try_from(info.len()).unwrap_or(i64::MAX),
                        mtime_ns: super::repositories::mtime_ns(&info).unwrap_or(0),
                    });
                }
            }
        }
        found
    }

    pub fn stat(&self, root: &Path, relative_path: &str) -> Option<ScannedFile> {
        let path = join(root, relative_path)?;
        if posix_parts(relative_path).iter().any(|part| is_ignored_name(part)) {
            return None;
        }
        if has_symlink_component(root, &path) {
            return None;
        }
        let info = std::fs::symlink_metadata(&path).ok()?;
        if !info.file_type().is_file() || hidden_by_attributes(&info) {
            return None;
        }
        let relative = posix_parts(relative_path).join("/");
        let parent = relative.rsplit_once('/').map(|(parent, _)| parent).unwrap_or("");
        if parent_rules(root, parent)?.is_ignored(&relative, false) {
            return None;
        }
        Some(ScannedFile {
            relative_path: relative,
            size_bytes: i64::try_from(info.len()).unwrap_or(i64::MAX),
            mtime_ns: super::repositories::mtime_ns(&info).unwrap_or(0),
        })
    }

    pub fn is_directory(&self, root: &Path, relative_path: &str) -> bool {
        let Some(path) = join(root, relative_path) else {
            return false;
        };
        if has_symlink_component(root, &path) {
            return false;
        }
        std::fs::symlink_metadata(&path)
            .map(|info| info.file_type().is_dir())
            .unwrap_or(false)
    }

    /// Content hash of an eligible regular file; fails (`NotFound`) when it is missing or not eligible.
    pub fn sha256(&self, root: &Path, relative_path: &str) -> io::Result<String> {
        let path = join(root, relative_path).filter(|path| !has_symlink_component(root, path));
        match path {
            Some(path) => sha256_file(&path),
            None => Err(io::Error::new(io::ErrorKind::NotFound, relative_path.to_owned())),
        }
    }

    pub fn relative(&self, root: &Path, absolute_path: &str) -> Option<String> {
        let path = abspath(Path::new(absolute_path));
        if path == root {
            return None;
        }
        let relative = path.strip_prefix(root).ok()?;
        let parts: Vec<String> = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect();
        if parts.iter().any(|part| is_ignored_name(part)) {
            return None;
        }
        Some(parts.join("/"))
    }
}

/// The `.gitignore` rules in force inside `root/relative_dir`, or None when that folder (or one above it) is
/// developer bulk or ignored, so nothing under it is backed up.
fn parent_rules(root: &Path, relative_dir: &str) -> Option<IgnoreRules> {
    let mut rules = IgnoreRules::new();
    let mut current = root.to_path_buf();
    add_gitignore(&mut rules, &current, "");
    let mut so_far: Vec<&str> = Vec::new();
    for part in posix_parts(relative_dir) {
        let parent = current.clone();
        current.push(part);
        so_far.push(part);
        let relative = so_far.join("/");
        let bulk = dev_folder_reason(
            part,
            |child| current.join(child).exists(),
            |sibling| parent.join(sibling).exists(),
        )
        .is_some();
        if bulk || rules.is_ignored(&relative, true) {
            return None;
        }
        add_gitignore(&mut rules, &current, &relative);
    }
    Some(rules)
}

fn add_gitignore(rules: &mut IgnoreRules, directory: &Path, relative: &str) {
    let path = directory.join(GITIGNORE);
    let Ok(info) = std::fs::symlink_metadata(&path) else {
        return;
    };
    if !info.is_file() || info.len() > MAX_GITIGNORE_BYTES {
        return;
    }
    if let Ok(contents) = std::fs::read_to_string(&path) {
        rules.add(relative, &contents);
    }
}

/// `os.path.expanduser`: a leading `~` or `~/` becomes `$HOME` (other users' `~name` stay as given).
fn expand_user(raw: &str) -> PathBuf {
    if raw == "~" || raw.starts_with("~/") || (cfg!(windows) && raw.starts_with("~\\")) {
        let home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
            .or_else(dirs::home_dir);
        if let Some(home) = home {
            let rest = raw[1..].trim_start_matches(['/', '\\']);
            return if rest.is_empty() { home } else { home.join(rest) };
        }
    }
    PathBuf::from(raw)
}

/// `os.path.abspath`: absolute and lexically normalized (symlinks untouched).
fn abspath(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// `PurePosixPath(relative).parts` (empty and `.` segments dropped).
fn posix_parts(relative: &str) -> Vec<&str> {
    relative
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect()
}

/// `root / relative` for a relative POSIX path with no `..`; `None` for absolute, empty or escaping paths.
fn join(root: &Path, relative_path: &str) -> Option<PathBuf> {
    if relative_path.starts_with('/') {
        return None;
    }
    let parts = posix_parts(relative_path);
    if parts.is_empty() || parts.contains(&"..") {
        return None;
    }
    let mut path = root.to_path_buf();
    for part in parts {
        // A segment that is a drive or root on this OS (`C:`, `\`) would escape `root`.
        if Path::new(part)
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
        {
            return None;
        }
        path.push(part);
    }
    Some(path)
}

fn has_symlink_component(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return true;
    };
    let mut current = root.to_path_buf();
    for part in relative.components() {
        current.push(part.as_os_str());
        match std::fs::symlink_metadata(&current) {
            Ok(info) if info.file_type().is_symlink() => return true,
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return true,
        }
    }
    false
}

fn posix(path: &Path) -> String {
    path.components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(windows)]
fn hidden_by_attributes(info: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    info.file_attributes() & WINDOWS_SKIP_ATTRIBUTES != 0
}

#[cfg(not(windows))]
fn hidden_by_attributes(_info: &std::fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn hidden_system_and_temporary_names() {
        for (name, ignored) in [
            (".DS_Store", true),
            (".git", true),
            ("Thumbs.db", true),
            ("desktop.ini", true),
            ("~$informe.docx", true),
            ("video.mp4.part", true),
            ("descarga.crdownload", true),
            ("notas.txt~", true),
            (".~lock.hoja.ods#", true),
            ("cache.tmp", true),
            ("$RECYCLE.BIN", true),
            ("foto.jpg", false),
            ("informe final.pdf", false),
            ("tmp", false),
        ] {
            assert_eq!(is_ignored_name(name), ignored, "{name}");
        }
    }

    #[test]
    fn inspect_requires_absolute_paths_and_reports_missing_ones() {
        let scanner = LocalFolderScanner::new();
        assert_eq!(scanner.inspect("relative/path").unwrap_err(), ScannerError::NotAbsolute);
        let tmp = tempfile::tempdir().unwrap();
        let missing = scanner.inspect(tmp.path().join("missing").to_str().unwrap()).unwrap();
        assert!(!missing.exists && !missing.is_dir);
        let file = tmp.path().join("file.txt");
        std::fs::write(&file, "x").unwrap();
        let info = scanner.inspect(file.to_str().unwrap()).unwrap();
        assert!(info.exists && !info.is_dir && !info.readable);
        let dir = scanner.inspect(tmp.path().join("./").to_str().unwrap()).unwrap();
        assert!(dir.exists && dir.is_dir && dir.readable && !dir.is_root);
        let root = tmp.path().ancestors().last().unwrap();
        assert!(scanner.inspect(root.to_str().unwrap()).unwrap().is_root);
    }

    #[cfg(unix)]
    #[test]
    fn scanner_skips_hidden_temp_symlinks_and_excluded_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Documentos");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir(root.join(".hidden")).unwrap();
        std::fs::create_dir(root.join("bento")).unwrap();
        std::fs::write(root.join("a.txt"), "a").unwrap();
        std::fs::write(root.join("sub/b.pdf"), "b").unwrap();
        std::fs::write(root.join(".hidden/c.txt"), "c").unwrap();
        std::fs::write(root.join("bento/db.sqlite3"), "d").unwrap();
        std::fs::write(root.join("~$lock.docx"), "e").unwrap();
        std::os::unix::fs::symlink(root.join("a.txt"), root.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(root.join("sub"), root.join("linked-dir")).unwrap();
        let scanner = LocalFolderScanner::new();

        let files: HashSet<String> = scanner
            .scan(&root, None, &[root.join("bento")])
            .into_iter()
            .map(|item| item.relative_path)
            .collect();

        assert_eq!(files, HashSet::from(["a.txt".to_owned(), "sub/b.pdf".to_owned()]));
        let started: Vec<String> = scanner
            .scan(&root, Some("sub"), &[])
            .into_iter()
            .map(|i| i.relative_path)
            .collect();
        assert_eq!(started, vec!["sub/b.pdf".to_owned()]);
        assert!(scanner.stat(&root, "link.txt").is_none());
        assert!(scanner.stat(&root, "linked-dir/b.pdf").is_none());
        assert!(scanner.stat(&root, "../outside").is_none());
        assert_eq!(scanner.stat(&root, "sub/b.pdf").unwrap().size_bytes, 1);
        assert_eq!(
            scanner
                .relative(&root, root.join("sub/b.pdf").to_str().unwrap())
                .as_deref(),
            Some("sub/b.pdf")
        );
        assert_eq!(
            scanner.relative(&root, root.join(".hidden/c.txt").to_str().unwrap()),
            None
        );
        assert_eq!(
            scanner.relative(&root, tmp.path().join("elsewhere.txt").to_str().unwrap()),
            None
        );
        assert!(scanner.is_directory(&root, "sub") && !scanner.is_directory(&root, "linked-dir"));
        assert!(scanner.sha256(&root, "linked-dir/b.pdf").is_err());
        assert_eq!(scanner.sha256(&root, "a.txt").unwrap().len(), 64);
    }

    #[test]
    fn fnmatch_handles_stars() {
        assert!(fnmatch("a.tmp", "*.tmp"));
        assert!(fnmatch(".~lock.x.ods#", ".~lock.*#"));
        assert!(!fnmatch("tmp", "*.tmp"));
        assert!(fnmatch("x~", "*~"));
    }
}
