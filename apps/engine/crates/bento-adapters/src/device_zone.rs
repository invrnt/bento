//! Host time zone for desktop and Docker (`TimeZonePort`). Android uses the bridge adapter instead.

use std::collections::HashMap;
#[cfg(not(windows))]
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use bento_ports::device::TimeZonePort;

pub const LOCALTIME: &str = "/etc/localtime";
const ZONEINFO_MARKER: &str = "zoneinfo";

/// Default time zone database paths on POSIX: where the system time zone database is looked up.
#[cfg(not(windows))]
const TZPATH: &[&str] = &[
    "/usr/share/zoneinfo",
    "/usr/lib/zoneinfo",
    "/usr/share/lib/zoneinfo",
    "/etc/zoneinfo",
];

/// `TZ` env var, then the `/etc/localtime` symlink target under a `zoneinfo` directory (on Windows, the zone set in
/// the system), else None.
///
/// Every candidate is validated against the system time zone database; on Windows, against the one built into the
/// engine.
#[derive(Debug, Clone)]
pub struct SystemTimeZone {
    /// `None` reads the live process environment.
    environ: Option<HashMap<String, String>>,
    localtime: PathBuf,
}

impl Default for SystemTimeZone {
    fn default() -> Self {
        Self::new(None, PathBuf::from(LOCALTIME))
    }
}

impl SystemTimeZone {
    pub fn new(environ: Option<HashMap<String, String>>, localtime: PathBuf) -> Self {
        Self { environ, localtime }
    }

    pub fn current_zone(&self) -> Option<String> {
        let tz = match &self.environ {
            Some(environ) => environ.get("TZ").cloned(),
            None => std::env::var_os("TZ").and_then(|value| value.into_string().ok()),
        };
        valid(from_env(tz.as_deref()))
            .or_else(|| valid(from_symlink(&self.localtime)))
            .or_else(|| valid(from_windows()))
    }
}

impl TimeZonePort for SystemTimeZone {
    fn current_zone(&self) -> Option<String> {
        SystemTimeZone::current_zone(self)
    }
}

fn from_env(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let trimmed = raw.trim();
    let value = trimmed.strip_prefix(':').unwrap_or(trimmed);
    if value.is_empty() {
        return None;
    }
    if value.starts_with('/') {
        return zone_from_path(Path::new(value));
    }
    Some(value.to_string())
}

fn from_symlink(path: &Path) -> Option<String> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_symlink() {
        return None;
    }
    let mut target = std::fs::read_link(path).ok()?;
    if !target.is_absolute() {
        target = normpath(&path.parent().unwrap_or_else(|| Path::new("")).join(target));
    }
    zone_from_path(&target)
}

/// The zone set in Windows as an IANA name. Read every time: it can change while the engine runs.
#[cfg(windows)]
fn from_windows() -> Option<String> {
    iana_time_zone::get_timezone()
        .inspect_err(|error| tracing::debug!(%error, "could not read the time zone of Windows"))
        .ok()
}

#[cfg(not(windows))]
fn from_windows() -> Option<String> {
    None
}

/// `os.path.normpath`: lexical removal of `.`, `..` and repeated separators.
fn normpath(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `/usr/share/zoneinfo/America/Bogota` -> `America/Bogota` (last `zoneinfo` path segment wins).
fn zone_from_path(path: &Path) -> Option<String> {
    let parts: Vec<String> = path
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    let index = parts.iter().rposition(|part| part == ZONEINFO_MARKER)?;
    let mut rest = &parts[index + 1..];
    // Some distributions keep `posix/` and `right/` copies of the database.
    if rest.first().is_some_and(|first| first == "posix" || first == "right") {
        rest = &rest[1..];
    }
    let zone = rest.join("/");
    (!zone.is_empty()).then_some(zone)
}

fn valid(name: Option<String>) -> Option<String> {
    let name = name?;
    if name.is_empty() || name.starts_with('/') || name.split('/').any(|part| part == "..") {
        return None;
    }
    if name.contains('\\') || name.contains('\0') {
        return None;
    }
    #[cfg(windows)]
    let known = bento_domain::photo_time::is_known_zone(&name);
    #[cfg(not(windows))]
    let known = TZPATH.iter().any(|root| is_tzif(&Path::new(root).join(&name)));
    known.then_some(name)
}

/// A regular file in the TZif format (what `zoneinfo.ZoneInfo` accepts).
#[cfg(not(windows))]
fn is_tzif(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return false;
    }
    let mut magic = [0_u8; 4];
    file.read_exact(&mut magic).is_ok() && &magic == b"TZif"
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn link(directory: &Path, target: &str) -> PathBuf {
        let link = directory.join("localtime");
        std::os::unix::fs::symlink(target, &link).unwrap();
        link
    }

    fn environ(pairs: &[(&str, &str)]) -> Option<HashMap<String, String>> {
        Some(
            pairs
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
        )
    }

    /// The tests need the system time zone database.
    fn has_tzdata() -> bool {
        valid(Some("America/Bogota".to_string())).is_some()
    }

    #[test]
    fn tz_env_wins() {
        if !has_tzdata() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let zone = SystemTimeZone::new(
            environ(&[("TZ", "America/Bogota")]),
            link(tmp.path(), "/usr/share/zoneinfo/Europe/Madrid"),
        );
        assert_eq!(zone.current_zone().as_deref(), Some("America/Bogota"));
    }

    #[test]
    fn tz_env_accepts_colon_and_zoneinfo_paths() {
        if !has_tzdata() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("none");
        assert_eq!(
            SystemTimeZone::new(environ(&[("TZ", ":Europe/Madrid")]), missing.clone())
                .current_zone()
                .as_deref(),
            Some("Europe/Madrid")
        );
        assert_eq!(
            SystemTimeZone::new(environ(&[("TZ", "/usr/share/zoneinfo/Asia/Tokyo")]), missing)
                .current_zone()
                .as_deref(),
            Some("Asia/Tokyo")
        );
    }

    #[test]
    fn invalid_tz_falls_back_to_localtime_symlink() {
        if !has_tzdata() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let localtime = link(tmp.path(), "/usr/share/zoneinfo/posix/America/Santiago");
        assert_eq!(
            SystemTimeZone::new(environ(&[("TZ", "Mars/Olympus")]), localtime)
                .current_zone()
                .as_deref(),
            Some("America/Santiago")
        );
    }

    #[test]
    fn unknown_when_nothing_is_usable() {
        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("localtime");
        std::fs::write(&plain, b"TZif").unwrap();
        assert_eq!(SystemTimeZone::new(environ(&[]), plain).current_zone(), None);
        assert_eq!(
            SystemTimeZone::new(environ(&[("TZ", "")]), tmp.path().join("missing")).current_zone(),
            None
        );
        let other = tmp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        assert_eq!(
            SystemTimeZone::new(environ(&[]), link(&other, "/somewhere/else")).current_zone(),
            None
        );
    }

    #[test]
    fn zone_from_path_takes_the_last_zoneinfo_segment() {
        assert_eq!(
            zone_from_path(Path::new("/usr/share/zoneinfo/America/Bogota")).as_deref(),
            Some("America/Bogota")
        );
        assert_eq!(
            zone_from_path(Path::new("/x/zoneinfo/right/UTC")).as_deref(),
            Some("UTC")
        );
        assert_eq!(zone_from_path(Path::new("/usr/share/zoneinfo")), None);
        assert_eq!(zone_from_path(Path::new("/etc/elsewhere")), None);
        assert_eq!(valid(Some("../etc/passwd".to_string())), None);
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    fn zone(tz: Option<&str>) -> Option<String> {
        let environ = tz
            .map(|value| ("TZ".to_string(), value.to_string()))
            .into_iter()
            .collect();
        SystemTimeZone::new(Some(environ), PathBuf::from(LOCALTIME)).current_zone()
    }

    #[test]
    fn the_zone_of_windows_is_a_known_iana_zone() {
        let reported = iana_time_zone::get_timezone().unwrap();
        assert!(bento_domain::photo_time::is_known_zone(&reported), "{reported}");
        assert_eq!(zone(None), Some(reported));
    }

    #[test]
    fn tz_env_wins_and_an_invalid_one_falls_back_to_windows() {
        assert_eq!(zone(Some("America/Bogota")).as_deref(), Some("America/Bogota"));
        assert_eq!(zone(Some(":Europe/Madrid")).as_deref(), Some("Europe/Madrid"));
        for invalid in ["", "Mars/Olympus", "../UTC"] {
            assert_eq!(zone(Some(invalid)), zone(None), "{invalid}");
        }
        assert!(zone(None).is_some());
    }
}
