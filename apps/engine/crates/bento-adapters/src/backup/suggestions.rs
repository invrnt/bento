//! Port of `bento/adapters/backup/suggestions.py`: well-known user folders (Pictures, Documents, Desktop, Downloads)
//! that exist on this OS account.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use bento_domain::backup::{BackupSuggestion, BackupSuggestionKind};
use bento_domain::media_buckets::classify_folder_sample;
use bento_ports::backup::BackupSuggestionsPort;
use once_cell::sync::Lazy;
use regex::Regex;

use super::scanner::is_ignored_name;

pub const SAMPLE_MAX_FILES: i64 = 200;
pub const SAMPLE_MAX_ENTRIES: i64 = 5_000;
pub const SAMPLE_EXTENSIONS: [&str; 10] = [
    ".jpg", ".jpeg", ".heic", ".heif", ".tif", ".tiff", ".dng", ".png", ".webp", ".avif",
];

/// Suggestion kinds in Python dict order (`_DEFAULT_NAMES`).
const DEFAULT_NAMES: [(BackupSuggestionKind, &str); 4] = [
    (BackupSuggestionKind::Pictures, "Pictures"),
    (BackupSuggestionKind::Documents, "Documents"),
    (BackupSuggestionKind::Desktop, "Desktop"),
    (BackupSuggestionKind::Downloads, "Downloads"),
];

fn xdg_key(kind: BackupSuggestionKind) -> &'static str {
    match kind {
        BackupSuggestionKind::Pictures => "XDG_PICTURES_DIR",
        BackupSuggestionKind::Documents => "XDG_DOCUMENTS_DIR",
        BackupSuggestionKind::Desktop => "XDG_DESKTOP_DIR",
        _ => "XDG_DOWNLOAD_DIR",
    }
}

static XDG_LINE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^\s*(XDG_[A-Z]+_DIR)\s*=\s*(.+?)\s*$").expect("valid XDG regex"));

/// `sys.platform` of this build.
pub fn current_platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

#[derive(Debug, Clone)]
pub struct OsBackupSuggestions {
    environ: HashMap<String, String>,
    platform: String,
    home: PathBuf,
}

impl Default for OsBackupSuggestions {
    fn default() -> Self {
        Self::new(None, None, None)
    }
}

impl OsBackupSuggestions {
    /// Defaults: the user's home, `current_platform()` and the process environment.
    pub fn new(home: Option<PathBuf>, platform: Option<&str>, environ: Option<HashMap<String, String>>) -> Self {
        let environ = environ.unwrap_or_else(|| std::env::vars().collect());
        let home = home.unwrap_or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| PathBuf::from("~"))
        });
        Self {
            environ,
            platform: platform.unwrap_or(current_platform()).to_owned(),
            home,
        }
    }

    pub fn suggestions(&self) -> Vec<BackupSuggestion> {
        let mut items = Vec::new();
        let mut seen: HashSet<PathBuf> = HashSet::new();
        let home = std::fs::canonicalize(&self.home).unwrap_or_else(|_| self.home.clone());
        for (kind, candidates) in self.candidates() {
            for candidate in candidates {
                let Ok(resolved) = std::fs::canonicalize(&candidate) else {
                    continue;
                };
                if !resolved.is_dir() || resolved == home || seen.contains(&resolved) {
                    continue;
                }
                seen.insert(resolved.clone());
                let (camera, sampled) = sample_camera_files(&resolved, SAMPLE_MAX_FILES, SAMPLE_MAX_ENTRIES);
                items.push(BackupSuggestion {
                    path: resolved.to_string_lossy().into_owned(),
                    label: resolved
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    kind,
                    bucket_id: None,
                    count: None,
                    bucket_kind: None,
                    recommended: classify_folder_sample(camera, sampled),
                    size_bytes: None,
                    is_new: false,
                });
                break;
            }
        }
        items
    }

    fn candidates(&self) -> Vec<(BackupSuggestionKind, Vec<PathBuf>)> {
        if self.platform == "win32" {
            let profile = self
                .environ
                .get("USERPROFILE")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| self.home.clone());
            let onedrive = self
                .environ
                .get("OneDrive")
                .filter(|value| !value.is_empty())
                .or_else(|| self.environ.get("ONEDRIVE").filter(|value| !value.is_empty()));
            return DEFAULT_NAMES
                .iter()
                .map(|(kind, name)| {
                    let mut paths = vec![profile.join(name)];
                    if let Some(onedrive) = onedrive {
                        if *kind != BackupSuggestionKind::Downloads {
                            paths.push(PathBuf::from(onedrive).join(name));
                        }
                    }
                    (*kind, paths)
                })
                .collect();
        }
        if self.platform == "darwin" {
            return DEFAULT_NAMES
                .iter()
                .map(|(kind, name)| (*kind, vec![self.home.join(name)]))
                .collect();
        }
        let xdg = self.xdg_user_dirs();
        DEFAULT_NAMES
            .iter()
            .map(|(kind, name)| {
                let mut paths = Vec::new();
                if let Some(path) = xdg.get(xdg_key(*kind)) {
                    paths.push(path.clone());
                }
                paths.push(self.home.join(name));
                (*kind, paths)
            })
            .collect()
    }

    fn xdg_user_dirs(&self) -> BTreeMap<String, PathBuf> {
        let config_home = self
            .environ
            .get("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.home.join(".config"));
        let Ok(content) = std::fs::read_to_string(config_home.join("user-dirs.dirs")) else {
            return BTreeMap::new();
        };
        let home = self.home.to_string_lossy().into_owned();
        let mut result = BTreeMap::new();
        for line in content.lines() {
            let Some(captures) = XDG_LINE.captures(line) else {
                continue;
            };
            if line.trim_start().starts_with('#') {
                continue;
            }
            let Some(words) = shlex_split(&captures[2]) else {
                continue;
            };
            let value = words.join(" ").replace("${HOME}", &home).replace("$HOME", &home);
            let path = PathBuf::from(value);
            if path.is_absolute() {
                result.insert(captures[1].to_owned(), path);
            }
        }
        result
    }
}

impl BackupSuggestionsPort for OsBackupSuggestions {
    fn suggestions(&self) -> Vec<BackupSuggestion> {
        OsBackupSuggestions::suggestions(self)
    }
}

/// `shlex.split` (POSIX mode, no comments): `None` on unbalanced quotes or a trailing escape.
fn shlex_split(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        other => current.push(other),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.peek().copied() {
                            Some(next @ ('"' | '\\' | '$' | '`' | '\n')) => {
                                chars.next();
                                current.push(next);
                            }
                            Some(_) => current.push('\\'),
                            None => return None,
                        },
                        other => current.push(other),
                    }
                }
            }
            '\\' => {
                in_word = true;
                current.push(chars.next()?);
            }
            ch if ch.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            other => {
                in_word = true;
                current.push(other);
            }
        }
    }
    if in_word {
        words.push(current);
    }
    Some(words)
}

/// (images with camera EXIF `Make`/`Model`, images sampled): a bounded breadth-first walk over at most
/// `max_files` images and `max_entries` directory entries; symlinks and hidden/temp names are skipped.
pub fn sample_camera_files(root: &Path, max_files: i64, max_entries: i64) -> (i64, i64) {
    let (mut camera, mut sampled, mut visited) = (0_i64, 0_i64, 0_i64);
    let mut queue: VecDeque<PathBuf> = VecDeque::from([root.to_path_buf()]);
    while sampled < max_files && visited < max_entries {
        let Some(directory) = queue.pop_front() else {
            break;
        };
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        let mut children: Vec<std::fs::DirEntry> = entries.flatten().collect();
        children.sort_by_key(|entry| entry.file_name());
        for entry in children {
            visited += 1;
            if visited > max_entries || sampled >= max_files {
                break;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_ignored_name(&name) {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                queue.push_back(entry.path());
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let extension = Path::new(&name)
                .extension()
                .map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase()))
                .unwrap_or_default();
            if !SAMPLE_EXTENSIONS.contains(&extension.as_str()) {
                continue;
            }
            sampled += 1;
            camera += i64::from(has_camera_exif(&entry.path()));
        }
    }
    (camera, sampled)
}

/// Unreadable/unsupported images count as non-camera.
fn has_camera_exif(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut reader = std::io::BufReader::new(file);
    let Ok(exif) = exif::Reader::new().read_from_container(&mut reader) else {
        return false;
    };
    [exif::Tag::Make, exif::Tag::Model].into_iter().any(|tag| {
        exif.get_field(tag, exif::In::PRIMARY)
            .is_some_and(|field| match &field.value {
                exif::Value::Ascii(values) => values.iter().any(|bytes| {
                    !String::from_utf8_lossy(bytes)
                        .trim_matches(char::from(0))
                        .trim()
                        .is_empty()
                }),
                other => !other.display_as(tag).to_string().trim().is_empty(),
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_use_existing_xdg_folders_and_skip_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        for name in ["Imágenes", "Documentos", "Downloads"] {
            std::fs::create_dir_all(home.join(name)).unwrap();
        }
        std::fs::create_dir_all(home.join(".config")).unwrap();
        std::fs::write(
            home.join(".config/user-dirs.dirs"),
            "XDG_PICTURES_DIR=\"$HOME/Imágenes\"\nXDG_DOCUMENTS_DIR=\"$HOME/Documentos\"\nXDG_DESKTOP_DIR=\"$HOME/\"\n# comment\n",
        )
        .unwrap();

        let linux = OsBackupSuggestions::new(Some(home.clone()), Some("linux"), Some(HashMap::new()));
        let items: HashMap<BackupSuggestionKind, BackupSuggestion> =
            linux.suggestions().into_iter().map(|item| (item.kind, item)).collect();
        let kinds: HashSet<BackupSuggestionKind> = items.keys().copied().collect();
        assert_eq!(
            kinds,
            HashSet::from([
                BackupSuggestionKind::Pictures,
                BackupSuggestionKind::Documents,
                BackupSuggestionKind::Downloads
            ])
        );
        let pictures = &items[&BackupSuggestionKind::Pictures];
        assert_eq!(pictures.label, "Imágenes");
        assert_eq!(
            pictures.path,
            std::fs::canonicalize(home.join("Imágenes")).unwrap().to_string_lossy()
        );

        std::fs::create_dir(home.join("Pictures")).unwrap();
        let mac: HashSet<BackupSuggestionKind> =
            OsBackupSuggestions::new(Some(home.clone()), Some("darwin"), Some(HashMap::new()))
                .suggestions()
                .into_iter()
                .map(|item| item.kind)
                .collect();
        assert_eq!(
            mac,
            HashSet::from([BackupSuggestionKind::Pictures, BackupSuggestionKind::Downloads])
        );

        let profile = tmp.path().join("Users/ana");
        std::fs::create_dir_all(profile.join("Desktop")).unwrap();
        let onedrive = tmp.path().join("OneDrive");
        std::fs::create_dir_all(onedrive.join("Documents")).unwrap();
        let environ = HashMap::from([
            ("USERPROFILE".to_owned(), profile.to_string_lossy().into_owned()),
            ("OneDrive".to_owned(), onedrive.to_string_lossy().into_owned()),
        ]);
        let windows: HashSet<(BackupSuggestionKind, String)> =
            OsBackupSuggestions::new(Some(profile.clone()), Some("win32"), Some(environ))
                .suggestions()
                .into_iter()
                .map(|item| (item.kind, item.path))
                .collect();
        let canonical = |path: PathBuf| std::fs::canonicalize(path).unwrap().to_string_lossy().into_owned();
        assert_eq!(
            windows,
            HashSet::from([
                (BackupSuggestionKind::Desktop, canonical(profile.join("Desktop"))),
                (BackupSuggestionKind::Documents, canonical(onedrive.join("Documents"))),
            ])
        );
    }

    #[test]
    fn folder_sample_counts_images_but_not_text_and_respects_bounds() {
        let tmp = tempfile::tempdir().unwrap();
        let camera = tmp.path().join("camara");
        std::fs::create_dir_all(camera.join("2024")).unwrap();
        for index in 0..9 {
            std::fs::write(camera.join(format!("2024/IMG_{index}.jpg")), b"not really a jpeg").unwrap();
        }
        std::fs::write(camera.join("meme.jpg"), b"x").unwrap();
        std::fs::write(camera.join("notes.txt"), b"x").unwrap();
        // No readable EXIF in these files: sampled, never counted as camera images.
        assert_eq!(
            sample_camera_files(&camera, SAMPLE_MAX_FILES, SAMPLE_MAX_ENTRIES),
            (0, 10)
        );
        assert_eq!(sample_camera_files(&camera, 3, SAMPLE_MAX_ENTRIES).1, 3);
    }

    #[test]
    fn shlex_split_handles_quotes() {
        assert_eq!(
            shlex_split("\"$HOME/My Pictures\"").unwrap(),
            vec!["$HOME/My Pictures".to_owned()]
        );
        assert_eq!(shlex_split("a 'b c'").unwrap(), vec!["a".to_owned(), "b c".to_owned()]);
        assert!(shlex_split("\"open").is_none());
    }
}
