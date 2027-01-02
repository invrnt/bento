//! On-demand installer and status manager for optional desktop/CLI runtime addons (`ocr`, `llama-server`, `faces`,
//! `pets`).
//!
//! Base Bento packages ship slim (without the helpers or llama-server). When a user enables OCR, Smart Search or
//! People, this module downloads the platform-matched addon archive, verifies its SHA-256 digest against an
//! explicit digest or the release `SHA256SUMS` (mandatory: no published checksum means no install), safely
//! extracts it into `<data_dir>/runtimes/<addon_id>/`, and marks it executable.

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bento_domain::file_io::sha256_file;
use parking_lot::Mutex;
use serde_json::{Map, Value, json};
use tokio::io::AsyncWriteExt;

use crate::models::filesystem_store::resolve_lenient;
use crate::runtime::llama_server_process::{
    ResolveLlamaServerOptions, is_executable, resolve_llama_server_binary, token_hex,
};

const LOGGER: &str = "bento.runtime.addons";

pub const VALID_ADDONS: [&str; 4] = ["ocr", "llama-server", "faces", "pets"];
pub const ADDONS_BASE_URL_ENV: &str = "BENTO_ADDONS_BASE_URL";
pub const OCR_BINARY_PATH_ENV: &str = "BENTO_OCR_BINARY_PATH";
/// Overrides the `bento-faces` executable (development and tests).
pub const FACES_BINARY_PATH_ENV: &str = "BENTO_FACES_BINARY_PATH";
/// Overrides the `bento-pets` executable (development and tests).
pub const PETS_BINARY_PATH_ENV: &str = "BENTO_PETS_BINARY_PATH";
pub const DEFAULT_RELEASE_BASE_URL: &str = "https://github.com/invrnt/bento/releases/latest/download";
const CHUNK_BYTES: usize = 256 * 1024;
/// 1 GiB: refuse anything larger to avoid filling the disk.
pub const MAX_ADDON_ARCHIVE_BYTES: i64 = 1024 * 1024 * 1024;
const MAX_SHA256SUMS_BYTES: usize = 1024 * 1024;
const MAX_ERROR_CHARS: usize = 240;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AddonError {
    /// `Unknown addon: …`.
    #[error("Unknown addon: {0}")]
    UnknownAddon(String),
    /// `AddonChecksumUnavailableError`: no SHA-256 digest could be obtained; installing unverified is refused.
    #[error("{0}")]
    ChecksumUnavailable(String),
    #[error("{0}")]
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AddonState {
    NotInstalled,
    Downloading,
    Verifying,
    Ready,
    Error,
}

impl AddonState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotInstalled => "not_installed",
            Self::Downloading => "downloading",
            Self::Verifying => "verifying",
            Self::Ready => "ready",
            Self::Error => "error",
        }
    }
}

impl std::str::FromStr for AddonState {
    type Err = AddonError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "not_installed" => Ok(Self::NotInstalled),
            "downloading" => Ok(Self::Downloading),
            "verifying" => Ok(Self::Verifying),
            "ready" => Ok(Self::Ready),
            "error" => Ok(Self::Error),
            other => Err(AddonError::Failed(format!("Unknown addon state: {other}"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonStatus {
    pub id: String,
    pub installed: bool,
    pub state: AddonState,
    /// `none` | `builtin` | `bundled` | `downloaded`.
    pub source: String,
    pub bytes_done: i64,
    pub bytes_total: i64,
    pub error: Option<String>,
    pub executable: Option<String>,
}

impl AddonStatus {
    pub fn new(id: &str, installed: bool, state: AddonState, source: &str) -> Self {
        Self {
            id: id.to_string(),
            installed,
            state,
            source: source.to_string(),
            bytes_done: 0,
            bytes_total: 0,
            error: None,
            executable: None,
        }
    }

    pub fn as_dict(&self) -> Map<String, Value> {
        let value = json!({
            "id": self.id,
            "installed": self.installed,
            "state": self.state.as_str(),
            "source": self.source,
            "bytes_done": self.bytes_done,
            "bytes_total": self.bytes_total,
            "error": self.error,
        });
        match value {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }
}

fn normalize_sha256(value: &str) -> Option<String> {
    let digest = value.trim().to_ascii_lowercase();
    (digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit())).then_some(digest)
}

pub fn host_platform_id() -> (String, String) {
    let system = match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let machine = std::env::consts::ARCH.to_ascii_lowercase();
    let arch = match machine.as_str() {
        "x86_64" | "amd64" => "x64".to_string(),
        "aarch64" | "arm64" => "arm64".to_string(),
        _ => machine.clone(),
    };
    (system.to_string(), arch)
}

pub fn addon_executable_name(addon_id: &str, windows: Option<bool>) -> String {
    let is_win = windows.unwrap_or(cfg!(windows));
    let base = match addon_id {
        "ocr" => "bento-ocr",
        "faces" => "bento-faces",
        "pets" => "bento-pets",
        _ => "llama-server",
    };
    if is_win {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

pub fn addon_archive_name(addon_id: &str, system: Option<&str>, arch: Option<&str>) -> String {
    let (os_name, arch_name) = host_platform_id();
    let os_name = system.map(str::to_string).unwrap_or(os_name);
    let arch_name = arch.map(str::to_string).unwrap_or(arch_name);
    let ext = if os_name == "win32" { "zip" } else { "tar.gz" };
    let prefix = match addon_id {
        "ocr" => "bento-ocr",
        "faces" => "bento-faces",
        "pets" => "bento-pets",
        _ => "bento-llama-server",
    };
    format!("{prefix}-{os_name}-{arch_name}.{ext}")
}

pub fn addon_runtime_dir(data_dir: &Path, addon_id: &str) -> PathBuf {
    resolve_lenient(&expand_user(data_dir)).join("runtimes").join(addon_id)
}

pub fn downloaded_addon_binary(data_dir: &Path, addon_id: &str, windows: Option<bool>) -> Option<PathBuf> {
    let candidate = addon_runtime_dir(data_dir, addon_id).join(addon_executable_name(addon_id, windows));
    (candidate.is_file() && (is_executable(&candidate) || cfg!(windows))).then_some(candidate)
}

/// The executable `variable` names (in `environ`, or the process environment), else the installed addon.
fn resolve_helper_binary(
    addon_id: &str,
    variable: &str,
    data_dir: Option<&Path>,
    environ: Option<&HashMap<String, String>>,
) -> Option<PathBuf> {
    let override_path = match environ {
        Some(map) => map.get(variable).cloned(),
        None => std::env::var(variable).ok(),
    }
    .unwrap_or_default();
    let override_path = override_path.trim();
    if !override_path.is_empty() {
        let path = expand_user(Path::new(override_path));
        if path.is_file() && (is_executable(&path) || cfg!(windows)) {
            return Some(path);
        }
    }
    data_dir.and_then(|dir| downloaded_addon_binary(dir, addon_id, None))
}

pub fn resolve_ocr_binary(data_dir: Option<&Path>, environ: Option<&HashMap<String, String>>) -> Option<PathBuf> {
    resolve_helper_binary("ocr", OCR_BINARY_PATH_ENV, data_dir, environ)
}

/// The `bento-faces` helper: [`FACES_BINARY_PATH_ENV`] when it names an executable, else the installed addon.
pub fn resolve_faces_binary(data_dir: Option<&Path>, environ: Option<&HashMap<String, String>>) -> Option<PathBuf> {
    resolve_helper_binary("faces", FACES_BINARY_PATH_ENV, data_dir, environ)
}

/// The `bento-pets` helper: [`PETS_BINARY_PATH_ENV`] when it names an executable, else the installed addon.
pub fn resolve_pets_binary(data_dir: Option<&Path>, environ: Option<&HashMap<String, String>>) -> Option<PathBuf> {
    resolve_helper_binary("pets", PETS_BINARY_PATH_ENV, data_dir, environ)
}

/// The engine has no in-process OCR runtime, so OCR always
/// comes from the `bento-ocr` helper addon.
fn in_process_rapidocr_available() -> bool {
    false
}

fn expand_user(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix('~')
        && (rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\'))
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest.trim_start_matches(['/', '\\']));
    }
    path.to_path_buf()
}

fn parse_sha256sums(text: &str) -> HashMap<String, String> {
    let mut result = HashMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((digest, name)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let name = name.trim().trim_start_matches('*');
        if let Some(digest) = normalize_sha256(digest) {
            result.insert(name.to_string(), digest);
        }
    }
    result
}

fn unsafe_member(path: &Path) -> bool {
    path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
}

fn lexical_join(base: &Path, relative: &Path) -> PathBuf {
    let mut out = base.to_path_buf();
    for component in relative.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            Component::Normal(part) => out.push(part),
            Component::RootDir | Component::Prefix(_) => return PathBuf::from("/"),
        }
    }
    out
}

fn safe_extract_tar(archive: &Path, target_dir: &Path) -> Result<(), AddonError> {
    let fail = |message: String| AddonError::Failed(message);
    let target = resolve_lenient(target_dir);
    let open = || -> Result<tar::Archive<flate2::read::GzDecoder<fs::File>>, AddonError> {
        let file = fs::File::open(archive).map_err(|e| fail(format!("Could not open the archive ({:?})", e.kind())))?;
        Ok(tar::Archive::new(flate2::read::GzDecoder::new(file)))
    };
    // Pass 1: every member path and link stays inside the target.
    let mut reader = open()?;
    let entries = reader
        .entries()
        .map_err(|e| fail(format!("Unreadable archive ({e})")))?;
    for entry in entries {
        let entry = entry.map_err(|e| fail(format!("Unreadable archive ({e})")))?;
        let member = entry
            .path()
            .map_err(|e| fail(format!("Unreadable archive ({e})")))?
            .into_owned();
        let shown = member.display().to_string();
        if unsafe_member(&member) {
            return Err(fail(format!("Unsafe archive path: {shown}")));
        }
        let kind = entry.header().entry_type();
        if kind.is_symlink() || kind.is_hard_link() {
            let link = entry
                .link_name()
                .map_err(|e| fail(format!("Unreadable archive ({e})")))?
                .map(|l| l.into_owned())
                .unwrap_or_default();
            let base = if kind.is_hard_link() {
                target.clone()
            } else {
                lexical_join(&target, member.parent().unwrap_or(Path::new("")))
            };
            let link_target = if link.is_absolute() {
                link.clone()
            } else {
                lexical_join(&base, &link)
            };
            if !link_target.starts_with(&target) {
                return Err(fail(format!("Unsafe archive symlink: {shown}")));
            }
        }
        if !(kind.is_file() || kind.is_dir() || kind.is_symlink() || kind.is_hard_link() || kind.is_contiguous()) {
            // Devices, FIFOs and other special files are refused (`filter="data"`).
            if !kind.is_pax_global_extensions() && !kind.is_pax_local_extensions() && !kind.is_gnu_longname() {
                return Err(fail(format!("Unsafe archive member: {shown}")));
            }
        }
        let destination = lexical_join(&target, &member);
        if destination != target && !destination.starts_with(&target) {
            return Err(fail(format!("Unsafe archive destination: {shown}")));
        }
    }
    // Pass 2: extract, without setuid/setgid bits or ownership.
    let mut reader = open()?;
    reader.set_preserve_permissions(false);
    reader.set_overwrite(true);
    let entries = reader
        .entries()
        .map_err(|e| fail(format!("Unreadable archive ({e})")))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| fail(format!("Unreadable archive ({e})")))?;
        let unpacked = entry
            .unpack_in(&target)
            .map_err(|e| fail(format!("Could not extract the archive ({e})")))?;
        if !unpacked {
            return Err(fail("Unsafe archive destination".to_string()));
        }
    }
    Ok(())
}

fn safe_extract_zip(archive: &Path, target_dir: &Path) -> Result<(), AddonError> {
    let fail = |message: String| AddonError::Failed(message);
    let target = resolve_lenient(target_dir);
    let file = fs::File::open(archive).map_err(|e| fail(format!("Could not open the archive ({:?})", e.kind())))?;
    let mut handle = zip::ZipArchive::new(file).map_err(|e| fail(format!("Unreadable zip ({e})")))?;
    for index in 0..handle.len() {
        let info = handle
            .by_index(index)
            .map_err(|e| fail(format!("Unreadable zip ({e})")))?;
        let name = info.name().unwrap_or_default().to_string();
        let member = PathBuf::from(name.replace('\\', "/"));
        if unsafe_member(&member) || info.enclosed_name().is_none() {
            return Err(fail(format!("Unsafe zip path: {name}")));
        }
        let destination = lexical_join(&target, &member);
        if destination != target && !destination.starts_with(&target) {
            return Err(fail(format!("Unsafe zip destination: {name}")));
        }
    }
    // Every member path validated above.
    handle
        .extract(&target)
        .map_err(|e| fail(format!("Could not extract the archive ({e})")))
}

fn locate_extracted_root(staging_dir: &Path, executable_name: &str) -> Result<PathBuf, AddonError> {
    if staging_dir.join(executable_name).is_file() {
        return Ok(staging_dir.to_path_buf());
    }
    let mut matches: Vec<PathBuf> = walkdir::WalkDir::new(staging_dir)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_file() && entry.file_name().to_string_lossy() == executable_name)
        .map(|entry| entry.into_path())
        .collect();
    if matches.is_empty() {
        return Err(AddonError::Failed(format!(
            "Downloaded addon archive does not contain {executable_name}"
        )));
    }
    // Prefer the shallowest match.
    matches.sort_by_key(|path| path.components().count());
    Ok(matches[0]
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| staging_dir.to_path_buf()))
}

#[derive(Debug, Clone, Default)]
pub struct RuntimeAddonManagerOptions {
    pub base_url: Option<String>,
    pub app_version: Option<String>,
    pub bundled_llama_path: Option<PathBuf>,
    pub max_archive_bytes: Option<i64>,
}

/// Manages status, background downloads, verification, and removal of optional runtime addons.
///
/// Cheap to clone: clones share the live statuses and the background installs.
#[derive(Clone)]
pub struct RuntimeAddonManager {
    data_dir: PathBuf,
    base_url: String,
    app_version: String,
    bundled_llama_path: Option<PathBuf>,
    max_archive_bytes: i64,
    live: Arc<Mutex<HashMap<String, AddonStatus>>>,
    tasks: Arc<Mutex<HashMap<String, tokio::task::JoinHandle<AddonStatus>>>>,
}

impl RuntimeAddonManager {
    pub fn new(data_dir: &Path, options: RuntimeAddonManagerOptions) -> Self {
        let from_env = std::env::var(ADDONS_BASE_URL_ENV).unwrap_or_default();
        let base_url = options
            .base_url
            .filter(|url| !url.is_empty())
            .or_else(|| Some(from_env.trim().to_string()).filter(|url| !url.is_empty()))
            .unwrap_or_else(|| DEFAULT_RELEASE_BASE_URL.to_string());
        Self {
            data_dir: resolve_lenient(&expand_user(data_dir)),
            base_url: base_url.trim_end_matches('/').to_string(),
            app_version: options
                .app_version
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "0.1.0".to_string()),
            bundled_llama_path: options.bundled_llama_path,
            max_archive_bytes: options.max_archive_bytes.unwrap_or(MAX_ADDON_ARCHIVE_BYTES),
            live: Arc::new(Mutex::new(HashMap::new())),
            tasks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn check(addon_id: &str) -> Result<(), AddonError> {
        if VALID_ADDONS.contains(&addon_id) {
            Ok(())
        } else {
            Err(AddonError::UnknownAddon(addon_id.to_string()))
        }
    }

    fn set_live(&self, status: AddonStatus) {
        self.live.lock().insert(status.id.clone(), status);
    }

    fn update_live(&self, addon_id: &str, update: impl FnOnce(&mut AddonStatus)) {
        if let Some(status) = self.live.lock().get_mut(addon_id) {
            update(status);
        }
    }

    pub fn status(&self, addon_id: &str) -> Result<AddonStatus, AddonError> {
        Self::check(addon_id)?;
        let live = self.live.lock().get(addon_id).cloned();
        if let Some(live) = &live
            && matches!(live.state, AddonState::Downloading | AddonState::Verifying)
        {
            return Ok(live.clone());
        }
        if let Some(resolved) = self.detect_installed(addon_id) {
            return Ok(resolved);
        }
        if let Some(live) = live
            && live.state == AddonState::Error
        {
            return Ok(live);
        }
        Ok(AddonStatus::new(addon_id, false, AddonState::NotInstalled, "none"))
    }

    pub fn list_statuses(&self) -> Vec<AddonStatus> {
        VALID_ADDONS.iter().filter_map(|id| self.status(id).ok()).collect()
    }

    /// Starts a background install (on the current tokio runtime) and returns the initial status.
    pub fn start_install(&self, addon_id: &str, expected_sha256: Option<String>) -> Result<AddonStatus, AddonError> {
        let current = self.status(addon_id)?;
        if current.installed {
            return Ok(current);
        }
        let mut tasks = self.tasks.lock();
        if tasks.get(addon_id).is_some_and(|task| !task.is_finished()) {
            return Ok(current);
        }
        let initial = AddonStatus::new(addon_id, false, AddonState::Downloading, "none");
        self.set_live(initial.clone());
        let manager = self.clone();
        let id = addon_id.to_string();
        let task = tokio::spawn(async move {
            match manager.install(&id, expected_sha256.as_deref()).await {
                Ok(status) => status,
                Err(err) => {
                    let mut failed = AddonStatus::new(&id, false, AddonState::Error, "none");
                    failed.error = Some(err.to_string());
                    failed
                }
            }
        });
        tasks.insert(addon_id.to_string(), task);
        Ok(initial)
    }

    pub async fn install(&self, addon_id: &str, expected_sha256: Option<&str>) -> Result<AddonStatus, AddonError> {
        Self::check(addon_id)?;
        if let Some(detected) = self.detect_installed(addon_id) {
            self.set_live(detected.clone());
            return Ok(detected);
        }
        let archive_name = addon_archive_name(addon_id, None, None);
        let runtimes_root = self.data_dir.join("runtimes");
        fs::create_dir_all(&runtimes_root)
            .map_err(|e| AddonError::Failed(format!("Could not create the runtimes directory ({:?})", e.kind())))?;
        self.set_live(AddonStatus::new(addon_id, false, AddonState::Downloading, "none"));

        let tmp_root = runtimes_root.join(format!(".tmp-{addon_id}-{}", token_hex(4)));
        let result = match fs::create_dir(&tmp_root) {
            Ok(()) => {
                self.install_into(addon_id, &archive_name, &runtimes_root, &tmp_root, expected_sha256)
                    .await
            }
            Err(err) => Err(AddonError::Failed(format!(
                "Could not create a staging directory ({:?})",
                err.kind()
            ))),
        };
        let _ = fs::remove_dir_all(&tmp_root);
        match result {
            Ok(ready) => {
                self.set_live(ready.clone());
                tracing::info!(target: LOGGER, "Installed optional runtime addon {} ({})", addon_id, archive_name);
                Ok(ready)
            }
            Err(err) => {
                tracing::warn!(target: LOGGER, "Addon install failed for {}: {}", addon_id, err);
                let previous = self.live.lock().get(addon_id).cloned();
                let mut failed = AddonStatus::new(addon_id, false, AddonState::Error, "none");
                failed.bytes_done = previous.as_ref().map(|s| s.bytes_done).unwrap_or(0);
                failed.bytes_total = previous.as_ref().map(|s| s.bytes_total).unwrap_or(0);
                failed.error = Some(err.to_string().chars().take(MAX_ERROR_CHARS).collect());
                self.set_live(failed.clone());
                Ok(failed)
            }
        }
    }

    async fn install_into(
        &self,
        addon_id: &str,
        archive_name: &str,
        runtimes_root: &Path,
        tmp_root: &Path,
        expected_sha256: Option<&str>,
    ) -> Result<AddonStatus, AddonError> {
        let archive_url = format!("{}/{archive_name}", self.base_url);
        let sums_url = format!("{}/SHA256SUMS", self.base_url);
        let archive_path = tmp_root.join(archive_name);
        let mut digest_expected = match expected_sha256.filter(|d| !d.is_empty()) {
            Some(given) => Some(
                normalize_sha256(given)
                    .ok_or_else(|| AddonError::Failed("Invalid expected SHA-256 digest".to_string()))?,
            ),
            None => None,
        };
        let user_agent = format!("bento/{}", self.app_version);
        let client = crate::http_client::client_builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(120))
            .build()
            .map_err(|e| AddonError::Failed(format!("Could not build the HTTP client ({e})")))?;
        if digest_expected.is_none() {
            digest_expected = Some(
                self.fetch_published_digest(&client, &sums_url, archive_name, &user_agent)
                    .await?,
            );
        }
        let digest_expected = digest_expected.unwrap_or_default();

        let mut response = client
            .get(&archive_url)
            .header(reqwest::header::USER_AGENT, &user_agent)
            .send()
            .await
            .map_err(|e| AddonError::Failed(format!("Download failed ({e})")))?;
        if response.status().as_u16() != 200 {
            return Err(AddonError::Failed(format!(
                "Download failed with HTTP {}",
                response.status().as_u16()
            )));
        }
        let total: i64 = response
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        if total > self.max_archive_bytes {
            return Err(AddonError::Failed(format!(
                "Addon archive is too large ({total} bytes; limit {})",
                self.max_archive_bytes
            )));
        }
        let mut downloading = AddonStatus::new(addon_id, false, AddonState::Downloading, "none");
        downloading.bytes_total = total;
        self.set_live(downloading);
        let mut handle = tokio::fs::File::create(&archive_path)
            .await
            .map_err(|e| AddonError::Failed(format!("Could not write the archive ({:?})", e.kind())))?;
        let mut done: i64 = 0;
        loop {
            let chunk = response
                .chunk()
                .await
                .map_err(|e| AddonError::Failed(format!("Download failed ({e})")))?;
            let Some(chunk) = chunk else { break };
            for piece in chunk.chunks(CHUNK_BYTES) {
                done += piece.len() as i64;
                if done > self.max_archive_bytes {
                    return Err(AddonError::Failed(format!(
                        "Addon archive exceeds the size limit of {} bytes",
                        self.max_archive_bytes
                    )));
                }
                handle
                    .write_all(piece)
                    .await
                    .map_err(|e| AddonError::Failed(format!("Could not write the archive ({:?})", e.kind())))?;
                self.update_live(addon_id, |status| {
                    status.bytes_done = done;
                    status.bytes_total = total.max(done);
                });
            }
        }
        handle
            .flush()
            .await
            .map_err(|e| AddonError::Failed(format!("Could not write the archive ({:?})", e.kind())))?;
        drop(handle);

        self.update_live(addon_id, |status| status.state = AddonState::Verifying);
        let to_hash = archive_path.clone();
        let actual_sha256 = tokio::task::spawn_blocking(move || sha256_file(&to_hash))
            .await
            .map_err(|_| AddonError::Failed("Verification was interrupted".to_string()))?
            .map_err(|e| AddonError::Failed(format!("Could not read the archive ({:?})", e.kind())))?;
        if actual_sha256.to_ascii_lowercase() != digest_expected {
            return Err(AddonError::Failed(
                "Downloaded addon failed SHA-256 verification".to_string(),
            ));
        }

        let extract_dir = tmp_root.join("extract");
        fs::create_dir(&extract_dir)
            .map_err(|e| AddonError::Failed(format!("Could not create the extract dir ({:?})", e.kind())))?;
        let (archive, target) = (archive_path.clone(), extract_dir.clone());
        let is_zip = archive_name.ends_with(".zip");
        tokio::task::spawn_blocking(move || {
            if is_zip {
                safe_extract_zip(&archive, &target)
            } else {
                safe_extract_tar(&archive, &target)
            }
        })
        .await
        .map_err(|_| AddonError::Failed("Extraction was interrupted".to_string()))??;

        let exec_name = addon_executable_name(addon_id, None);
        let source_root = locate_extracted_root(&extract_dir, &exec_name)?;
        let exec_file = source_root.join(&exec_name);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&exec_file)
                .map(|m| m.permissions().mode())
                .map_err(|e| AddonError::Failed(format!("Could not stat the executable ({:?})", e.kind())))?;
            fs::set_permissions(&exec_file, fs::Permissions::from_mode(mode | 0o111))
                .map_err(|e| AddonError::Failed(format!("Could not mark it executable ({:?})", e.kind())))?;
        }
        let meta = json!({
            "id": addon_id,
            "archive": archive_name,
            "sha256": actual_sha256,
            "installed_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, false),
        });
        let text = serde_json::to_string_pretty(&meta).unwrap_or_default() + "\n";
        fs::write(source_root.join("addon.json"), text)
            .map_err(|e| AddonError::Failed(format!("Could not write addon.json ({:?})", e.kind())))?;

        let target_dir = addon_runtime_dir(&self.data_dir, addon_id);
        let backup_dir = runtimes_root.join(format!(".old-{addon_id}"));
        if backup_dir.exists() {
            let _ = fs::remove_dir_all(&backup_dir);
        }
        if target_dir.exists() {
            fs::rename(&target_dir, &backup_dir)
                .map_err(|e| AddonError::Failed(format!("Could not replace the old addon ({:?})", e.kind())))?;
        }
        fs::rename(&source_root, &target_dir)
            .map_err(|e| AddonError::Failed(format!("Could not install the addon ({:?})", e.kind())))?;
        if backup_dir.exists() {
            let _ = fs::remove_dir_all(&backup_dir);
        }
        let (bytes_done, bytes_total) = self
            .live
            .lock()
            .get(addon_id)
            .map(|s| (s.bytes_done, s.bytes_total))
            .unwrap_or((done, total));
        let mut ready = AddonStatus::new(addon_id, true, AddonState::Ready, "downloaded");
        ready.bytes_done = bytes_done;
        ready.bytes_total = bytes_total;
        ready.executable = Some(target_dir.join(&exec_name).to_string_lossy().into_owned());
        Ok(ready)
    }

    /// The archive digest from the release `SHA256SUMS`, or a refusal before anything is downloaded.
    async fn fetch_published_digest(
        &self,
        client: &reqwest::Client,
        sums_url: &str,
        archive_name: &str,
        user_agent: &str,
    ) -> Result<String, AddonError> {
        let refusal = format!("No SHA-256 checksum published for {archive_name}; refusing to install");
        let response = match client
            .get(sums_url)
            .header(reqwest::header::USER_AGENT, user_agent)
            .send()
            .await
        {
            Ok(response) => response,
            Err(err) => {
                let kind = if err.is_timeout() {
                    "TimeoutException"
                } else {
                    "ConnectError"
                };
                tracing::warn!(target: LOGGER, "Could not fetch SHA256SUMS for {}: {}", archive_name, kind);
                return Err(AddonError::ChecksumUnavailable(refusal));
            }
        };
        if response.status().as_u16() != 200 {
            tracing::warn!(target: LOGGER, "SHA256SUMS for {} returned HTTP {}", archive_name, response.status().as_u16());
            return Err(AddonError::ChecksumUnavailable(refusal));
        }
        let body = response
            .bytes()
            .await
            .map_err(|_| AddonError::ChecksumUnavailable(refusal.clone()))?;
        let text = String::from_utf8_lossy(&body[..body.len().min(MAX_SHA256SUMS_BYTES)]).into_owned();
        match parse_sha256sums(&text).remove(archive_name) {
            Some(digest) => Ok(digest),
            None => {
                tracing::warn!(target: LOGGER, "SHA256SUMS has no entry for {}", archive_name);
                Err(AddonError::ChecksumUnavailable(refusal))
            }
        }
    }

    pub fn remove(&self, addon_id: &str) -> Result<AddonStatus, AddonError> {
        Self::check(addon_id)?;
        let target_dir = addon_runtime_dir(&self.data_dir, addon_id);
        if target_dir.exists() {
            let _ = fs::remove_dir_all(&target_dir);
        }
        self.live.lock().remove(addon_id);
        self.status(addon_id)
    }

    fn detect_installed(&self, addon_id: &str) -> Option<AddonStatus> {
        let ready = |source: &str, executable: Option<&Path>| {
            let mut status = AddonStatus::new(addon_id, true, AddonState::Ready, source);
            status.executable = executable.map(|p| p.to_string_lossy().into_owned());
            status
        };
        match addon_id {
            "ocr" => {
                if in_process_rapidocr_available() {
                    return Some(ready("builtin", None));
                }
                resolve_ocr_binary(Some(&self.data_dir), None).map(|binary| ready("downloaded", Some(&binary)))
            }
            "llama-server" => {
                if let Some(bundled) = self.bundled_llama_path.as_ref().filter(|p| p.is_file()) {
                    return Some(ready("bundled", Some(bundled)));
                }
                if let Some(downloaded) = downloaded_addon_binary(&self.data_dir, "llama-server", None) {
                    return Some(ready("downloaded", Some(&downloaded)));
                }
                resolve_llama_server_binary(
                    None,
                    ResolveLlamaServerOptions {
                        data_dir: Some(self.data_dir.clone()),
                        ..Default::default()
                    },
                )
                .map(|found| ready("bundled", Some(&found)))
            }
            "faces" => {
                resolve_faces_binary(Some(&self.data_dir), None).map(|binary| ready("downloaded", Some(&binary)))
            }
            "pets" => resolve_pets_binary(Some(&self.data_dir), None).map(|binary| ready("downloaded", Some(&binary))),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::io::{Read, Write};

    struct StaticServer {
        base_url: String,
        requested: Arc<Mutex<Vec<String>>>,
    }

    impl StaticServer {
        fn start(payloads: HashMap<String, Vec<u8>>, send_length: bool) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
            let base_url = format!("http://127.0.0.1:{}", listener.local_addr().expect("addr").port());
            let requested = Arc::new(Mutex::new(Vec::new()));
            let seen = requested.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let mut buffer = vec![0_u8; 8192];
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    let head = String::from_utf8_lossy(&buffer[..read]).into_owned();
                    let path = head
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .trim_start_matches('/')
                        .to_string();
                    seen.lock().push(path.clone());
                    match payloads.get(&path) {
                        None => {
                            let _ = stream
                                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        }
                        Some(data) => {
                            let head = if send_length {
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    data.len()
                                )
                            } else {
                                "HTTP/1.0 200 OK\r\nConnection: close\r\n\r\n".to_string()
                            };
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(data);
                        }
                    }
                }
            });
            Self { base_url, requested }
        }
    }

    fn tar_gz(files: &[(&str, &[u8])]) -> Vec<u8> {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        for (name, data) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, name, *data).expect("append");
        }
        builder.into_inner().expect("tar").finish().expect("gz")
    }

    fn llama_archive() -> (String, Vec<u8>) {
        let exec = addon_executable_name("llama-server", None);
        let name = format!("llama-server/{exec}");
        (
            addon_archive_name("llama-server", None, None),
            tar_gz(&[(&name, b"#!/bin/sh\necho ok\n")]),
        )
    }

    fn manager(dir: &Path, server: &StaticServer, max: Option<i64>) -> RuntimeAddonManager {
        RuntimeAddonManager::new(
            dir,
            RuntimeAddonManagerOptions {
                base_url: Some(server.base_url.clone()),
                max_archive_bytes: max,
                ..Default::default()
            },
        )
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn downloads_verifies_extracts_and_removes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (archive_name, archive) = llama_archive();
        let sums = format!("{}  {archive_name}\n", hex::encode(Sha256::digest(&archive)));
        let server = StaticServer::start(
            HashMap::from([
                (archive_name.clone(), archive),
                ("SHA256SUMS".to_string(), sums.into_bytes()),
            ]),
            true,
        );
        let manager = manager(dir.path(), &server, None);
        let status = manager.install("llama-server", None).await.expect("install");
        assert!(status.installed);
        assert_eq!(status.state, AddonState::Ready);
        assert_eq!(status.source, "downloaded");
        let binary = downloaded_addon_binary(dir.path(), "llama-server", None).expect("binary");
        assert!(binary.is_file());
        let found = resolve_llama_server_binary(
            None,
            ResolveLlamaServerOptions {
                environ: Some(&HashMap::new()),
                frozen_root: Some(PathBuf::new()),
                data_dir: Some(dir.path().to_path_buf()),
                ..Default::default()
            },
        );
        assert_eq!(found, Some(binary));
        let removed = manager.remove("llama-server").expect("remove");
        assert!(downloaded_addon_binary(dir.path(), "llama-server", None).is_none());
        assert!(!removed.installed || removed.source != "downloaded");
    }

    #[tokio::test]
    async fn rejects_a_checksum_mismatch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (archive_name, archive) = llama_archive();
        let sums = format!("{}  {archive_name}\n", "0".repeat(64));
        let server = StaticServer::start(
            HashMap::from([(archive_name, archive), ("SHA256SUMS".to_string(), sums.into_bytes())]),
            true,
        );
        let status = manager(dir.path(), &server, None)
            .install("llama-server", None)
            .await
            .expect("install");
        assert!(!status.installed);
        assert_eq!(status.state, AddonState::Error);
        assert!(status.error.unwrap_or_default().contains("SHA-256"));
        assert!(downloaded_addon_binary(dir.path(), "llama-server", None).is_none());
    }

    #[tokio::test]
    async fn refuses_install_when_sha256sums_is_missing_or_has_no_entry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (archive_name, archive) = llama_archive();
        let server = StaticServer::start(HashMap::from([(archive_name.clone(), archive.clone())]), true);
        let addons = manager(dir.path(), &server, None);
        let status = addons.install("llama-server", None).await.expect("install");
        assert_eq!(status.state, AddonState::Error);
        assert!(
            status
                .error
                .unwrap_or_default()
                .contains(&format!("No SHA-256 checksum published for {archive_name}"))
        );
        assert_eq!(*server.requested.lock(), vec!["SHA256SUMS".to_string()]);
        assert_eq!(addons.status("llama-server").expect("status").state, AddonState::Error);

        let other = tempfile::tempdir().expect("tempdir");
        let sums = format!("{}  some-other-archive.tar.gz\n", "a".repeat(64));
        let server = StaticServer::start(
            HashMap::from([
                (archive_name.clone(), archive),
                ("SHA256SUMS".to_string(), sums.into_bytes()),
            ]),
            true,
        );
        let status = manager(other.path(), &server, None)
            .install("llama-server", None)
            .await
            .expect("install");
        assert!(status.error.unwrap_or_default().contains("refusing to install"));
        assert!(!server.requested.lock().contains(&archive_name));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn accepts_uppercase_digests_and_explicit_digests() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (archive_name, archive) = llama_archive();
        let upper = hex::encode(Sha256::digest(&archive)).to_ascii_uppercase();
        let sums = format!("{upper} *{archive_name}\n");
        let server = StaticServer::start(
            HashMap::from([
                (archive_name.clone(), archive.clone()),
                ("SHA256SUMS".to_string(), sums.into_bytes()),
            ]),
            true,
        );
        let status = manager(dir.path(), &server, None)
            .install("llama-server", None)
            .await
            .expect("install");
        assert_eq!(status.state, AddonState::Ready);

        let other = tempfile::tempdir().expect("tempdir");
        let server = StaticServer::start(HashMap::from([(archive_name, archive)]), true);
        let status = manager(other.path(), &server, None)
            .install("llama-server", Some(&upper))
            .await
            .expect("ok");
        assert_eq!(status.state, AddonState::Ready);
        assert!(!server.requested.lock().contains(&"SHA256SUMS".to_string()));

        let third = tempfile::tempdir().expect("tempdir");
        let status = manager(third.path(), &server, None)
            .install("llama-server", Some(&"f".repeat(64)))
            .await
            .expect("ok");
        assert_eq!(status.state, AddonState::Error);
        assert!(status.error.unwrap_or_default().contains("SHA-256"));
    }

    #[tokio::test]
    async fn rejects_oversize_archives() {
        let (archive_name, archive) = llama_archive();
        let sums = format!("{}  {archive_name}\n", hex::encode(Sha256::digest(&archive)));
        let payloads = HashMap::from([(archive_name, archive), ("SHA256SUMS".to_string(), sums.into_bytes())]);

        let dir = tempfile::tempdir().expect("tempdir");
        let server = StaticServer::start(payloads.clone(), true);
        let status = manager(dir.path(), &server, Some(16))
            .install("llama-server", None)
            .await
            .expect("install");
        assert_eq!(status.state, AddonState::Error);
        assert!(status.error.unwrap_or_default().contains("too large"));

        let other = tempfile::tempdir().expect("tempdir");
        let server = StaticServer::start(payloads, false);
        let status = manager(other.path(), &server, Some(16))
            .install("llama-server", None)
            .await
            .expect("install");
        assert_eq!(status.state, AddonState::Error);
        assert!(status.error.unwrap_or_default().contains("size limit"));
        let leftovers = fs::read_dir(other.path().join("runtimes"))
            .expect("dir")
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().starts_with(".tmp-"));
        assert!(!leftovers);
    }

    #[test]
    fn unsafe_tar_members_are_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let archive = dir.path().join("evil.tar.gz");
        // `tar::Builder` refuses `..` itself, so the header name is written raw.
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.as_old_mut().name[..9].copy_from_slice(b"../escape");
        header.set_size(1);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append(&header, &b"x"[..]).expect("append");
        fs::write(&archive, builder.into_inner().expect("tar").finish().expect("gz")).expect("write");
        let target = dir.path().join("out");
        fs::create_dir(&target).expect("mkdir");
        assert!(safe_extract_tar(&archive, &target).is_err());
        assert!(!dir.path().join("escape").exists());
    }

    #[cfg(unix)]
    #[test]
    fn people_helpers_resolve_apart_and_the_override_wins() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let executable = |path: PathBuf| {
            fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            fs::write(&path, "#!/bin/sh\n").expect("write");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
            path
        };
        let no_overrides = HashMap::new();
        let faces = executable(addon_runtime_dir(dir.path(), "faces").join("bento-faces"));
        // An installed `faces` addon does not stand for `pets`.
        assert_eq!(resolve_faces_binary(Some(dir.path()), Some(&no_overrides)), Some(faces));
        assert_eq!(resolve_pets_binary(Some(dir.path()), Some(&no_overrides)), None);
        let pets = executable(addon_runtime_dir(dir.path(), "pets").join("bento-pets"));
        assert_eq!(resolve_pets_binary(Some(dir.path()), Some(&no_overrides)), Some(pets));
        let custom = executable(dir.path().join("custom").join("my-pets"));
        let overrides = HashMap::from([(PETS_BINARY_PATH_ENV.to_string(), custom.to_string_lossy().into_owned())]);
        assert_eq!(resolve_pets_binary(Some(dir.path()), Some(&overrides)), Some(custom));
        assert_eq!(resolve_pets_binary(None, Some(&no_overrides)), None);
    }

    #[test]
    fn names_and_sums_parsing() {
        assert_eq!(addon_executable_name("ocr", Some(true)), "bento-ocr.exe");
        assert_eq!(addon_executable_name("llama-server", Some(false)), "llama-server");
        assert_eq!(addon_executable_name("pets", Some(false)), "bento-pets");
        assert_eq!(
            addon_archive_name("pets", Some("darwin"), Some("arm64")),
            "bento-pets-darwin-arm64.tar.gz"
        );
        assert_eq!(
            addon_archive_name("llama-server", Some("win32"), Some("x64")),
            "bento-llama-server-win32-x64.zip"
        );
        assert_eq!(
            addon_archive_name("ocr", Some("linux"), Some("arm64")),
            "bento-ocr-linux-arm64.tar.gz"
        );
        let sums = parse_sha256sums(&format!(
            "# comment\n{}  a.tar.gz\nbad line\n{} *b.zip\n",
            "A".repeat(64),
            "b".repeat(64)
        ));
        assert_eq!(sums.get("a.tar.gz"), Some(&"a".repeat(64)));
        assert_eq!(sums.get("b.zip"), Some(&"b".repeat(64)));
        let manager = RuntimeAddonManager::new(Path::new("/tmp/none"), RuntimeAddonManagerOptions::default());
        assert!(matches!(manager.status("gpu"), Err(AddonError::UnknownAddon(_))));
    }
}
