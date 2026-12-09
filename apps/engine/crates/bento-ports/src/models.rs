//! Port of `bento/ports/models.py`. Owner: see docs/architecture/rust-migration.md.
//!
//! Ports for managed smart-search models: catalog, download, storage and runtime.
//!
//! Contract: `docs/api/smart-search-contract.md` (`adapters/models/**`, `adapters/runtime/**`).

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use bento_domain::errors::DomainError;
use bento_domain::smart_search::{EmbeddingSpace, EmbeddingSpaceState, ModelFile, ModelSpec, SmartSearchStatus};

/// `(bytes_done, bytes_total)`; the downloader rate-limits calls (≤ 4 per second).
pub type ProgressCallback = Arc<dyn Fn(i64, i64) + Send + Sync>;

/// Polled between 4 MiB blocks; `true` stops the download, keeping the `.part` file.
pub type StopCheck = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadResult {
    /// Whole file on disk as `.part`, sha256 matched, renamed.
    Completed,
    /// `should_stop()` returned true (pause/cancel/shutdown).
    Stopped,
    /// Connection lost; resumable from `bytes_done`.
    Network,
    /// Every URL failed with a non-retryable HTTP status.
    Failed,
    /// Complete but the hash did not match; `.part` deleted.
    Checksum,
    /// The disk filled up; `.part` kept.
    NoSpace,
}

impl DownloadResult {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Stopped => "stopped",
            Self::Network => "network",
            Self::Failed => "failed",
            Self::Checksum => "checksum",
            Self::NoSpace => "no_space",
        }
    }
}

impl fmt::Display for DownloadResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DownloadResult {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "completed" => Ok(Self::Completed),
            "stopped" => Ok(Self::Stopped),
            "network" => Ok(Self::Network),
            "failed" => Ok(Self::Failed),
            "checksum" => Ok(Self::Checksum),
            "no_space" => Ok(Self::NoSpace),
            other => Err(format!("unknown DownloadResult: {other}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadOutcome {
    pub result: DownloadResult,
    pub bytes_done: i64,
    /// Python default: `None`.
    pub url_used: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledModel {
    pub model_id: String,
    pub revision: String,
    pub path: PathBuf,
    pub size_bytes: i64,
}

/// How to reach the running embedding server (`<data_dir>/run/embedder.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointInfo {
    pub space_id: String,
    /// `http://127.0.0.1:<port>` or `http+unix://<socket>`.
    pub base_url: String,
    pub api_key_file: PathBuf,
    pub pid: Option<i64>,
    pub started_at: String,
}

pub trait ModelCatalogPort: Send + Sync {
    fn default(&self) -> ModelSpec;

    /// Python default: `revision = None` (the catalog's current revision).
    fn get(&self, model_id: &str, revision: Option<&str>) -> Option<ModelSpec>;

    fn all(&self) -> Vec<ModelSpec>;
}

#[async_trait]
pub trait ModelDownloaderPort: Send + Sync {
    /// Resume from `dest_part`'s size with `Range`; require `206` + `Content-Range`; restart from zero on `200` or
    /// an ETag change. Try `file.urls` in order. Hash while streaming; fsync and rename to the final name only when
    /// the sha256 matches.
    async fn download(
        &self,
        file: &ModelFile,
        dest_part: &Path,
        on_progress: ProgressCallback,
        should_stop: StopCheck,
    ) -> Result<DownloadOutcome, DomainError>;
}

pub trait ModelStorePort: Send + Sync {
    fn installed(&self) -> Result<Vec<InstalledModel>, DomainError>;

    fn path_for(&self, spec: &ModelSpec, file: &ModelFile) -> PathBuf;

    fn part_path_for(&self, spec: &ModelSpec, file: &ModelFile) -> PathBuf;

    fn free_bytes(&self) -> Result<i64, DomainError>;

    /// Delete the model's files (final and partial); return the bytes freed.
    fn remove(&self, spec: &ModelSpec) -> Result<i64, DomainError>;

    /// Delete one optional file of a model (final, `.part`, and `.verified`); return the bytes freed.
    fn remove_file(&self, spec: &ModelSpec, file: &ModelFile) -> Result<i64, DomainError> {
        let mut freed = 0_i64;
        for path in [self.path_for(spec, file), self.part_path_for(spec, file)] {
            if let Ok(meta) = std::fs::metadata(&path)
                && meta.is_file()
                && std::fs::remove_file(&path).is_ok()
            {
                freed += meta.len() as i64;
            }
        }
        Ok(freed)
    }

    /// Size + mtime marker check; full re-hash only when those changed.
    fn verify(&self, spec: &ModelSpec) -> Result<bool, DomainError>;

    /// Size + mtime marker check for one specific file (e.g. an optional `mmproj`).
    fn verify_file(&self, spec: &ModelSpec, file: &ModelFile) -> Result<bool, DomainError> {
        let path = self.path_for(spec, file);
        Ok(std::fs::metadata(&path)
            .map(|m| m.is_file() && i64::try_from(m.len()).unwrap_or(-1) == file.size_bytes)
            .unwrap_or(false))
    }
}

#[async_trait]
pub trait EmbeddingRuntimePort: Send + Sync {
    async fn ensure(
        &self,
        spec: &ModelSpec,
        space: &EmbeddingSpace,
        weights: &Path,
    ) -> Result<EndpointInfo, DomainError>;

    async fn stop(&self) -> Result<(), DomainError>;

    async fn health(&self) -> Result<bool, DomainError>;

    /// Read side for the API process: `None` means vector search is unavailable.
    fn endpoint(&self) -> Option<EndpointInfo>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallState {
    Downloading,
    Paused,
    Verifying,
    Installed,
    Error,
    UpdateDownloading,
}

impl InstallState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Downloading => "downloading",
            Self::Paused => "paused",
            Self::Verifying => "verifying",
            Self::Installed => "installed",
            Self::Error => "error",
            Self::UpdateDownloading => "update_downloading",
        }
    }
}

impl fmt::Display for InstallState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for InstallState {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "downloading" => Ok(Self::Downloading),
            "paused" => Ok(Self::Paused),
            "verifying" => Ok(Self::Verifying),
            "installed" => Ok(Self::Installed),
            "error" => Ok(Self::Error),
            "update_downloading" => Ok(Self::UpdateDownloading),
            other => Err(format!("unknown InstallState: {other}")),
        }
    }
}

/// One `model_installs` row. Never carries paths or URLs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInstallRecord {
    pub model_id: String,
    pub revision: String,
    pub file: String,
    pub bytes_total: i64,
    pub bytes_done: i64,
    pub sha256: String,
    pub state: InstallState,
    /// Python default: `None`.
    pub error_code: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enums_round_trip_python_strings() {
        for value in ["completed", "stopped", "network", "failed", "checksum", "no_space"] {
            let parsed: DownloadResult = value.parse().unwrap();
            assert_eq!(parsed.as_str(), value);
            assert_eq!(serde_json::to_value(parsed).unwrap(), serde_json::Value::from(value));
        }
        for value in [
            "downloading",
            "paused",
            "verifying",
            "installed",
            "error",
            "update_downloading",
        ] {
            let parsed: InstallState = value.parse().unwrap();
            assert_eq!(parsed.as_str(), value);
            assert_eq!(serde_json::to_value(parsed).unwrap(), serde_json::Value::from(value));
        }
    }
}

// Ports the application layer defines (Python `bento/application/...`), here so adapters can implement them.

#[async_trait]
pub trait SmartSearchStatusRepositoryPort: Send + Sync {
    async fn load(&self) -> Result<SmartSearchStatus, DomainError>;

    /// Compare-and-set: write `new` only while the row still matches `expected`'s state, space, error code
    /// and network flag. Returns false when another process changed it first.
    async fn replace(&self, expected: &SmartSearchStatus, new: &SmartSearchStatus) -> Result<bool, DomainError>;

    /// Only while `downloading`/`paused` in `space_id`.
    async fn set_download_progress(&self, space_id: &str, bytes_done: i64) -> Result<bool, DomainError>;

    /// Only while `indexing` in `space_id`.
    async fn set_index_progress(&self, space_id: &str, done: i64, total: i64) -> Result<bool, DomainError>;

    async fn save_install(&self, record: &ModelInstallRecord) -> Result<(), DomainError>;

    async fn installs(&self) -> Result<Vec<ModelInstallRecord>, DomainError>;

    /// Python default: `revision = None` (every revision).
    async fn delete_installs(&self, model_id: &str, revision: Option<&str>) -> Result<(), DomainError>;

    /// Delete one specific file's install row (e.g. an optional `mmproj`), keeping the weights row intact.
    async fn delete_install_file(&self, _model_id: &str, _revision: &str, _file: &str) -> Result<(), DomainError> {
        Ok(())
    }
}

/// `embedding_spaces` (the vector index adapter implements it).
#[async_trait]
pub trait EmbeddingSpaceRegistryPort: Send + Sync {
    async fn space_state(&self, space_id: &str) -> Result<Option<EmbeddingSpaceState>, DomainError>;

    /// Add the space as `building` if it is new (a retired one comes back as `building`).
    async fn register_space(&self, space: &EmbeddingSpace) -> Result<(), DomainError>;
}

#[async_trait]
pub trait EmbeddingSpacesPort: Send + Sync {
    async fn active_space_id(&self) -> Result<Option<String>, DomainError>;

    async fn space_state(&self, space_id: &str) -> Result<Option<EmbeddingSpaceState>, DomainError>;

    /// Atomic flip; returns the space ids whose vectors were dropped.
    async fn activate_space(&self, space_id: &str) -> Result<Vec<String>, DomainError>;
}
