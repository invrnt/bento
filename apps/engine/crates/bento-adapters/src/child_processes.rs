//! Port of `bento/adapters/child_processes.py`.
//!
//! Hardened launch helpers for external tools such as ffmpeg and ffprobe.
//!
//! Children receive an allowlisted environment, so per-launch secrets and unrelated configuration are never
//! inherited. Executables resolve to absolute paths from absolute `PATH` entries only: relative entries and the
//! current directory are skipped because Windows would otherwise run a binary planted in the working directory
//! before the real one.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

const ALLOWED_ENVIRONMENT: &[&str] = &["PATH", "HOME", "LANG", "TMPDIR", "TEMP", "TMP"];
const WINDOWS_ALLOWED_ENVIRONMENT: &[&str] = &["SYSTEMROOT", "WINDIR"];

/// Python `os.pathsep` of the running host.
const PATH_SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

/// Python `ValueError("Executable names must not contain a directory")`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Executable names must not contain a directory")]
pub struct InvalidExecutableName;

/// The current process environment as UTF-8 pairs (entries that are not valid UTF-8 are left out).
fn process_environment() -> HashMap<String, String> {
    std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect()
}

/// The allowlisted subset of `environ` (default: the process environment) for a child process.
pub fn child_environment(environ: Option<&HashMap<String, String>>, windows: Option<bool>) -> HashMap<String, String> {
    let owned;
    let source = match environ {
        Some(environ) => environ,
        None => {
            owned = process_environment();
            &owned
        }
    };
    let on_windows = windows.unwrap_or(cfg!(windows));
    source
        .iter()
        .filter(|(key, _)| {
            let name = if on_windows { key.to_uppercase() } else { (*key).clone() };
            ALLOWED_ENVIRONMENT.contains(&name.as_str())
                || name.starts_with("LC_")
                || (on_windows && WINDOWS_ALLOWED_ENVIRONMENT.contains(&name.as_str()))
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// Absolute path of `name` found in an absolute `PATH` directory other than the current one.
///
/// Returns `None` for names that contain a directory (Python raised `ValueError`); use
/// [`try_resolve_executable`] to tell that case apart.
pub fn resolve_executable(
    name: &str,
    environ: Option<&HashMap<String, String>>,
    windows: Option<bool>,
) -> Option<String> {
    match try_resolve_executable(name, environ, windows) {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!("{error}");
            None
        }
    }
}

/// [`resolve_executable`] that fails like Python for names containing a directory.
pub fn try_resolve_executable(
    name: &str,
    environ: Option<&HashMap<String, String>>,
    windows: Option<bool>,
) -> Result<Option<String>, InvalidExecutableName> {
    if name.is_empty() || name.contains('/') || (cfg!(windows) && name.contains('\\')) {
        return Err(InvalidExecutableName);
    }
    let search_path = match environ {
        Some(environ) => environ.get("PATH").cloned().unwrap_or_default(),
        None => std::env::var_os("PATH")
            .and_then(|value| value.into_string().ok())
            .unwrap_or_default(),
    };
    let on_windows = windows.unwrap_or(cfg!(windows));
    let candidates: Vec<String> = if !on_windows || name.to_lowercase().ends_with(".exe") {
        vec![name.to_string()]
    } else {
        vec![format!("{name}.exe")]
    };
    let current = current_directory();
    let mut seen: HashSet<String> = HashSet::new();
    for entry in search_path.split(PATH_SEPARATOR) {
        let directory = if on_windows {
            entry.trim().trim_matches('"')
        } else {
            entry
        };
        if directory.is_empty() || !Path::new(directory).is_absolute() {
            continue;
        }
        let normalized = normcase(&realpath(Path::new(directory)));
        if seen.contains(&normalized) || current.as_deref() == Some(normalized.as_str()) {
            continue;
        }
        seen.insert(normalized);
        for candidate in &candidates {
            let path = Path::new(directory).join(candidate);
            if is_executable_file(&path) {
                return Ok(Some(abspath(&path).to_string_lossy().into_owned()));
            }
        }
    }
    Ok(None)
}

fn current_directory() -> Option<String> {
    let cwd = std::env::current_dir().ok()?;
    Some(normcase(&realpath(&cwd)))
}

/// `os.path.realpath`: symlinks resolved when the path exists, else the path as given.
fn realpath(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| abspath(path))
}

/// `os.path.normcase`: case-folded on Windows, unchanged elsewhere.
fn normcase(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.to_lowercase().replace('/', "\\")
    } else {
        text.into_owned()
    }
}

/// `os.path.abspath` of an absolute path: lexical normalization (`.`, `..`, repeated separators).
fn abspath(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `os.path.isfile(path) and os.access(path, os.X_OK)`.
fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn child_environment_is_an_allowlist() {
        let environ = env(&[
            ("PATH", "/usr/bin"),
            ("HOME", "/home/bento"),
            ("LANG", "es_CO.UTF-8"),
            ("LC_ALL", "es_CO.UTF-8"),
            ("TMPDIR", "/tmp"),
            ("BENTO_DESKTOP_API_TOKEN", "token"),
            ("BENTO_DEVICE_WRAPPING_KEY", "key"),
            ("BENTO_TELEGRAM_API_HASH", "hash"),
            ("LD_PRELOAD", "/tmp/evil.so"),
            ("SYSTEMROOT", "C:\\Windows"),
        ]);
        assert_eq!(
            child_environment(Some(&environ), Some(false)),
            env(&[
                ("PATH", "/usr/bin"),
                ("HOME", "/home/bento"),
                ("LANG", "es_CO.UTF-8"),
                ("LC_ALL", "es_CO.UTF-8"),
                ("TMPDIR", "/tmp"),
            ])
        );
        let mut extended = environ.clone();
        extended.insert("windir".into(), "C:\\Windows".into());
        extended.insert("Temp".into(), "C:\\Temp".into());
        let windows = child_environment(Some(&extended), Some(true));
        assert_eq!(windows["SYSTEMROOT"], "C:\\Windows");
        assert_eq!(windows["windir"], "C:\\Windows");
        assert_eq!(windows["Temp"], "C:\\Temp");
        for secret in ["BENTO_DESKTOP_API_TOKEN", "BENTO_DEVICE_WRAPPING_KEY", "LD_PRELOAD"] {
            assert!(!windows.contains_key(secret));
        }
    }

    #[cfg(unix)]
    fn tool(directory: &Path, name: &str, executable: bool) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(directory).unwrap();
        let path = directory.join(name);
        std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(
            &path,
            std::fs::Permissions::from_mode(if executable { 0o755 } else { 0o644 }),
        )
        .unwrap();
        path
    }

    /// Python also `chdir`s into the planted directory; tests here run in parallel threads, so the working
    /// directory is left alone and relative entries stand in for it.
    #[cfg(unix)]
    #[test]
    fn executables_resolve_from_absolute_path_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let planted = tool(&tmp.path().join("downloads"), "ffmpeg", true);
        let not_executable = tool(&tmp.path().join("plain"), "ffmpeg", false);
        let real = tool(&tmp.path().join("system"), "ffmpeg", true);
        let not_executable_dir = not_executable.parent().unwrap().to_str().unwrap();
        let real_dir = real.parent().unwrap().to_str().unwrap();
        let search = ["", ".", "downloads", not_executable_dir, real_dir].join(":");
        let path = env(&[("PATH", search.as_str())]);
        assert_eq!(
            resolve_executable("ffmpeg", Some(&path), Some(false)),
            Some(real.to_string_lossy().into_owned())
        );
        assert_eq!(
            resolve_executable("ffmpeg", Some(&env(&[("PATH", ".")])), Some(false)),
            None
        );
        assert_eq!(resolve_executable("ffmpeg", Some(&env(&[])), Some(false)), None);
        let with_planted = env(&[(
            "PATH",
            format!("{}:{search}", planted.parent().unwrap().to_str().unwrap()).as_str(),
        )]);
        assert_eq!(
            resolve_executable("ffmpeg", Some(&with_planted), Some(false)),
            Some(planted.to_string_lossy().into_owned())
        );
        let real_text = real.to_string_lossy().into_owned();
        for name in ["", "./ffmpeg", "bin/ffmpeg", real_text.as_str()] {
            assert_eq!(
                try_resolve_executable(name, Some(&path), None),
                Err(InvalidExecutableName)
            );
            assert_eq!(resolve_executable(name, Some(&path), None), None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn windows_resolution_requires_an_exe() {
        let tmp = tempfile::tempdir().unwrap();
        tool(&tmp.path().join("bin"), "ffmpeg.bat", true);
        let exe = tool(&tmp.path().join("bin"), "ffmpeg.exe", true);
        let quoted = env(&[(
            "PATH",
            format!("\"{}\"", exe.parent().unwrap().to_str().unwrap()).as_str(),
        )]);
        assert_eq!(
            resolve_executable("ffmpeg", Some(&quoted), Some(true)),
            Some(exe.to_string_lossy().into_owned())
        );
        std::fs::remove_file(&exe).unwrap();
        let plain = env(&[("PATH", exe.parent().unwrap().to_str().unwrap())]);
        assert_eq!(resolve_executable("ffmpeg", Some(&plain), Some(true)), None);
    }
}
