//! Upload/download engine (`architecture/cli-runtime.md` § Uploads).
//!
//! Uploads: walk → hash (SHA-256) → `POST /assets/lookup` (skip contents that already exist) → ensure each
//! destination folder once, parents first (`POST /drive/folders/ensure`) → concurrent streaming uploads with
//! retries. Re-running an interrupted upload transfers only what is missing.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use serde_json::{Map, Value, json};

use bento_domain::file_io::sha256_file;

use crate::client::{BentoClient, UploadFile, guess_mime};
use crate::commands::space_scope::{PERSONAL, space_mismatch};
use crate::errors::CliError;
use crate::local_files::{LocalFile, WalkOptions, collect, safe_local_name};
use crate::paths::{BentoRef, join_path, join_segments, parse_ref};

pub const LOOKUP_BATCH: usize = 500;
pub const HASH_WORKERS: usize = 4;
pub const UPLOAD_ATTEMPTS: u32 = 4;
pub const UPLOAD_TIMEOUT: f64 = 600.0;
const RETRYABLE_STATUS: &[u16] = &[429, 500, 502, 503, 504];
const DOWNLOAD_PAGE: i64 = 200;

pub type ProgressHook = Arc<dyn Fn(i64) + Send + Sync>;

fn noop_hook() -> ProgressHook {
    Arc::new(|_| {})
}

#[derive(Debug, Clone, PartialEq)]
pub struct UploadOptions {
    pub to: String,
    pub walk: WalkOptions,
    pub jobs: i64,
    pub dry_run: bool,
    pub dedupe: bool,
    /// The space of `--space`; `None`: requests do not name one (the personal space).
    pub space_id: Option<String>,
}

impl Default for UploadOptions {
    fn default() -> Self {
        Self {
            to: "/".into(),
            walk: WalkOptions::default(),
            jobs: 2,
            dry_run: false,
            dedupe: true,
            space_id: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UploadEntry {
    pub local_path: String,
    /// uploaded | duplicate | skipped | failed | planned
    pub status: String,
    pub size_bytes: i64,
    pub sha256: Option<String>,
    pub relative_dir: Vec<String>,
    pub asset: Option<Value>,
    pub path: Option<String>,
    pub reason: Option<String>,
    pub error: Option<Value>,
    pub source: Option<LocalFile>,
}

impl UploadEntry {
    fn new(local_path: String, status: &str) -> Self {
        Self {
            local_path,
            status: status.to_string(),
            size_bytes: 0,
            sha256: None,
            relative_dir: Vec::new(),
            asset: None,
            path: None,
            reason: None,
            error: None,
            source: None,
        }
    }

    pub fn public(&self) -> Value {
        let mut data = Map::new();
        data.insert("local_path".into(), json!(self.local_path));
        data.insert("status".into(), json!(self.status));
        data.insert("size_bytes".into(), json!(self.size_bytes));
        if let Some(sha) = &self.sha256 {
            data.insert("sha256".into(), json!(sha));
        }
        if let Some(asset) = &self.asset {
            data.insert("asset".into(), asset.clone());
        }
        if let Some(path) = &self.path {
            data.insert("path".into(), json!(path));
        }
        if let Some(reason) = &self.reason {
            data.insert("reason".into(), json!(reason));
        }
        if let Some(error) = &self.error {
            data.insert("error".into(), error.clone());
        }
        Value::Object(data)
    }
}

pub fn failure_from_cli(error: &CliError) -> Value {
    json!({"code": error.code, "message": error.message, "details": Value::Object(error.details.clone())})
}

pub fn failure_from_io(error: &std::io::Error) -> Value {
    json!({"code": "local_read_failed", "message": error.to_string(), "details": {}})
}

fn retryable(error: &CliError) -> bool {
    error.code == "bento_unreachable"
        || (error.status.is_some_and(|status| RETRYABLE_STATUS.contains(&status)) && error.code != "upload_too_large")
}

fn value_str(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Null) | None => None,
        Some(other) => Some(other.to_string()),
    }
}

pub struct Uploader {
    pub api: BentoClient,
    pub options: UploadOptions,
    on_bytes: ProgressHook,
    folders: HashMap<Vec<String>, Option<String>>,
    folder_paths: HashMap<Vec<String>, String>,
}

impl Uploader {
    pub fn new(api: BentoClient, options: UploadOptions, on_bytes: Option<ProgressHook>) -> Self {
        Self {
            api,
            options,
            on_bytes: on_bytes.unwrap_or_else(noop_hook),
            folders: HashMap::new(),
            folder_paths: HashMap::new(),
        }
    }

    pub fn set_progress(&mut self, on_bytes: ProgressHook) {
        self.on_bytes = on_bytes;
    }

    fn in_space(&self, mut body: Value) -> Value {
        if let (Some(space), Value::Object(map)) = (&self.options.space_id, &mut body) {
            map.insert("space_id".into(), json!(space));
        }
        body
    }

    // Planning --------------------------------------------------------------------------------

    pub fn plan(&self, inputs: &[String]) -> Vec<UploadEntry> {
        let walked = collect(inputs, &self.options.walk);
        let mut entries: Vec<UploadEntry> = walked
            .missing
            .iter()
            .map(|path| {
                let mut entry = UploadEntry::new(path.display().to_string(), "failed");
                entry.error =
                    Some(json!({"code": "local_not_found", "message": "Local path not found", "details": {}}));
                entry
            })
            .collect();
        entries.extend(walked.skipped.iter().map(|item| {
            let mut entry = UploadEntry::new(item.path.display().to_string(), "skipped");
            entry.reason = Some(item.reason.clone());
            entry
        }));
        entries.extend(walked.files.into_iter().map(|item| {
            let mut entry = UploadEntry::new(item.path.display().to_string(), "planned");
            entry.size_bytes = item.size;
            entry.relative_dir = item.relative_dir.clone();
            entry.source = Some(item);
            entry
        }));
        entries
    }

    pub async fn hash_all(&self, entries: &mut [UploadEntry]) {
        let pending: Vec<(usize, PathBuf)> = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.status == "planned")
            .filter_map(|(index, entry)| entry.source.as_ref().map(|source| (index, source.path.clone())))
            .collect();
        let results: Vec<(usize, Result<String, std::io::Error>)> = futures::stream::iter(pending)
            .map(|(index, path)| async move {
                let hashed = tokio::task::spawn_blocking(move || sha256_file(&path))
                    .await
                    .unwrap_or_else(|join| Err(std::io::Error::other(join.to_string())));
                (index, hashed)
            })
            .buffer_unordered(HASH_WORKERS)
            .collect()
            .await;
        for (index, hashed) in results {
            match hashed {
                Ok(digest) => entries[index].sha256 = Some(digest),
                Err(error) => {
                    entries[index].status = "failed".into();
                    entries[index].error = Some(failure_from_io(&error));
                }
            }
        }
    }

    pub async fn lookup(&self, entries: &mut [UploadEntry]) -> Result<(), CliError> {
        let planned: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.status == "planned" && entry.sha256.is_some())
            .map(|(index, _)| index)
            .collect();
        if self.options.dedupe {
            let mut hashes: Vec<String> = Vec::new();
            let mut seen = HashSet::new();
            for index in &planned {
                if let Some(sha) = &entries[*index].sha256 {
                    if seen.insert(sha.clone()) {
                        hashes.push(sha.clone());
                    }
                }
            }
            let mut existing: Map<String, Value> = Map::new();
            for chunk in hashes.chunks(LOOKUP_BATCH) {
                let data = self
                    .api
                    .post("/assets/lookup", Some(self.in_space(json!({"sha256": chunk}))))
                    .await?;
                if let Some(Value::Object(items)) = data.get("items") {
                    for (key, value) in items {
                        existing.insert(key.clone(), value.clone());
                    }
                }
            }
            for index in &planned {
                let entry = &mut entries[*index];
                let key = entry.sha256.clone().unwrap_or_default();
                if let Some(Value::Object(found)) = existing.get(&key) {
                    entry.status = "duplicate".into();
                    entry.asset = found.get("asset").cloned().filter(|value| !value.is_null());
                    entry.path = value_str(found.get("path"));
                }
            }
        }
        // Identical contents inside this run upload once; the others are duplicates of the first.
        let mut first: HashSet<String> = HashSet::new();
        for index in planned {
            let entry = &mut entries[index];
            let Some(sha) = entry.sha256.clone() else {
                continue;
            };
            if entry.status != "planned" {
                continue;
            }
            if first.contains(&sha) {
                entry.status = "duplicate".into();
                entry.reason = Some("same_content_in_batch".into());
            } else {
                first.insert(sha);
            }
        }
        Ok(())
    }

    // Folders ---------------------------------------------------------------------------------

    async fn base(&self) -> Result<BentoRef, CliError> {
        let reference = parse_ref(&self.options.to)?;
        if reference.item_id.is_none() {
            return Ok(reference);
        }
        let resolved = self
            .api
            .get(
                "/drive/resolve",
                Some(json!({"path": reference.text, "space": self.options.space_id})),
            )
            .await?;
        let kind = resolved.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind != "root" && kind != "folder" {
            let mut details = Map::new();
            details.insert("path".into(), resolved.get("path").cloned().unwrap_or(Value::Null));
            return Err(CliError::new(
                "not_a_folder",
                "The destination is a file, not a folder",
                details,
                None,
            ));
        }
        // From here on the folder is a path, which means another folder in another space: an id of a shared space needs
        // `--space`, so that nothing goes there, or to a namesake at home, without being asked for.
        let folder_space = resolved
            .get("folder")
            .and_then(|folder| value_str(folder.get("space_id")))
            .unwrap_or_else(|| PERSONAL.into());
        if self.options.space_id.is_none() && folder_space != PERSONAL {
            return Err(space_mismatch(PERSONAL, &folder_space));
        }
        let path = value_str(resolved.get("path"))
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "/".into());
        parse_ref(&path)
    }

    pub async fn ensure_folders(&mut self, entries: &mut [UploadEntry]) -> Result<(), CliError> {
        let base = self.base().await?;
        let mut needed: Vec<Vec<String>> = entries
            .iter()
            .filter(|entry| entry.status == "planned")
            .map(|entry| entry.relative_dir.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        needed.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
        for relative in needed {
            let outcome: Result<(), CliError> = async {
                let target = join_segments(&base, &relative)?;
                if target.is_root() {
                    self.folders.insert(relative.clone(), None);
                    self.folder_paths.insert(relative.clone(), "/".into());
                    return Ok(());
                }
                let data = self
                    .api
                    .post(
                        "/drive/folders/ensure",
                        Some(self.in_space(json!({"path": target.canonical()}))),
                    )
                    .await?;
                let folder_id = data.get("folder").and_then(|folder| value_str(folder.get("id")));
                self.folders.insert(relative.clone(), folder_id);
                let path = value_str(data.get("path"))
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| target.canonical());
                self.folder_paths.insert(relative.clone(), path);
                Ok(())
            }
            .await;
            if let Err(error) = outcome {
                if error.exit_code == 5 || error.exit_code == 6 {
                    return Err(error);
                }
                for entry in entries.iter_mut() {
                    if entry.status == "planned" && entry.relative_dir == relative {
                        entry.status = "failed".into();
                        entry.error = Some(failure_from_cli(&error));
                    }
                }
            }
        }
        Ok(())
    }

    // Upload ----------------------------------------------------------------------------------

    pub async fn upload_one(&self, mut entry: UploadEntry) -> UploadEntry {
        let Some(source) = entry.source.clone() else {
            entry.status = "failed".into();
            return entry;
        };
        let folder_id = self.folders.get(&entry.relative_dir).cloned().flatten();
        let name = source.name();
        let file = UploadFile {
            field: "file".into(),
            name: name.clone(),
            path: source.path.clone(),
            mime: guess_mime(&name),
        };
        let mut fields: Vec<(String, String)> = folder_id
            .iter()
            .filter(|id| !id.is_empty())
            .map(|id| ("folder_id".to_string(), id.clone()))
            .collect();
        if let Some(space) = &self.options.space_id {
            fields.push(("space_id".to_string(), space.clone()));
        }
        let mut last_error: Option<Value> = None;
        for attempt in 0..UPLOAD_ATTEMPTS {
            match self
                .api
                .upload_file("/assets/upload", &file, &fields, Some(UPLOAD_TIMEOUT))
                .await
            {
                Ok(asset) => {
                    let duplicate = asset.get("duplicate").and_then(Value::as_bool).unwrap_or(false);
                    if duplicate {
                        entry.status = "duplicate".into();
                    } else {
                        entry.status = "uploaded".into();
                        let parent = self
                            .folder_paths
                            .get(&entry.relative_dir)
                            .cloned()
                            .unwrap_or_else(|| "/".into());
                        let filename = value_str(asset.get("filename"))
                            .filter(|f| !f.is_empty())
                            .unwrap_or(name.clone());
                        entry.path = Some(join_path(&parent, &filename));
                    }
                    entry.asset = Some(asset);
                    (self.on_bytes)(entry.size_bytes);
                    return entry;
                }
                Err(error) if error.code == "local_read_failed" => {
                    last_error = Some(json!({"code": "local_read_failed", "message": error.message, "details": {}}));
                    break;
                }
                Err(error) => {
                    last_error = Some(failure_from_cli(&error));
                    if !retryable(&error) || attempt + 1 == UPLOAD_ATTEMPTS {
                        break;
                    }
                    let delay = match error.details.get("retry_after_seconds") {
                        Some(Value::Number(n)) if n.as_i64().is_some_and(|s| s <= 30) => n.as_i64().unwrap_or(0) as f64,
                        _ => 0.5 * 2f64.powi(attempt as i32),
                    };
                    tokio::time::sleep(Duration::from_secs_f64(delay.max(0.0))).await;
                }
            }
        }
        entry.status = "failed".into();
        entry.error = last_error;
        (self.on_bytes)(entry.size_bytes);
        entry
    }

    pub async fn upload_all(&self, entries: &mut [UploadEntry]) -> Result<(), CliError> {
        let pending: Vec<(usize, UploadEntry)> = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.status == "planned")
            .map(|(index, entry)| (index, entry.clone()))
            .collect();
        let jobs = self.options.jobs.max(1) as usize;
        let done: Vec<(usize, UploadEntry)> = futures::stream::iter(pending)
            .map(|(index, entry)| async move { (index, self.upload_one(entry).await) })
            .buffer_unordered(jobs)
            .collect()
            .await;
        for (index, entry) in done {
            entries[index] = entry;
        }
        let duplicate_ids: Vec<(usize, String)> = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.status == "duplicate" && entry.path.is_none())
            .filter_map(|(index, entry)| {
                entry
                    .asset
                    .as_ref()
                    .and_then(|asset| value_str(asset.get("id")))
                    .map(|id| (index, id))
            })
            .collect();
        if !duplicate_ids.is_empty() {
            let ids: Vec<&String> = duplicate_ids.iter().map(|(_, id)| id).collect();
            if let Ok(data) = self.api.post("/drive/paths", Some(json!({"ids": ids}))).await {
                if let Some(Value::Object(found)) = data.get("paths") {
                    for (index, id) in &duplicate_ids {
                        entries[*index].path = value_str(found.get(id));
                    }
                }
            }
        }
        // In-batch duplicates point at the copy uploaded in this run.
        let by_hash: HashMap<String, (Option<Value>, Option<String>)> = entries
            .iter()
            .filter(|entry| entry.status == "uploaded")
            .filter_map(|entry| {
                entry
                    .sha256
                    .clone()
                    .map(|sha| (sha, (entry.asset.clone(), entry.path.clone())))
            })
            .collect();
        for entry in entries.iter_mut() {
            if entry.reason.as_deref() == Some("same_content_in_batch") {
                if let Some((asset, path)) = entry.sha256.as_ref().and_then(|sha| by_hash.get(sha)) {
                    entry.asset = asset.clone();
                    entry.path = path.clone();
                }
            }
        }
        Ok(())
    }

    pub async fn run(&mut self, inputs: &[String]) -> Result<Value, CliError> {
        let mut entries = self.plan(inputs);
        self.hash_all(&mut entries).await;
        self.lookup(&mut entries).await?;
        if !self.options.dry_run {
            self.ensure_folders(&mut entries).await?;
            self.upload_all(&mut entries).await?;
        }
        Ok(summarize(&entries, &self.options.to, self.options.dry_run))
    }
}

pub fn planned_bytes(entries: &[UploadEntry]) -> i64 {
    entries
        .iter()
        .filter(|entry| entry.status == "planned")
        .map(|entry| entry.size_bytes)
        .sum()
}

pub fn summarize(entries: &[UploadEntry], to: &str, dry_run: bool) -> Value {
    let count = |status: &str| entries.iter().filter(|entry| entry.status == status).count();
    let mut document = Map::new();
    document.insert("to".into(), json!(to));
    document.insert("dry_run".into(), json!(dry_run));
    document.insert("uploaded".into(), json!(count("uploaded")));
    document.insert("duplicates".into(), json!(count("duplicate")));
    document.insert("skipped".into(), json!(count("skipped")));
    document.insert("failed".into(), json!(count("failed")));
    let bytes: i64 = entries
        .iter()
        .filter(|entry| entry.status == "uploaded")
        .map(|entry| entry.size_bytes)
        .sum();
    document.insert("bytes".into(), json!(bytes));
    document.insert(
        "items".into(),
        Value::Array(entries.iter().map(UploadEntry::public).collect()),
    );
    if dry_run {
        document.insert("planned".into(), json!(count("planned")));
        document.insert("planned_bytes".into(), json!(planned_bytes(entries)));
    }
    Value::Object(document)
}

// Downloads -----------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct DownloadEntry {
    pub path: String,
    pub local_path: String,
    /// downloaded | skipped | failed
    pub status: String,
    pub size_bytes: i64,
    pub id: Option<String>,
    pub reason: Option<String>,
    pub error: Option<Value>,
}

impl DownloadEntry {
    pub fn public(&self) -> Value {
        let mut data = Map::new();
        data.insert("id".into(), json!(self.id));
        data.insert("path".into(), json!(self.path));
        data.insert("local_path".into(), json!(self.local_path));
        data.insert("status".into(), json!(self.status));
        data.insert("size_bytes".into(), json!(self.size_bytes));
        if let Some(reason) = self.reason.as_ref().filter(|r| !r.is_empty()) {
            data.insert("reason".into(), json!(reason));
        }
        if let Some(error) = &self.error {
            data.insert("error".into(), error.clone());
        }
        Value::Object(data)
    }
}

pub struct Downloader {
    pub api: BentoClient,
    pub overwrite: bool,
    /// The space of `--space`, for the listings; `None`: the engine's default.
    pub space_id: Option<String>,
    on_bytes: ProgressHook,
    pub entries: Vec<DownloadEntry>,
    claimed: HashSet<PathBuf>,
}

fn split_ext(name: &str) -> (String, String) {
    // `os.path.splitext`: a leading dot is part of the stem.
    match name.rfind('.') {
        Some(index) if index > 0 && !name[..index].chars().all(|c| c == '.') => {
            (name[..index].to_string(), name[index..].to_string())
        }
        _ => (name.to_string(), String::new()),
    }
}

impl Downloader {
    pub fn new(api: BentoClient, overwrite: bool, on_bytes: Option<ProgressHook>) -> Self {
        Self {
            api,
            overwrite,
            space_id: None,
            on_bytes: on_bytes.unwrap_or_else(noop_hook),
            entries: Vec::new(),
            claimed: HashSet::new(),
        }
    }

    pub fn target(&mut self, directory: &Path, name: &str) -> PathBuf {
        let safe = safe_local_name(name, "archivo");
        let mut candidate = directory.join(&safe);
        let (stem, suffix) = split_ext(&safe);
        let mut counter = 2;
        while self.claimed.contains(&candidate) {
            candidate = directory.join(format!("{stem} ({counter}){suffix}"));
            counter += 1;
        }
        self.claimed.insert(candidate.clone());
        candidate
    }

    pub async fn file(&mut self, asset: &Value, bento_path: &str, directory: &Path) {
        let id = value_str(asset.get("id"));
        let label = value_str(asset.get("filename"))
            .filter(|f| !f.is_empty())
            .or_else(|| id.clone())
            .unwrap_or_default();
        let target = self.target(directory, &label);
        let size = asset.get("size_bytes").and_then(Value::as_i64).unwrap_or(0);
        let mut entry = DownloadEntry {
            path: bento_path.to_string(),
            local_path: target.display().to_string(),
            status: "downloaded".into(),
            size_bytes: size,
            id: id.clone(),
            reason: None,
            error: None,
        };
        if target.exists() && !self.overwrite {
            entry.status = "skipped".into();
            entry.reason = Some("exists".into());
            self.entries.push(entry);
            (self.on_bytes)(size);
            return;
        }
        let file_name = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let partial = target.with_file_name(format!(".{file_name}.bento-part"));
        let result = self
            .fetch(id.as_deref().unwrap_or(""), directory, &partial, &target)
            .await;
        if let Err(error) = result {
            let _ = tokio::fs::remove_file(&partial).await;
            entry.status = "failed".into();
            entry.error = Some(error);
        }
        self.entries.push(entry);
        (self.on_bytes)(size);
    }

    async fn fetch(&self, id: &str, directory: &Path, partial: &Path, target: &Path) -> Result<(), Value> {
        use tokio::io::AsyncWriteExt;
        tokio::fs::create_dir_all(directory)
            .await
            .map_err(|e| failure_from_io(&e))?;
        let mut response = self
            .api
            .stream("GET", &format!("/assets/{id}/download"), None)
            .await
            .map_err(|e| failure_from_cli(&e))?;
        let mut handle = tokio::fs::File::create(partial)
            .await
            .map_err(|e| failure_from_io(&e))?;
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => handle.write_all(&chunk).await.map_err(|e| failure_from_io(&e))?,
                Ok(None) => break,
                Err(_) => {
                    return Err(failure_from_cli(&crate::client::unreachable(
                        &self.api.base_url,
                        Some("ReadError"),
                    )));
                }
            }
        }
        handle.flush().await.map_err(|e| failure_from_io(&e))?;
        drop(handle);
        tokio::fs::rename(partial, target)
            .await
            .map_err(|e| failure_from_io(&e))?;
        Ok(())
    }

    pub async fn folder(
        &mut self,
        folder_id: Option<&str>,
        bento_path: &str,
        directory: &Path,
    ) -> Result<(), CliError> {
        if let Err(error) = tokio::fs::create_dir_all(directory).await {
            self.entries.push(DownloadEntry {
                path: bento_path.to_string(),
                local_path: directory.display().to_string(),
                status: "failed".into(),
                size_bytes: 0,
                id: None,
                reason: None,
                error: Some(failure_from_io(&error)),
            });
            return Ok(());
        }
        let mut cursor: Option<String> = None;
        loop {
            let page = self
                .api
                .get(
                    "/drive/items",
                    Some(json!({
                        "folder_id": folder_id, "cursor": cursor, "limit": DOWNLOAD_PAGE, "space": self.space_id
                    })),
                )
                .await?;
            let items = page.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
            for item in items {
                let name = value_str(item.get("name")).unwrap_or_default();
                let child_path = join_path(bento_path, &name);
                if item.get("type").and_then(Value::as_str) == Some("folder") {
                    let id = value_str(item.get("id")).unwrap_or_default();
                    let label = if name.is_empty() { id.clone() } else { name.clone() };
                    let child_dir = self.target(directory, &label);
                    Box::pin(self.folder(Some(&id), &child_path, &child_dir)).await?;
                } else if let Some(asset) = item.get("asset").filter(|a| !a.is_null()) {
                    self.file(asset, &child_path, directory).await;
                }
            }
            cursor = value_str(page.get("next_cursor")).filter(|c| !c.is_empty());
            if cursor.is_none() {
                return Ok(());
            }
        }
    }

    pub fn summary(&self) -> Value {
        let count = |status: &str| self.entries.iter().filter(|entry| entry.status == status).count();
        let bytes: i64 = self
            .entries
            .iter()
            .filter(|e| e.status == "downloaded")
            .map(|e| e.size_bytes)
            .sum();
        json!({
            "downloaded": count("downloaded"),
            "skipped": count("skipped"),
            "failed": count("failed"),
            "bytes": bytes,
            "items": self.entries.iter().map(DownloadEntry::public).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(status: &str, size: i64) -> UploadEntry {
        let mut entry = UploadEntry::new(format!("/tmp/{status}"), status);
        entry.size_bytes = size;
        entry
    }

    #[test]
    fn summarize_counts_and_dry_run_fields() {
        let entries = vec![
            entry("uploaded", 10),
            entry("duplicate", 5),
            entry("planned", 7),
            entry("failed", 1),
        ];
        let document = summarize(&entries, "/Fotos", true);
        assert_eq!(document["uploaded"], 1);
        assert_eq!(document["duplicates"], 1);
        assert_eq!(document["failed"], 1);
        assert_eq!(document["bytes"], 10);
        assert_eq!(document["planned"], 1);
        assert_eq!(document["planned_bytes"], 7);
        let live = summarize(&entries, "/", false);
        assert!(live.get("planned").is_none());
    }

    #[test]
    fn public_omits_missing_fields() {
        let mut item = entry("skipped", 0);
        item.reason = Some("junk".into());
        assert_eq!(
            item.public(),
            json!({"local_path": "/tmp/skipped", "status": "skipped", "size_bytes": 0, "reason": "junk"})
        );
    }

    #[test]
    fn download_targets_never_collide() {
        let client = BentoClient::new("http://127.0.0.1:9", None, "0", 1.0).unwrap();
        let mut downloader = Downloader::new(client, false, None);
        let dir = Path::new("/tmp/x");
        assert_eq!(downloader.target(dir, "a.jpg"), dir.join("a.jpg"));
        assert_eq!(downloader.target(dir, "a.jpg"), dir.join("a (2).jpg"));
        assert_eq!(downloader.target(dir, "a.jpg"), dir.join("a (3).jpg"));
        assert_eq!(downloader.target(dir, "../x"), dir.join(".._x"));
    }

    #[test]
    fn splitext_keeps_leading_dots() {
        assert_eq!(split_ext("a.tar.gz"), ("a.tar".into(), ".gz".into()));
        assert_eq!(split_ext(".bashrc"), (".bashrc".into(), String::new()));
        assert_eq!(split_ext("noext"), ("noext".into(), String::new()));
    }

    #[test]
    fn plan_marks_missing_and_planned() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.txt"), b"hello").unwrap();
        let client = BentoClient::new("http://127.0.0.1:9", None, "0", 1.0).unwrap();
        let uploader = Uploader::new(client, UploadOptions::default(), None);
        let entries = uploader.plan(&[
            tmp.path().join("a.txt").display().to_string(),
            tmp.path().join("missing").display().to_string(),
        ]);
        assert_eq!(entries.iter().filter(|e| e.status == "failed").count(), 1);
        let planned: Vec<&UploadEntry> = entries.iter().filter(|e| e.status == "planned").collect();
        assert_eq!(planned.len(), 1);
        assert_eq!(planned[0].size_bytes, 5);
    }

    #[tokio::test]
    async fn hashing_and_in_batch_duplicates() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.txt"), b"hello").unwrap();
        std::fs::write(tmp.path().join("b.txt"), b"hello").unwrap();
        let client = BentoClient::new("http://127.0.0.1:9", None, "0", 1.0).unwrap();
        let uploader = Uploader::new(
            client,
            UploadOptions {
                dedupe: false,
                ..UploadOptions::default()
            },
            None,
        );
        let mut entries = uploader.plan(&[tmp.path().display().to_string() + "/"]);
        uploader.hash_all(&mut entries).await;
        assert!(
            entries.iter().all(
                |e| e.sha256.as_deref() == Some("2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824")
            )
        );
        uploader.lookup(&mut entries).await.unwrap();
        assert_eq!(
            entries
                .iter()
                .filter(|e| e.reason.as_deref() == Some("same_content_in_batch"))
                .count(),
            1
        );
    }
}
