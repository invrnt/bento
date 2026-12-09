//! CLI home, profiles, endpoint files, and the desktop endpoint file (`architecture/cli-runtime.md`).

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::errors::{CliError, EXIT_USAGE};

pub const DEFAULT_PROFILE: &str = "default";
const LOOPBACK: &[&str] = &["127.0.0.1", "localhost", "::1"];
pub const DATA_DIR_LAYOUT: &[&str] = &["db", "cache", "uploads", "models", "journal", "config"];

fn home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

fn env_value<'a>(environ: &'a HashMap<String, String>, key: &str) -> &'a str {
    environ.get(key).map(|value| value.trim()).unwrap_or("")
}

/// `~` expansion like `Path.expanduser`.
pub fn expand_user(path: &str) -> PathBuf {
    if path == "~" {
        return home_dir();
    }
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        return home_dir().join(rest);
    }
    PathBuf::from(path)
}

pub fn cli_home(environ: &HashMap<String, String>) -> PathBuf {
    let override_ = env_value(environ, "BENTO_HOME");
    if !override_.is_empty() {
        return expand_user(override_);
    }
    if cfg!(windows) {
        let base = environ
            .get("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join("AppData").join("Local"));
        return base.join("Bento CLI");
    }
    if cfg!(target_os = "macos") {
        return home_dir().join("Library").join("Application Support").join("Bento CLI");
    }
    let xdg = env_value(environ, "XDG_DATA_HOME");
    let base = if xdg.is_empty() {
        home_dir().join(".local").join("share")
    } else {
        PathBuf::from(xdg)
    };
    base.join("bento-cli")
}

pub fn desktop_user_data(environ: &HashMap<String, String>) -> PathBuf {
    let override_ = env_value(environ, "BENTO_DESKTOP_USER_DATA");
    if !override_.is_empty() {
        return expand_user(override_);
    }
    if cfg!(windows) {
        let base = environ
            .get("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join("AppData").join("Roaming"));
        return base.join("Bento");
    }
    if cfg!(target_os = "macos") {
        return home_dir().join("Library").join("Application Support").join("Bento");
    }
    let xdg = env_value(environ, "XDG_CONFIG_HOME");
    let base = if xdg.is_empty() {
        home_dir().join(".config")
    } else {
        PathBuf::from(xdg)
    };
    base.join("Bento")
}

pub fn desktop_endpoint_path(environ: &HashMap<String, String>) -> PathBuf {
    desktop_user_data(environ)
        .join("bento-desktop")
        .join("cli-endpoint.json")
}

/// `^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$`
pub fn is_valid_profile_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() || name.len() > 64 {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

pub fn validate_profile_name(name: &str) -> Result<String, CliError> {
    if !is_valid_profile_name(name) {
        let mut details = Map::new();
        details.insert("profile".into(), Value::String(name.to_string()));
        return Err(CliError::new(
            "usage_error",
            "Profile names use letters, digits, '.', '_' or '-' (max 64)",
            details,
            Some(EXIT_USAGE),
        ));
    }
    Ok(name.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub root: PathBuf,
}

impl Profile {
    pub fn load(name: &str, home: &Path) -> Result<Profile, CliError> {
        let name = validate_profile_name(name)?;
        Ok(Profile {
            root: home.join("profiles").join(&name),
            name,
        })
    }

    pub fn data_dir(&self) -> PathBuf {
        self.root.join("data")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn endpoint_file(&self) -> PathBuf {
        self.root.join("endpoint.json")
    }

    pub fn pid_file(&self) -> PathBuf {
        self.root.join("daemon.pid")
    }

    pub fn lock_file(&self) -> PathBuf {
        self.root.join("daemon.lock")
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.json")
    }

    pub fn log_file(&self, name: &str) -> PathBuf {
        self.logs_dir().join(format!("{name}.log"))
    }

    pub fn ensure(&self) -> io::Result<()> {
        let mut directories: Vec<PathBuf> = Vec::new();
        if let Some(profiles) = self.root.parent() {
            if let Some(home) = profiles.parent() {
                directories.push(home.to_path_buf());
            }
            directories.push(profiles.to_path_buf());
        }
        directories.push(self.root.clone());
        directories.push(self.logs_dir());
        directories.push(self.data_dir());
        for directory in directories {
            make_private_dir(&directory)?;
        }
        for child in DATA_DIR_LAYOUT {
            make_private_dir(&self.data_dir().join(child))?;
        }
        Ok(())
    }

    pub fn config(&self) -> Map<String, Value> {
        match read_json(&self.config_file()) {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        }
    }
}

pub fn make_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

pub fn read_json(path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Atomic temp + rename, `0600` on POSIX (the endpoint file holds a bearer token).
pub fn write_private_json(path: &Path, data: &Value) -> io::Result<()> {
    let parent = path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    make_private_dir(&parent)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let temporary = parent.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4().simple()));
    let result = (|| -> io::Result<()> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut handle = options.open(&temporary)?;
        let text = serde_json::to_string(data).map_err(io::Error::other)?;
        handle.write_all(text.as_bytes())?;
        handle.sync_all()?;
        drop(handle);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub kind: String,
    pub url: String,
    pub token: Option<String>,
    pub pid: Option<i64>,
    pub app_version: Option<String>,
    pub started_at: Option<String>,
    pub profile: Option<String>,
}

impl Endpoint {
    pub fn new(kind: &str, url: &str, token: Option<&str>, pid: Option<i64>) -> Self {
        Self {
            kind: kind.to_string(),
            url: url.to_string(),
            token: token.map(str::to_string),
            pid,
            app_version: None,
            started_at: None,
            profile: None,
        }
    }

    /// Everything except the token.
    pub fn public(&self) -> Value {
        json!({
            "kind": self.kind,
            "url": self.url,
            "pid": self.pid,
            "app_version": self.app_version,
            "started_at": self.started_at,
            "profile": self.profile,
        })
    }
}

pub fn read_endpoint(path: &Path) -> Option<Endpoint> {
    let Value::Object(data) = read_json(path)? else {
        return None;
    };
    let url = data.get("url")?.as_str()?;
    if !is_loopback_url(url) {
        return None;
    }
    let text = |key: &str| data.get(key).and_then(Value::as_str).map(str::to_string);
    let kind = match data.get("kind") {
        Some(Value::String(kind)) if !kind.is_empty() => kind.clone(),
        _ => "daemon".to_string(),
    };
    Some(Endpoint {
        kind,
        url: url.trim_end_matches('/').to_string(),
        token: text("token").filter(|token| !token.is_empty()),
        pid: data
            .get("pid")
            .and_then(|pid| if pid.is_boolean() { None } else { pid.as_i64() })
            .filter(|pid| *pid > 0),
        app_version: text("app_version"),
        started_at: text("started_at"),
        profile: text("profile"),
    })
}

pub fn is_loopback_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    if parsed.scheme() != "http" {
        return false;
    }
    let host = match parsed.host() {
        Some(url::Host::Domain(domain)) => domain.to_ascii_lowercase(),
        Some(url::Host::Ipv4(ip)) => ip.to_string(),
        Some(url::Host::Ipv6(ip)) => ip.to_string(),
        None => String::new(),
    };
    LOOPBACK.contains(&host.as_str())
}

pub fn pid_alive(pid: Option<i64>) -> bool {
    let Some(pid) = pid.filter(|pid| *pid > 0 && *pid <= u32::MAX as i64) else {
        return false;
    };
    let target = sysinfo::Pid::from_u32(pid as u32);
    let Ok(mut system) = sysinfo::System::new() else {
        return false;
    };
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(&[target]),
        true,
        sysinfo::ProcessRefreshKind::nothing(),
    );
    match system.process(target) {
        // A daemon this process started and that already exited is a zombie until reaped.
        Some(process) => !matches!(
            process.status(),
            sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead
        ),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_directories_and_private_files() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = Profile::load("work", &tmp.path().join("home")).unwrap();
        profile.ensure().unwrap();
        assert_eq!(
            profile.data_dir(),
            tmp.path().join("home").join("profiles").join("work").join("data")
        );
        assert!(profile.data_dir().join("db").is_dir());
        write_private_json(&profile.endpoint_file(), &json!({"url": "http://127.0.0.1:1"})).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&profile.root).unwrap().permissions().mode() & 0o777, 0o700);
            assert_eq!(
                fs::metadata(profile.endpoint_file()).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let error = Profile::load("../evil", tmp.path()).unwrap_err();
        assert_eq!(error.exit_code, 2);
    }

    #[test]
    fn endpoint_files_must_be_loopback() {
        let tmp = tempfile::tempdir().unwrap();
        let good = tmp.path().join("good.json");
        write_private_json(
            &good,
            &json!({"url": "http://127.0.0.1:5000/", "token": "t", "pid": 12, "kind": "desktop"}),
        )
        .unwrap();
        let endpoint = read_endpoint(&good).unwrap();
        assert_eq!(
            endpoint,
            Endpoint::new("desktop", "http://127.0.0.1:5000", Some("t"), Some(12))
        );
        assert!(endpoint.public().get("token").is_none());
        let bad = tmp.path().join("bad.json");
        write_private_json(&bad, &json!({"url": "http://evil.example:5000", "pid": 12})).unwrap();
        assert!(read_endpoint(&bad).is_none());
        assert!(!is_loopback_url("https://127.0.0.1"));
        assert!(is_loopback_url("http://[::1]:80"));
        assert!(read_endpoint(&tmp.path().join("missing.json")).is_none());
    }

    #[test]
    fn pid_alive_checks() {
        assert!(pid_alive(Some(std::process::id() as i64)));
        assert!(!pid_alive(None));
        assert!(!pid_alive(Some((1 << 22) + 12345)));
    }

    #[test]
    fn profile_names() {
        assert!(is_valid_profile_name("default"));
        assert!(is_valid_profile_name("a.b_c-1"));
        assert!(!is_valid_profile_name(".hidden"));
        assert!(!is_valid_profile_name(""));
        assert!(!is_valid_profile_name(&"a".repeat(65)));
    }
}
