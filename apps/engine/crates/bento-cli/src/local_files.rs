//! Local tree walking for `bento upload`: filters, hidden/junk policy, and symlinks.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::profiles::expand_user;

pub const JUNK_NAMES: &[&str] = &[
    ".DS_Store",
    "Thumbs.db",
    "ehthumbs.db",
    "desktop.ini",
    "Desktop.ini",
    "Icon\r",
    ".Spotlight-V100",
    ".Trashes",
    ".fseventsd",
    ".TemporaryItems",
    "$RECYCLE.BIN",
    "System Volume Information",
    ".localized",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WalkOptions {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub hidden: bool,
    pub follow_symlinks: bool,
    pub flatten: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFile {
    pub path: PathBuf,
    pub relative_dir: Vec<String>,
    pub size: i64,
}

impl LocalFile {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedEntry {
    pub path: PathBuf,
    /// hidden | junk | symlink | excluded | not_included | special | unreadable
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WalkResult {
    pub files: Vec<LocalFile>,
    pub skipped: Vec<SkippedEntry>,
    pub missing: Vec<PathBuf>,
}

impl WalkResult {
    fn skip(&mut self, path: PathBuf, reason: &str) {
        self.skipped.push(SkippedEntry {
            path,
            reason: reason.to_string(),
        });
    }
}

pub fn is_junk(name: &str) -> bool {
    JUNK_NAMES.contains(&name) || name.starts_with("._")
}

pub fn is_hidden(name: &str) -> bool {
    name.starts_with('.')
}

/// `fnmatch.fnmatchcase`: `*`, `?`, `[seq]`, `[!seq]`; `*` matches `/` too.
pub fn fnmatch(name: &str, pattern: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    let pattern: Vec<char> = pattern.chars().collect();
    match_from(&name, 0, &pattern, 0)
}

fn match_class(pattern: &[char], start: usize, c: char) -> Option<(bool, usize)> {
    // Returns (matched, index after the closing bracket) or None when the class is unterminated.
    let mut index = start + 1;
    let negate = index < pattern.len() && (pattern[index] == '!');
    if negate {
        index += 1;
    }
    let mut matched = false;
    let mut first = true;
    while index < pattern.len() {
        let current = pattern[index];
        if current == ']' && !first {
            return Some((matched != negate, index + 1));
        }
        first = false;
        if index + 2 < pattern.len() && pattern[index + 1] == '-' && pattern[index + 2] != ']' {
            let (low, high) = (current, pattern[index + 2]);
            if low <= c && c <= high {
                matched = true;
            }
            index += 3;
        } else {
            if current == c {
                matched = true;
            }
            index += 1;
        }
    }
    None
}

fn match_from(name: &[char], mut n: usize, pattern: &[char], mut p: usize) -> bool {
    let mut star: Option<(usize, usize)> = None;
    loop {
        if p < pattern.len() {
            match pattern[p] {
                '*' => {
                    star = Some((p, n));
                    p += 1;
                    continue;
                }
                '?' if n < name.len() => {
                    n += 1;
                    p += 1;
                    continue;
                }
                '[' if n < name.len() => match match_class(pattern, p, name[n]) {
                    Some((true, next)) => {
                        n += 1;
                        p = next;
                        continue;
                    }
                    Some((false, _)) => {}
                    None => {
                        if name[n] == '[' {
                            n += 1;
                            p += 1;
                            continue;
                        }
                    }
                },
                literal if n < name.len() && literal == name[n] && literal != '?' && literal != '[' => {
                    n += 1;
                    p += 1;
                    continue;
                }
                _ => {}
            }
        } else if n == name.len() {
            return true;
        }
        match star {
            Some((star_p, star_n)) if star_n < name.len() => {
                star = Some((star_p, star_n + 1));
                p = star_p + 1;
                n = star_n + 1;
            }
            _ => return false,
        }
    }
}

fn matches(patterns: &[String], name: &str, relative: &str) -> bool {
    patterns
        .iter()
        .any(|pattern| fnmatch(name, pattern) || fnmatch(relative, pattern))
}

#[cfg(unix)]
fn identity(metadata: &fs::Metadata, _path: &Path) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (metadata.dev(), metadata.ino())
}

#[cfg(not(unix))]
fn identity(_metadata: &fs::Metadata, path: &Path) -> (u64, u64) {
    use std::hash::{Hash, Hasher};
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    canonical.hash(&mut hasher);
    (0, hasher.finish())
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Expand files and directories into upload candidates.
///
/// A directory argument uploads the directory itself (`Viaje` → `<to>/Viaje/…`); with a trailing
/// separator (`Viaje/`) it uploads only its contents. `--flatten` puts every file directly in `<to>`.
/// Command-line arguments are followed even when they are symlinks; links found while walking are
/// skipped unless `follow_symlinks`.
pub fn collect(inputs: &[String], options: &WalkOptions) -> WalkResult {
    let mut result = WalkResult::default();
    for raw in inputs {
        let contents_only = (raw.ends_with('/') || raw.ends_with(std::path::MAIN_SEPARATOR)) && raw.chars().count() > 1;
        let path = expand_user(raw);
        let info = match fs::metadata(&path) {
            Ok(info) => info,
            Err(_) => {
                result.missing.push(path);
                continue;
            }
        };
        if info.is_dir() {
            let resolved = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            let base: Vec<String> = if contents_only || options.flatten {
                Vec::new()
            } else {
                vec![file_name(&resolved)]
            };
            let mut visited = HashSet::new();
            visited.insert(identity(&info, &resolved));
            walk_directory(&resolved, &base, options, &mut result, &visited);
        } else if info.is_file() {
            let resolved = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            result.files.push(LocalFile {
                path: resolved,
                relative_dir: Vec::new(),
                size: info.len() as i64,
            });
        } else {
            result.skip(path, "special");
        }
    }
    result
}

fn walk_directory(
    directory: &Path,
    relative: &[String],
    options: &WalkOptions,
    result: &mut WalkResult,
    visited: &HashSet<(u64, u64)>,
) {
    let mut entries: Vec<fs::DirEntry> = match fs::read_dir(directory) {
        Ok(iter) => iter.filter_map(Result::ok).collect(),
        Err(_) => {
            result.skip(directory.to_path_buf(), "unreadable");
            return;
        }
    };
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let entry_path = entry.path();
        let mut relative_parts = relative.to_vec();
        relative_parts.push(name.clone());
        let relative_text = relative_parts.join("/");
        if !options.hidden && is_junk(&name) {
            result.skip(entry_path, "junk");
            continue;
        }
        if !options.hidden && is_hidden(&name) {
            result.skip(entry_path, "hidden");
            continue;
        }
        if !options.exclude.is_empty() && matches(&options.exclude, &name, &relative_text) {
            result.skip(entry_path, "excluded");
            continue;
        }
        let is_link = match entry.file_type() {
            Ok(kind) => kind.is_symlink(),
            Err(_) => {
                result.skip(entry_path, "unreadable");
                continue;
            }
        };
        if is_link && !options.follow_symlinks {
            result.skip(entry_path, "symlink");
            continue;
        }
        let info = match fs::metadata(&entry_path) {
            Ok(info) => info,
            Err(_) => {
                result.skip(entry_path, "unreadable");
                continue;
            }
        };
        if info.is_dir() {
            let key = identity(&info, &entry_path);
            if visited.contains(&key) {
                result.skip(entry_path, "symlink");
                continue;
            }
            let child_relative: Vec<String> = if options.flatten {
                relative.to_vec()
            } else {
                relative_parts
            };
            let mut next = visited.clone();
            next.insert(key);
            walk_directory(&entry_path, &child_relative, options, result, &next);
        } else if info.is_file() {
            if !options.include.is_empty() && !matches(&options.include, &name, &relative_text) {
                result.skip(entry_path, "not_included");
                continue;
            }
            result.files.push(LocalFile {
                path: entry_path,
                relative_dir: relative.to_vec(),
                size: info.len() as i64,
            });
        } else {
            result.skip(entry_path, "special");
        }
    }
}

const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2",
    "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn unsafe_char(c: char) -> bool {
    matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 32
}

/// A file name that cannot escape the target directory on any OS.
pub fn safe_local_name(name: &str, fallback: &str) -> String {
    let replaced: String = name.chars().map(|c| if unsafe_char(c) { '_' } else { c }).collect();
    let mut cleaned = replaced.trim().trim_end_matches('.').to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        cleaned = fallback.to_string();
    }
    let stem = cleaned.split('.').next().unwrap_or("").to_uppercase();
    if WINDOWS_RESERVED.contains(&stem.as_str()) {
        cleaned = format!("_{cleaned}");
    }
    cleaned.chars().take(255).collect()
}

/// `safe_local_name(name)` with the Python default fallback.
pub fn safe_name(name: &str) -> String {
    safe_local_name(name, "archivo")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(root: &Path) -> PathBuf {
        let viaje = root.join("Viaje");
        fs::create_dir_all(viaje.join("sub")).unwrap();
        fs::write(viaje.join("a.jpg"), b"a").unwrap();
        fs::write(viaje.join("b.tmp"), b"b").unwrap();
        fs::write(viaje.join("sub").join("c.jpg"), b"c").unwrap();
        fs::write(viaje.join(".DS_Store"), b"x").unwrap();
        fs::write(viaje.join("._a.jpg"), b"x").unwrap();
        fs::write(viaje.join("Thumbs.db"), b"x").unwrap();
        fs::create_dir(viaje.join(".git")).unwrap();
        fs::write(viaje.join(".git").join("config"), b"x").unwrap();
        viaje
    }

    fn relative(files: &[LocalFile]) -> HashSet<String> {
        files
            .iter()
            .map(|item| {
                let mut parts = item.relative_dir.clone();
                parts.push(item.name());
                parts.join("/")
            })
            .collect()
    }

    fn set(items: &[&str]) -> HashSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn walk_recreates_structure_and_skips_junk() {
        let tmp = tempfile::tempdir().unwrap();
        let viaje = tree(tmp.path());
        let result = collect(&[viaje.display().to_string()], &WalkOptions::default());
        assert_eq!(
            relative(&result.files),
            set(&["Viaje/a.jpg", "Viaje/b.tmp", "Viaje/sub/c.jpg"])
        );
        let reasons: HashSet<(String, String)> = result
            .skipped
            .iter()
            .map(|item| (file_name(&item.path), item.reason.clone()))
            .collect();
        let expected: HashSet<(String, String)> = [
            (".DS_Store", "junk"),
            ("._a.jpg", "junk"),
            ("Thumbs.db", "junk"),
            (".git", "hidden"),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        assert_eq!(reasons, expected);
    }

    #[test]
    fn walk_filters() {
        let tmp = tempfile::tempdir().unwrap();
        let viaje = tree(tmp.path());
        let contents_input = format!("{}{}", viaje.display(), std::path::MAIN_SEPARATOR);
        let contents = collect(
            &[contents_input],
            &WalkOptions {
                exclude: vec!["*.tmp".into(), "sub".into()],
                ..WalkOptions::default()
            },
        );
        assert_eq!(relative(&contents.files), set(&["a.jpg"]));
        let included = collect(
            &[viaje.display().to_string()],
            &WalkOptions {
                include: vec!["*.jpg".into()],
                ..WalkOptions::default()
            },
        );
        assert_eq!(relative(&included.files), set(&["Viaje/a.jpg", "Viaje/sub/c.jpg"]));
        let flat = collect(
            &[viaje.display().to_string()],
            &WalkOptions {
                flatten: true,
                ..WalkOptions::default()
            },
        );
        assert!(flat.files.iter().all(|item| item.relative_dir.is_empty()));
        let hidden = collect(
            &[viaje.display().to_string()],
            &WalkOptions {
                hidden: true,
                ..WalkOptions::default()
            },
        );
        let names = relative(&hidden.files);
        assert!(names.contains("Viaje/.git/config") && names.contains("Viaje/.DS_Store"));
        let missing = collect(
            &[tmp.path().join("nope").display().to_string()],
            &WalkOptions::default(),
        );
        assert_eq!(missing.missing, vec![tmp.path().join("nope")]);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_skipped_unless_followed_and_loops_stop() {
        let tmp = tempfile::tempdir().unwrap();
        let viaje = tree(tmp.path());
        let outside = tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("o.jpg"), b"o").unwrap();
        std::os::unix::fs::symlink(&outside, viaje.join("link")).unwrap();
        std::os::unix::fs::symlink(&viaje, viaje.join("sub").join("loop")).unwrap();
        let skipped = collect(&[viaje.display().to_string()], &WalkOptions::default());
        let links: HashSet<String> = skipped
            .skipped
            .iter()
            .filter(|item| item.reason == "symlink")
            .map(|item| file_name(&item.path))
            .collect();
        assert_eq!(links, set(&["link", "loop"]));
        let followed = collect(
            &[viaje.display().to_string()],
            &WalkOptions {
                follow_symlinks: true,
                ..WalkOptions::default()
            },
        );
        assert!(relative(&followed.files).contains("Viaje/link/o.jpg"));
        assert!(
            followed
                .skipped
                .iter()
                .any(|item| item.reason == "symlink" && file_name(&item.path) == "loop")
        );
    }

    #[test]
    fn safe_names() {
        assert_eq!(safe_name("../../etc/passwd"), ".._.._etc_passwd");
        assert_eq!(safe_name(".."), "archivo");
        assert_eq!(safe_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_name("a<b>:\"c\"|?*.pdf"), "a_b___c____.pdf");
    }

    #[test]
    fn fnmatch_cases() {
        assert!(fnmatch("a.jpg", "*.jpg"));
        assert!(!fnmatch("a.jpeg", "*.jpg"));
        assert!(fnmatch("sub/c.jpg", "*.jpg"));
        assert!(fnmatch("a1", "a?"));
        assert!(fnmatch("ab", "a[bc]"));
        assert!(!fnmatch("ad", "a[bc]"));
        assert!(fnmatch("ad", "a[!bc]"));
        assert!(fnmatch("a5", "a[0-9]"));
        assert!(fnmatch("sub", "sub"));
        assert!(!fnmatch("A.JPG", "*.jpg"));
    }
}
