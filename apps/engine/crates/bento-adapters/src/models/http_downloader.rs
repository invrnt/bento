//! `ModelDownloaderPort` over `reqwest`: resumable, verified downloads of pinned model files.
//!
//! - Resumes from the size of `dest_part` with `Range: bytes=<n>-` (plus `If-Range` when a strong ETag is known)
//!   and requires `206` with a matching `Content-Range`. A `200` (the server ignored the range or the ETag
//!   changed), a changed ETag or a bad `Content-Range` restarts the file from zero.
//! - Tries `file.urls` in order (pinned Hugging Face first, then the Bento mirror). A `4xx` moves on to the next
//!   URL; a connection that cannot be opened or a `5xx`/`429` also moves on, and makes the final result `network`
//!   (retryable) instead of `failed`. A connection that drops mid-body, or ends before its `Content-Length`,
//!   returns `network` right away: the `.part` keeps every byte received. `timeout_seconds` (30 s) bounds the
//!   connect and every read, so a connection that stays open but sends nothing also ends as `network`.
//! - Honors the standard proxy variables (`HTTPS_PROXY`, `NO_PROXY`) through reqwest's system proxy support.
//! - Hashes while streaming (re-reading the existing `.part` first on resume). On a match the file is fsynced
//!   and atomically renamed to its final name; on a mismatch the `.part` is deleted.
//! - Calls `should_stop()` between 4 MiB blocks and `on_progress` at most every 250 ms.
//! - Privacy: the only headers are a generic `User-Agent`, `Accept-Encoding: identity` and the range headers. No
//!   cookies, no `Authorization`. Redirects must stay on `https`. URLs are never logged.

use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bento_domain::errors::DomainError;
use bento_domain::smart_search::ModelFile;
use bento_ports::models::{DownloadOutcome, DownloadResult, ModelDownloaderPort, ProgressCallback, StopCheck};
use once_cell::sync::Lazy;
use regex::Regex;
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

const LOGGER: &str = "bento.models.download";

pub const BLOCK_BYTES: i64 = 4 * 1024 * 1024;
pub const READ_BYTES: i64 = 64 * 1024;
pub const PROGRESS_INTERVAL_SECONDS: f64 = 0.25;
pub const DEFAULT_TIMEOUT_SECONDS: f64 = 30.0;
pub const PART_SUFFIX: &str = ".part";
pub const META_SUFFIX: &str = ".meta";

static CONTENT_RANGE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)^\s*bytes\s+(\d+)-(\d+)/(\d+|\*)\s*$").unwrap_or_else(|_| unreachable!("static regex"))
});

/// Monotonic clock seam (seconds).
pub type MonotonicClock = Arc<dyn Fn() -> f64 + Send + Sync>;
/// Test seam: points the pinned `https` URLs at a local fake host.
pub type RewriteUrl = Arc<dyn Fn(&str) -> String + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum HttpModelDownloaderError {
    #[error("block_bytes and read_bytes must be positive")]
    InvalidBlockSize,
    #[error("dest_part must end with .part")]
    InvalidPartPath,
    #[error("the HTTP client could not be built")]
    Client,
}

impl From<HttpModelDownloaderError> for DomainError {
    fn from(err: HttpModelDownloaderError) -> Self {
        DomainError {
            code: "invalid_argument".to_string(),
            message: err.to_string(),
            details: Map::new(),
        }
    }
}

/// The server's answer means the `.part` must be discarded and the file fetched from zero.
struct Restart;

#[derive(Default)]
struct UrlAttempt {
    outcome: Option<DownloadOutcome>,
    transient: bool,
}

struct Progress {
    callback: ProgressCallback,
    total: i64,
    interval: f64,
    monotonic: MonotonicClock,
    last_at: f64,
}

impl Progress {
    fn report(&mut self, done: i64, force: bool) {
        let now = (self.monotonic)();
        if force || now - self.last_at >= self.interval {
            self.last_at = now;
            (self.callback)(done, self.total);
        }
    }
}

#[derive(Clone)]
pub struct HttpModelDownloaderOptions {
    pub user_agent: String,
    pub timeout_seconds: f64,
    pub block_bytes: i64,
    pub read_bytes: i64,
    pub progress_interval_seconds: f64,
    pub monotonic: MonotonicClock,
    /// Test seam (with `allow_http_loopback`); production code passes neither.
    pub rewrite_url: Option<RewriteUrl>,
    pub allow_http_loopback: bool,
}

impl Default for HttpModelDownloaderOptions {
    fn default() -> Self {
        let started = Instant::now();
        Self {
            user_agent: "Bento".to_string(),
            timeout_seconds: DEFAULT_TIMEOUT_SECONDS,
            block_bytes: BLOCK_BYTES,
            read_bytes: READ_BYTES,
            progress_interval_seconds: PROGRESS_INTERVAL_SECONDS,
            monotonic: Arc::new(move || started.elapsed().as_secs_f64()),
            rewrite_url: None,
            allow_http_loopback: false,
        }
    }
}

pub struct HttpModelDownloader {
    user_agent: String,
    block_bytes: i64,
    read_bytes: i64,
    interval: f64,
    monotonic: MonotonicClock,
    rewrite_url: Option<RewriteUrl>,
    allow_http_loopback: bool,
    client: reqwest::Client,
}

impl HttpModelDownloader {
    pub fn new(options: HttpModelDownloaderOptions) -> Result<Self, HttpModelDownloaderError> {
        if options.block_bytes <= 0 || options.read_bytes <= 0 {
            return Err(HttpModelDownloaderError::InvalidBlockSize);
        }
        let allow_loopback = options.allow_http_loopback;
        let timeout = Duration::from_secs_f64(options.timeout_seconds.max(0.001));
        let policy = reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 10 {
                attempt.error("too many redirects")
            } else if url_allowed(attempt.url().as_str(), allow_loopback) {
                attempt.follow()
            } else {
                attempt.error("Redirect to a disallowed URL")
            }
        });
        let client = crate::http_client::client_builder()
            .redirect(policy)
            .connect_timeout(timeout)
            .read_timeout(timeout)
            .build()
            .map_err(|_| HttpModelDownloaderError::Client)?;
        Ok(Self {
            user_agent: options.user_agent,
            block_bytes: options.block_bytes,
            read_bytes: options.read_bytes.min(options.block_bytes),
            interval: options.progress_interval_seconds,
            monotonic: options.monotonic,
            rewrite_url: options.rewrite_url,
            allow_http_loopback: allow_loopback,
            client,
        })
    }

    pub async fn download(
        &self,
        file: &ModelFile,
        dest_part: &Path,
        on_progress: ProgressCallback,
        should_stop: StopCheck,
    ) -> Result<DownloadOutcome, HttpModelDownloaderError> {
        let name = dest_part.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !name.ends_with(PART_SUFFIX) || name.len() <= PART_SUFFIX.len() {
            return Err(HttpModelDownloaderError::InvalidPartPath);
        }
        let final_path = dest_part.with_file_name(&name[..name.len() - PART_SUFFIX.len()]);
        if let Some(parent) = dest_part.parent()
            && let Err(err) = tokio::fs::create_dir_all(parent).await
        {
            return Ok(self.write_failure(&err, dest_part, None));
        }
        let mut progress = Progress {
            callback: on_progress,
            total: file.size_bytes,
            interval: self.interval,
            monotonic: self.monotonic.clone(),
            last_at: f64::NEG_INFINITY,
        };
        let mut transient = false;
        for url in &file.urls {
            if should_stop() {
                return Ok(outcome(DownloadResult::Stopped, size_of(dest_part), None));
            }
            let attempt = self
                .from_url(url, file, dest_part, &final_path, &mut progress, &should_stop)
                .await;
            if let Some(found) = attempt.outcome {
                return Ok(found);
            }
            transient = transient || attempt.transient;
        }
        let result = if transient {
            DownloadResult::Network
        } else {
            DownloadResult::Failed
        };
        Ok(outcome(result, size_of(dest_part), None))
    }

    // ---------------------------------------------------------------------------------------

    async fn from_url(
        &self,
        url: &str,
        file: &ModelFile,
        part: &Path,
        final_path: &Path,
        progress: &mut Progress,
        should_stop: &StopCheck,
    ) -> UrlAttempt {
        let target = match &self.rewrite_url {
            Some(rewrite) => rewrite(url),
            None => url.to_string(),
        };
        let host = url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or("?".into());
        if !url_allowed(&target, self.allow_http_loopback) {
            tracing::warn!(target: LOGGER, "Model download URL rejected for {}", host);
            return UrlAttempt::default();
        }
        let mut restarted = false;
        loop {
            let mut offset = size_of(part);
            if offset > file.size_bytes {
                discard(part);
                offset = 0;
            }
            if offset == file.size_bytes {
                return UrlAttempt {
                    outcome: Some(self.finalize(file, part, final_path, progress, url).await),
                    transient: false,
                };
            }
            let meta = read_meta(part);
            let etag = if offset > 0 {
                meta.get("etag").and_then(Value::as_str).map(str::to_string)
            } else {
                None
            };
            let response = match self.open(&target, offset, etag.as_deref()).await {
                Ok(response) => response,
                Err(err) => {
                    if err.is_redirect() {
                        tracing::info!(target: LOGGER, "Model download from {} answered HTTP 403", host);
                        return UrlAttempt::default();
                    }
                    tracing::info!(target: LOGGER, "Model download from {} could not connect ({})", host, error_kind(&err));
                    return UrlAttempt {
                        outcome: None,
                        transient: true,
                    };
                }
            };
            let status = response.status().as_u16();
            if status >= 400 || (300..400).contains(&status) {
                if status == 416 && offset > 0 && !restarted {
                    discard(part);
                    restarted = true;
                    continue;
                }
                tracing::info!(target: LOGGER, "Model download from {} answered HTTP {}", host, status);
                return UrlAttempt {
                    outcome: None,
                    transient: status >= 500 || status == 429,
                };
            }
            match self
                .consume(
                    response,
                    url,
                    file,
                    part,
                    final_path,
                    offset,
                    &meta,
                    progress,
                    should_stop,
                )
                .await
            {
                Ok(found) => {
                    return UrlAttempt {
                        outcome: found,
                        transient: false,
                    };
                }
                Err(Restart) => {
                    if restarted {
                        tracing::info!(target: LOGGER, "Model download from {} keeps answering with a different file", host);
                        return UrlAttempt {
                            outcome: None,
                            transient: true,
                        };
                    }
                    discard(part);
                    restarted = true;
                }
            }
        }
    }

    async fn open(&self, url: &str, offset: i64, etag: Option<&str>) -> reqwest::Result<reqwest::Response> {
        let mut headers = HeaderMap::new();
        if let Ok(value) = HeaderValue::from_str(&self.user_agent) {
            headers.insert(reqwest::header::USER_AGENT, value);
        }
        headers.insert(reqwest::header::ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        headers.insert(reqwest::header::ACCEPT, HeaderValue::from_static("*/*"));
        if offset > 0 {
            if let Ok(value) = HeaderValue::from_str(&format!("bytes={offset}-")) {
                headers.insert(reqwest::header::RANGE, value);
            }
            if let Some(tag) = etag.filter(|tag| !tag.starts_with("W/"))
                && let Ok(value) = HeaderValue::from_str(tag)
            {
                headers.insert(reqwest::header::IF_RANGE, value);
            }
        }
        self.client.get(url).headers(headers).send().await
    }

    #[allow(clippy::too_many_arguments)]
    async fn consume(
        &self,
        mut response: reqwest::Response,
        url: &str,
        file: &ModelFile,
        part: &Path,
        final_path: &Path,
        mut offset: i64,
        meta: &Map<String, Value>,
        progress: &mut Progress,
        should_stop: &StopCheck,
    ) -> Result<Option<DownloadOutcome>, Restart> {
        let status = response.status().as_u16();
        let etag = response
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let mut start = 0;
        if status == 206 {
            let header = response
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok());
            match range_start(header, file.size_bytes) {
                Some(found) if found == offset || found == 0 => start = found,
                _ => return Err(Restart),
            }
            let stored = meta.get("etag").and_then(Value::as_str);
            if offset > 0
                && let (Some(stored), Some(current)) = (stored, etag.as_deref())
                && !stored.is_empty()
                && stored != current
            {
                return Err(Restart);
            }
        } else if status != 200 {
            return Ok(None);
        }
        // A `200` while resuming (range ignored or If-Range mismatch) starts the file again from zero.
        if start == 0 {
            offset = 0;
        }
        let mut digest = Sha256::new();
        let opened = if offset > 0 {
            tokio::fs::OpenOptions::new().read(true).write(true).open(part).await
        } else {
            tokio::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(part)
                .await
        };
        let mut handle = match opened {
            Ok(handle) => handle,
            Err(err) => return Ok(Some(self.write_failure(&err, part, None))),
        };
        if offset > 0 {
            let prefix_path = part.to_path_buf();
            let hashed = tokio::task::spawn_blocking(move || hash_prefix_of(&prefix_path, offset)).await;
            match hashed {
                Ok(Ok(prefix)) => digest = prefix,
                Ok(Err(err)) => return Ok(Some(self.write_failure(&err, part, None))),
                Err(_) => return Ok(Some(outcome(DownloadResult::Failed, size_of(part), None))),
            }
            let positioned = async {
                handle.seek(SeekFrom::Start(offset as u64)).await?;
                handle.set_len(offset as u64).await
            }
            .await;
            if let Err(err) = positioned {
                return Ok(Some(self.write_failure(&err, part, None)));
            }
        }
        write_meta(part, etag.as_deref(), file);
        let mut done = offset;
        let mut in_block: i64 = 0;
        progress.report(done, true);
        loop {
            let chunk = match response.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(err) => {
                    let _ = handle.flush().await;
                    tracing::info!(target: LOGGER, "Model download interrupted at {} bytes ({})", done, error_kind(&err));
                    progress.report(done, true);
                    return Ok(Some(outcome(DownloadResult::Network, done, Some(url))));
                }
            };
            let mut rest: &[u8] = &chunk;
            while !rest.is_empty() {
                let want = (self.block_bytes - in_block).min(rest.len() as i64).max(1) as usize;
                let (piece, tail) = rest.split_at(want.min(rest.len()));
                rest = tail;
                if done + piece.len() as i64 > file.size_bytes {
                    // More bytes than pinned: this is not the file we asked for.
                    drop(handle);
                    discard(part);
                    return Ok(Some(outcome(DownloadResult::Checksum, 0, Some(url))));
                }
                if let Err(err) = handle.write_all(piece).await {
                    return Ok(Some(self.write_failure(&err, part, Some(done))));
                }
                digest.update(piece);
                done += piece.len() as i64;
                in_block += piece.len() as i64;
                progress.report(done, false);
                if in_block >= self.block_bytes {
                    in_block = 0;
                    let _ = handle.flush().await;
                    if should_stop() {
                        progress.report(done, true);
                        return Ok(Some(outcome(DownloadResult::Stopped, done, Some(url))));
                    }
                }
            }
        }
        if done < file.size_bytes {
            let _ = handle.flush().await;
            tracing::info!(target: LOGGER, "Model download ended early at {} bytes", done);
            progress.report(done, true);
            return Ok(Some(outcome(DownloadResult::Network, done, Some(url))));
        }
        let synced = async {
            handle.flush().await?;
            handle.sync_all().await
        }
        .await;
        if let Err(err) = synced {
            return Ok(Some(self.write_failure(&err, part, Some(done))));
        }
        drop(handle);
        let actual = hex::encode(digest.finalize());
        Ok(Some(
            self.complete(&actual, file, part, final_path, progress, url).await,
        ))
    }

    /// The `.part` already holds every byte (a stop right at the end, or a kill before the rename).
    async fn finalize(
        &self,
        file: &ModelFile,
        part: &Path,
        final_path: &Path,
        progress: &mut Progress,
        url: &str,
    ) -> DownloadOutcome {
        let path = part.to_path_buf();
        let size = file.size_bytes;
        let hashed = tokio::task::spawn_blocking(move || hash_prefix_of(&path, size)).await;
        let actual = match hashed {
            Ok(Ok(digest)) => hex::encode(digest.finalize()),
            Ok(Err(err)) => return self.write_failure(&err, part, None),
            Err(_) => return outcome(DownloadResult::Failed, size_of(part), None),
        };
        self.complete(&actual, file, part, final_path, progress, url).await
    }

    async fn complete(
        &self,
        actual: &str,
        file: &ModelFile,
        part: &Path,
        final_path: &Path,
        progress: &mut Progress,
        url: &str,
    ) -> DownloadOutcome {
        if actual != file.sha256 {
            tracing::warn!(target: LOGGER, "Model file {} failed its sha256 check; the partial file was deleted", file.name);
            discard(part);
            return outcome(DownloadResult::Checksum, 0, Some(url));
        }
        if let Err(err) = tokio::fs::rename(part, final_path).await {
            return self.write_failure(&err, part, None);
        }
        if let Some(parent) = final_path.parent() {
            fsync_dir(parent);
        }
        unlink(&meta_path(part));
        progress.report(file.size_bytes, true);
        outcome(DownloadResult::Completed, file.size_bytes, Some(url))
    }

    fn write_failure(&self, err: &std::io::Error, part: &Path, done: Option<i64>) -> DownloadOutcome {
        let bytes_done = done.unwrap_or_else(|| size_of(part));
        if is_no_space(err) {
            tracing::warn!(target: LOGGER, "Model download stopped: the disk is full");
            return outcome(DownloadResult::NoSpace, bytes_done, None);
        }
        tracing::warn!(target: LOGGER, "Model download could not write its file ({:?})", err.kind());
        outcome(DownloadResult::Failed, bytes_done, None)
    }
}

#[async_trait]
impl ModelDownloaderPort for HttpModelDownloader {
    async fn download(
        &self,
        file: &ModelFile,
        dest_part: &Path,
        on_progress: ProgressCallback,
        should_stop: StopCheck,
    ) -> Result<DownloadOutcome, DomainError> {
        HttpModelDownloader::download(self, file, dest_part, on_progress, should_stop)
            .await
            .map_err(DomainError::from)
    }
}

// ---------------------------------------------------------------------------------------

fn outcome(result: DownloadResult, bytes_done: i64, url_used: Option<&str>) -> DownloadOutcome {
    DownloadOutcome {
        result,
        bytes_done,
        url_used: url_used.map(str::to_string),
    }
}

fn url_allowed(url: &str, allow_http_loopback: bool) -> bool {
    let Ok(parts) = url::Url::parse(url) else { return false };
    let host = parts.host_str().filter(|h| !h.is_empty());
    if parts.scheme() == "https" && host.is_some() {
        return true;
    }
    parts.scheme() == "http" && allow_http_loopback && is_loopback(host)
}

fn is_loopback(host: Option<&str>) -> bool {
    let Some(host) = host else { return false };
    if host == "localhost" {
        return true;
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.parse::<IpAddr>().map(|ip| ip.is_loopback()).unwrap_or(false)
}

fn range_start(header: Option<&str>, size: i64) -> Option<i64> {
    let captures = CONTENT_RANGE_RE.captures(header.unwrap_or(""))?;
    let start: i64 = captures.get(1)?.as_str().parse().ok()?;
    let end: i64 = captures.get(2)?.as_str().parse().ok()?;
    let total = captures.get(3)?.as_str();
    if end < start || end >= size {
        return None;
    }
    if total != "*" && total.parse::<i64>().ok()? != size {
        return None;
    }
    Some(start)
}

fn hash_prefix_of(path: &Path, length: i64) -> std::io::Result<Sha256> {
    let mut digest = Sha256::new();
    let mut handle = std::fs::File::open(path)?;
    handle.seek(SeekFrom::Start(0))?;
    let mut remaining = length.max(0) as u64;
    let mut buffer = vec![0_u8; BLOCK_BYTES as usize];
    while remaining > 0 {
        let want = remaining.min(buffer.len() as u64) as usize;
        let read = handle.read(&mut buffer[..want])?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
        remaining -= read as u64;
    }
    Ok(digest)
}

fn meta_path(part: &Path) -> PathBuf {
    let mut name = part.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(META_SUFFIX);
    part.with_file_name(name)
}

fn read_meta(part: &Path) -> Map<String, Value> {
    let Ok(text) = std::fs::read_to_string(meta_path(part)) else {
        return Map::new();
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// Resume metadata is an optimisation; without it a resume just skips `If-Range`.
fn write_meta(part: &Path, etag: Option<&str>, file: &ModelFile) {
    let payload = json!({"etag": etag, "sha256": file.sha256, "size_bytes": file.size_bytes});
    let _ = std::fs::write(meta_path(part), payload.to_string());
}

fn fsync_dir(directory: &Path) {
    #[cfg(unix)]
    {
        if let Ok(handle) = std::fs::File::open(directory) {
            let _ = handle.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = directory;
    }
}

fn is_no_space(err: &std::io::Error) -> bool {
    matches!(err.kind(), ErrorKind::StorageFull | ErrorKind::QuotaExceeded)
}

fn error_kind(err: &reqwest::Error) -> &'static str {
    if err.is_timeout() {
        "TimeoutError"
    } else if err.is_connect() {
        "ConnectionError"
    } else if err.is_body() || err.is_decode() {
        "IncompleteRead"
    } else {
        "HTTPException"
    }
}

fn size_of(path: &Path) -> i64 {
    std::fs::metadata(path).map(|m| m.len() as i64).unwrap_or(0)
}

fn unlink(path: &Path) {
    let _ = std::fs::remove_file(path);
}

fn discard(part: &Path) {
    unlink(part);
    unlink(&meta_path(part));
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::smart_search::ModelFileRole;
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    use tokio::net::TcpListener;

    const PRIMARY_URL: &str = "https://huggingface.bento.example/tiny/resolve/abc/tiny-model.gguf";
    const MIRROR_URL: &str = "https://mirror.bento.example/releases/download/models-tiny/tiny-model.gguf";
    const TEST_BLOCK: i64 = 256 * 1024;
    const BLOB_SIZE: usize = 3 * 1024 * 1024;

    #[derive(Default, Clone)]
    struct Behavior {
        drop_at: Option<usize>,
        etag: Option<String>,
        ignore_range: bool,
        wrong_body: bool,
        missing: Vec<String>,
        /// Sleep between 64 KiB pieces of the body (a slow link).
        trickle: Option<Duration>,
        /// At `drop_at`, reset the connection (RST) instead of closing it.
        reset: bool,
        /// Send nothing for `stall.1` once `stall.0` bytes went out.
        stall: Option<(usize, Duration)>,
    }

    #[derive(Clone, Debug)]
    struct Seen {
        path: String,
        range: Option<String>,
        if_range: Option<String>,
        user_agent: Option<String>,
        authorization: Option<String>,
        cookie: Option<String>,
        status: u16,
    }

    struct FakeHost {
        port: u16,
        blob: Vec<u8>,
        behavior: Arc<Mutex<Behavior>>,
        seen: Arc<Mutex<Vec<Seen>>>,
    }

    impl FakeHost {
        async fn start() -> Self {
            let blob: Vec<u8> = (0..BLOB_SIZE).map(|i| ((i * 31 + 7) % 253) as u8).collect();
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let port = listener.local_addr().expect("addr").port();
            let behavior = Arc::new(Mutex::new(Behavior {
                etag: Some("\"tiny-v1\"".into()),
                ..Default::default()
            }));
            let seen = Arc::new(Mutex::new(Vec::new()));
            let (b, s, data) = (behavior.clone(), seen.clone(), blob.clone());
            tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let (b, s, data) = (b.clone(), s.clone(), data.clone());
                    tokio::spawn(async move { serve(stream, b, s, data).await });
                }
            });
            Self {
                port,
                blob,
                behavior,
                seen,
            }
        }

        fn rewrite(&self) -> RewriteUrl {
            let port = self.port;
            Arc::new(move |url: &str| {
                let rest = url.trim_start_matches("https://");
                format!("http://127.0.0.1:{port}/{rest}")
            })
        }

        fn requests_for(&self, url: &str) -> Vec<Seen> {
            let path = format!("/{}", url.trim_start_matches("https://"));
            self.seen.lock().iter().filter(|s| s.path == path).cloned().collect()
        }

        fn fail_primary(&self) {
            self.behavior
                .lock()
                .missing
                .push(format!("/{}", PRIMARY_URL.trim_start_matches("https://")));
        }

        fn file(&self, urls: &[&str]) -> ModelFile {
            ModelFile {
                name: "tiny-model.gguf".into(),
                role: ModelFileRole::Weights,
                urls: urls.iter().map(|u| u.to_string()).collect(),
                size_bytes: self.blob.len() as i64,
                sha256: hex::encode(Sha256::digest(&self.blob)),
            }
        }

        fn downloader(&self) -> HttpModelDownloader {
            HttpModelDownloader::new(HttpModelDownloaderOptions {
                user_agent: "Bento/0.0.0-test".into(),
                block_bytes: TEST_BLOCK,
                rewrite_url: Some(self.rewrite()),
                allow_http_loopback: true,
                ..Default::default()
            })
            .expect("downloader")
        }
    }

    async fn serve(
        stream: tokio::net::TcpStream,
        behavior: Arc<Mutex<Behavior>>,
        seen: Arc<Mutex<Vec<Seen>>>,
        blob: Vec<u8>,
    ) {
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).await.unwrap_or(0) == 0 {
            return;
        }
        let path = request_line.split_whitespace().nth(1).unwrap_or("/").to_string();
        let mut headers = std::collections::HashMap::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).await.unwrap_or(0) == 0 || line.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let b = behavior.lock().clone();
        let mut record = Seen {
            path: path.clone(),
            range: headers.get("range").cloned(),
            if_range: headers.get("if-range").cloned(),
            user_agent: headers.get("user-agent").cloned(),
            authorization: headers.get("authorization").cloned(),
            cookie: headers.get("cookie").cloned(),
            status: 200,
        };
        let mut stream = reader.into_inner();
        if b.missing.contains(&path) {
            record.status = 404;
            seen.lock().push(record);
            let _ = stream
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            return;
        }
        let body: Vec<u8> = if b.wrong_body {
            blob.iter().map(|x| x.wrapping_add(1)).collect()
        } else {
            blob.clone()
        };
        let etag = b.etag.clone().unwrap_or_default();
        let mut start = 0usize;
        if let Some(range) = &record.range
            && !b.ignore_range
            && record.if_range.as_ref().is_none_or(|tag| *tag == etag)
        {
            start = range
                .trim_start_matches("bytes=")
                .trim_end_matches('-')
                .parse()
                .unwrap_or(0);
        }
        let head = if start > 0 {
            record.status = 206;
            format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nETag: {}\r\nConnection: close\r\n\r\n",
                body.len() - start,
                start,
                body.len() - 1,
                body.len(),
                etag
            )
        } else {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: {}\r\nConnection: close\r\n\r\n",
                body.len(),
                etag
            )
        };
        seen.lock().push(record);
        if stream.write_all(head.as_bytes()).await.is_err() {
            return;
        }
        let end = match b.drop_at {
            Some(at) if at > start => at,
            _ => body.len(),
        };
        let mut at = start;
        while at < end {
            let piece_end = match b.stall {
                Some((stall_at, _)) if at < stall_at && stall_at < end => stall_at.min(at + 64 * 1024),
                _ => end.min(at + 64 * 1024),
            };
            if stream.write_all(&body[at..piece_end]).await.is_err() {
                return;
            }
            at = piece_end;
            if let Some((stall_at, pause)) = b.stall
                && at == stall_at
            {
                let _ = stream.flush().await;
                tokio::time::sleep(pause).await;
            }
            if let Some(delay) = b.trickle {
                let _ = stream.flush().await;
                tokio::time::sleep(delay).await;
            }
        }
        let _ = stream.flush().await;
        if b.reset && end < body.len() {
            let _ = stream.set_zero_linger();
            return;
        }
        // Dropping the stream before the full `Content-Length` simulates a dropped connection.
        let mut sink = [0_u8; 1];
        let _ = tokio::time::timeout(Duration::from_millis(1), stream.read(&mut sink)).await;
    }

    fn part_path(dir: &Path) -> PathBuf {
        dir.join("models")
            .join("m")
            .join("abc1234")
            .join("tiny-model.gguf.part")
    }

    fn quiet() -> ProgressCallback {
        Arc::new(|_, _| {})
    }

    fn never_stop() -> StopCheck {
        Arc::new(|| false)
    }

    #[tokio::test]
    async fn downloads_verifies_and_renames_atomically() {
        let host = FakeHost::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let part = part_path(dir.path());
        let progress = Arc::new(Mutex::new(Vec::new()));
        let sink = progress.clone();
        let result = host
            .downloader()
            .download(
                &host.file(&[PRIMARY_URL, MIRROR_URL]),
                &part,
                Arc::new(move |d, t| sink.lock().push((d, t))),
                never_stop(),
            )
            .await
            .expect("download");
        assert_eq!(result.result, DownloadResult::Completed);
        assert_eq!(result.bytes_done, BLOB_SIZE as i64);
        assert_eq!(result.url_used.as_deref(), Some(PRIMARY_URL));
        assert_eq!(
            std::fs::read(part.with_file_name("tiny-model.gguf")).expect("final"),
            host.blob
        );
        assert!(!part.exists());
        assert!(!meta_path(&part).exists());
        assert_eq!(
            *progress.lock().last().expect("progress"),
            (BLOB_SIZE as i64, BLOB_SIZE as i64)
        );
        let request = &host.requests_for(PRIMARY_URL)[0];
        assert_eq!(request.user_agent.as_deref(), Some("Bento/0.0.0-test"));
        assert!(request.authorization.is_none());
        assert!(request.range.is_none());
    }

    #[tokio::test]
    async fn resume_after_a_drop_uses_range_and_keeps_the_hash() {
        let host = FakeHost::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let part = part_path(dir.path());
        let file = host.file(&[PRIMARY_URL]);
        host.behavior.lock().drop_at = Some(1024 * 1024);
        let first = host
            .downloader()
            .download(&file, &part, quiet(), never_stop())
            .await
            .expect("first");
        assert_eq!(first.result, DownloadResult::Network);
        assert_eq!(first.bytes_done, 1024 * 1024);
        assert_eq!(size_of(&part), 1024 * 1024);

        host.behavior.lock().drop_at = None;
        let second = host
            .downloader()
            .download(&file, &part, quiet(), never_stop())
            .await
            .expect("second");
        assert_eq!(second.result, DownloadResult::Completed);
        assert_eq!(
            std::fs::read(part.with_file_name("tiny-model.gguf")).expect("final"),
            host.blob
        );
        let resumed = host.requests_for(PRIMARY_URL).last().cloned().expect("request");
        assert_eq!(resumed.range, Some(format!("bytes={}-", 1024 * 1024)));
        assert_eq!(resumed.if_range.as_deref(), Some("\"tiny-v1\""));
        assert_eq!(resumed.status, 206);
    }

    #[tokio::test]
    async fn a_changed_etag_restarts_from_zero() {
        let host = FakeHost::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let part = part_path(dir.path());
        let file = host.file(&[PRIMARY_URL]);
        host.behavior.lock().drop_at = Some(512 * 1024);
        host.downloader()
            .download(&file, &part, quiet(), never_stop())
            .await
            .expect("first");
        {
            let mut b = host.behavior.lock();
            b.drop_at = None;
            b.etag = Some("\"tiny-v2\"".into());
        }
        let result = host
            .downloader()
            .download(&file, &part, quiet(), never_stop())
            .await
            .expect("second");
        assert_eq!(result.result, DownloadResult::Completed);
        assert_eq!(host.requests_for(PRIMARY_URL).last().expect("request").status, 200);
    }

    #[tokio::test]
    async fn a_200_when_206_was_asked_restarts_from_zero() {
        let host = FakeHost::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let part = part_path(dir.path());
        let file = host.file(&[PRIMARY_URL]);
        host.behavior.lock().drop_at = Some(700 * 1024);
        host.downloader()
            .download(&file, &part, quiet(), never_stop())
            .await
            .expect("first");
        {
            let mut b = host.behavior.lock();
            b.drop_at = None;
            b.ignore_range = true;
        }
        let result = host
            .downloader()
            .download(&file, &part, quiet(), never_stop())
            .await
            .expect("second");
        let last = host.requests_for(PRIMARY_URL).last().cloned().expect("request");
        assert!(last.range.is_some() && last.status == 200);
        assert_eq!(result.result, DownloadResult::Completed);
        assert_eq!(
            std::fs::read(part.with_file_name("tiny-model.gguf")).expect("final"),
            host.blob
        );
    }

    #[tokio::test]
    async fn falls_back_to_the_mirror_and_every_missing_url_is_permanent() {
        let host = FakeHost::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        host.fail_primary();
        let result = host
            .downloader()
            .download(
                &host.file(&[PRIMARY_URL, MIRROR_URL]),
                &part_path(dir.path()),
                quiet(),
                never_stop(),
            )
            .await
            .expect("download");
        assert_eq!(result.result, DownloadResult::Completed);
        assert_eq!(result.url_used.as_deref(), Some(MIRROR_URL));
        assert_eq!(host.requests_for(PRIMARY_URL)[0].status, 404);

        let other = tempfile::tempdir().expect("tempdir");
        host.behavior
            .lock()
            .missing
            .push(format!("/{}", MIRROR_URL.trim_start_matches("https://")));
        let failed = host
            .downloader()
            .download(
                &host.file(&[PRIMARY_URL, MIRROR_URL]),
                &part_path(other.path()),
                quiet(),
                never_stop(),
            )
            .await
            .expect("download");
        assert_eq!(failed.result, DownloadResult::Failed);
    }

    #[tokio::test]
    async fn a_checksum_mismatch_deletes_the_part_file() {
        let host = FakeHost::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let part = part_path(dir.path());
        host.behavior.lock().wrong_body = true;
        let result = host
            .downloader()
            .download(&host.file(&[PRIMARY_URL]), &part, quiet(), never_stop())
            .await
            .expect("dl");
        assert_eq!(result.result, DownloadResult::Checksum);
        assert!(!part.exists());
        assert!(!part.with_file_name("tiny-model.gguf").exists());
        assert!(!meta_path(&part).exists());
    }

    #[tokio::test]
    async fn should_stop_is_polled_between_blocks_and_keeps_the_part() {
        let host = FakeHost::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let part = part_path(dir.path());
        let polls = Arc::new(AtomicUsize::new(0));
        let counter = polls.clone();
        let result = host
            .downloader()
            .download(
                &host.file(&[PRIMARY_URL]),
                &part,
                quiet(),
                Arc::new(move || counter.fetch_add(1, Ordering::SeqCst) + 1 >= 3),
            )
            .await
            .expect("download");
        assert_eq!(result.result, DownloadResult::Stopped);
        assert_eq!(result.bytes_done, 2 * TEST_BLOCK);
        assert_eq!(size_of(&part), 2 * TEST_BLOCK);
        assert_eq!(polls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_complete_part_left_by_a_kill_is_verified_without_a_request() {
        let host = FakeHost::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let part = part_path(dir.path());
        std::fs::create_dir_all(part.parent().expect("parent")).expect("mkdir");
        std::fs::write(&part, &host.blob).expect("write");
        let result = host
            .downloader()
            .download(&host.file(&[PRIMARY_URL]), &part, quiet(), never_stop())
            .await
            .expect("dl");
        assert_eq!(result.result, DownloadResult::Completed);
        assert!(host.seen.lock().is_empty());
    }

    #[tokio::test]
    async fn an_unreachable_host_is_a_network_outcome() {
        let host = FakeHost::start().await;
        let closed_port = std::net::TcpListener::bind("127.0.0.1:0")
            .expect("bind")
            .local_addr()
            .expect("a")
            .port();
        let downloader = HttpModelDownloader::new(HttpModelDownloaderOptions {
            timeout_seconds: 2.0,
            rewrite_url: Some(Arc::new(move |_: &str| format!("http://127.0.0.1:{closed_port}/x"))),
            allow_http_loopback: true,
            ..Default::default()
        })
        .expect("downloader");
        let dir = tempfile::tempdir().expect("tempdir");
        let result = downloader
            .download(
                &host.file(&[PRIMARY_URL]),
                &part_path(dir.path()),
                quiet(),
                never_stop(),
            )
            .await;
        assert_eq!(result.expect("dl").result, DownloadResult::Network);
    }

    #[tokio::test]
    async fn plain_http_is_refused_without_the_loopback_test_seam() {
        let host = FakeHost::start().await;
        let downloader = HttpModelDownloader::new(HttpModelDownloaderOptions {
            user_agent: "Bento/0.0.0-test".into(),
            rewrite_url: Some(host.rewrite()),
            ..Default::default()
        })
        .expect("downloader");
        let dir = tempfile::tempdir().expect("tempdir");
        let result = downloader
            .download(
                &host.file(&[PRIMARY_URL]),
                &part_path(dir.path()),
                quiet(),
                never_stop(),
            )
            .await;
        assert_eq!(result.expect("dl").result, DownloadResult::Failed);
        assert!(host.seen.lock().is_empty());
    }

    #[test]
    fn content_range_parsing() {
        assert_eq!(range_start(Some("bytes 10-99/100"), 100), Some(10));
        assert_eq!(range_start(Some("bytes 10-99/*"), 100), Some(10));
        assert_eq!(range_start(Some("bytes 10-100/100"), 100), None);
        assert_eq!(range_start(Some("bytes 10-99/101"), 100), None);
        assert_eq!(range_start(None, 100), None);
        assert!(is_loopback(Some("localhost")) && is_loopback(Some("127.0.0.1")) && is_loopback(Some("[::1]")));
        assert!(!url_allowed("http://example.com/x", true));
        assert!(url_allowed("https://example.com/x", false));
    }

    #[tokio::test]
    async fn sends_only_a_generic_user_agent() {
        let host = FakeHost::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        host.downloader()
            .download(
                &host.file(&[PRIMARY_URL]),
                &part_path(dir.path()),
                quiet(),
                never_stop(),
            )
            .await
            .expect("download");
        let request = &host.requests_for(PRIMARY_URL)[0];
        assert_eq!(request.user_agent.as_deref(), Some("Bento/0.0.0-test"));
        assert!(request.authorization.is_none());
        assert!(request.cookie.is_none());
        assert!(request.range.is_none());
    }

    #[tokio::test]
    async fn progress_is_rate_limited() {
        let host = FakeHost::start().await;
        let file = host.file(&[PRIMARY_URL]);
        // A clock that never moves: only the forced first and last reports go out.
        let frozen = tempfile::tempdir().expect("tempdir");
        let calls = Arc::new(Mutex::new(Vec::new()));
        let sink = calls.clone();
        let downloader = HttpModelDownloader::new(HttpModelDownloaderOptions {
            user_agent: "Bento/0.0.0-test".into(),
            block_bytes: TEST_BLOCK,
            progress_interval_seconds: 0.25,
            monotonic: Arc::new(|| 0.0),
            rewrite_url: Some(host.rewrite()),
            allow_http_loopback: true,
            ..Default::default()
        })
        .expect("downloader");
        let result = downloader
            .download(
                &file,
                &part_path(frozen.path()),
                Arc::new(move |d, _| sink.lock().push(d)),
                never_stop(),
            )
            .await
            .expect("download");
        assert_eq!(result.result, DownloadResult::Completed);
        assert_eq!(*calls.lock(), vec![0, BLOB_SIZE as i64]);

        // A clock that jumps a full interval per call reports every piece.
        let ticking = tempfile::tempdir().expect("tempdir");
        let ticks = Arc::new(AtomicUsize::new(0));
        let every = Arc::new(Mutex::new(Vec::new()));
        let sink = every.clone();
        let downloader = HttpModelDownloader::new(HttpModelDownloaderOptions {
            user_agent: "Bento/0.0.0-test".into(),
            block_bytes: TEST_BLOCK,
            progress_interval_seconds: 0.25,
            monotonic: Arc::new(move || ticks.fetch_add(1, Ordering::SeqCst) as f64),
            rewrite_url: Some(host.rewrite()),
            allow_http_loopback: true,
            ..Default::default()
        })
        .expect("downloader");
        downloader
            .download(
                &file,
                &part_path(ticking.path()),
                Arc::new(move |d, _| sink.lock().push(d)),
                never_stop(),
            )
            .await
            .expect("download");
        let every = every.lock();
        assert!(every.len() > 2);
        assert!(every.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(*every.last().expect("last"), BLOB_SIZE as i64);
    }

    #[tokio::test]
    async fn pause_and_resume_on_a_slow_link() {
        let host = FakeHost::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let part = part_path(dir.path());
        let file = host.file(&[PRIMARY_URL]);
        host.behavior.lock().trickle = Some(Duration::from_millis(2));
        let paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (flag, watched) = (paused.clone(), part.clone());
        let stopped = host
            .downloader()
            .download(
                &file,
                &part,
                quiet(),
                Arc::new(move || {
                    if size_of(&watched) >= 3 * TEST_BLOCK {
                        flag.store(true, Ordering::SeqCst);
                    }
                    flag.load(Ordering::SeqCst)
                }),
            )
            .await
            .expect("first");
        assert_eq!(stopped.result, DownloadResult::Stopped);
        let kept = size_of(&part);
        assert!(kept >= 3 * TEST_BLOCK && kept < BLOB_SIZE as i64);

        host.behavior.lock().trickle = None;
        let resumed = host
            .downloader()
            .download(&file, &part, quiet(), never_stop())
            .await
            .expect("second");
        assert_eq!(resumed.result, DownloadResult::Completed);
        assert_eq!(
            host.requests_for(PRIMARY_URL).last().expect("request").range,
            Some(format!("bytes={kept}-"))
        );
        assert_eq!(
            std::fs::read(part.with_file_name("tiny-model.gguf")).expect("final"),
            host.blob
        );
    }

    #[tokio::test]
    async fn a_connection_reset_keeps_the_bytes_and_the_next_call_resumes_there() {
        let host = FakeHost::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let part = part_path(dir.path());
        let file = host.file(&[PRIMARY_URL, MIRROR_URL]);
        {
            let mut b = host.behavior.lock();
            b.drop_at = Some(1024 * 1024);
            b.reset = true;
        }
        host.fail_primary();
        let downloader = host.downloader();
        let first = downloader
            .download(&file, &part, quiet(), never_stop())
            .await
            .expect("first");
        assert_eq!(first.result, DownloadResult::Network);
        assert!(first.bytes_done > 0 && first.bytes_done <= 1024 * 1024);
        assert_eq!(first.bytes_done, size_of(&part));

        {
            let mut b = host.behavior.lock();
            b.drop_at = None;
            b.reset = false;
        }
        let second = downloader
            .download(&file, &part, quiet(), never_stop())
            .await
            .expect("second");
        assert_eq!(second.result, DownloadResult::Completed);
        assert_eq!(
            host.requests_for(MIRROR_URL).last().expect("request").range,
            Some(format!("bytes={}-", first.bytes_done))
        );
        assert_eq!(
            std::fs::read(part.with_file_name("tiny-model.gguf")).expect("final"),
            host.blob
        );
    }

    #[tokio::test]
    async fn a_silent_connection_hits_the_read_timeout_instead_of_hanging() {
        let host = FakeHost::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let part = part_path(dir.path());
        let file = host.file(&[PRIMARY_URL, MIRROR_URL]);
        host.behavior.lock().stall = Some((1024 * 1024, Duration::from_secs(3)));
        host.fail_primary();
        let downloader = HttpModelDownloader::new(HttpModelDownloaderOptions {
            user_agent: "Bento/0.0.0-test".into(),
            timeout_seconds: 0.5,
            block_bytes: TEST_BLOCK,
            rewrite_url: Some(host.rewrite()),
            allow_http_loopback: true,
            ..Default::default()
        })
        .expect("downloader");

        let started = Instant::now();
        let outcome = downloader
            .download(&file, &part, quiet(), never_stop())
            .await
            .expect("first");
        assert_eq!(outcome.result, DownloadResult::Network);
        assert_eq!(outcome.bytes_done, 1024 * 1024);
        assert_eq!(size_of(&part), 1024 * 1024);
        assert!(started.elapsed() < Duration::from_millis(2500));

        host.behavior.lock().stall = None;
        let resumed = downloader
            .download(&file, &part, quiet(), never_stop())
            .await
            .expect("second");
        assert_eq!(resumed.result, DownloadResult::Completed);
        assert_eq!(
            host.requests_for(MIRROR_URL).last().expect("request").range,
            Some(format!("bytes={}-", 1024 * 1024))
        );
    }

    #[tokio::test]
    async fn a_body_shorter_than_its_content_length_is_resumed_not_accepted() {
        let host = FakeHost::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let part = part_path(dir.path());
        let file = host.file(&[PRIMARY_URL, MIRROR_URL]);
        host.behavior.lock().drop_at = Some(2 * 1024 * 1024);
        host.fail_primary();
        let downloader = host.downloader();
        let first = downloader
            .download(&file, &part, quiet(), never_stop())
            .await
            .expect("first");
        assert_eq!(first.result, DownloadResult::Network);
        assert_eq!(first.bytes_done, 2 * 1024 * 1024);
        assert!(!part.with_file_name("tiny-model.gguf").exists());
        let second = downloader
            .download(&file, &part, quiet(), never_stop())
            .await
            .expect("second");
        assert_eq!(second.result, DownloadResult::Completed);
        assert_eq!(
            std::fs::read(part.with_file_name("tiny-model.gguf")).expect("final"),
            host.blob
        );
    }
}
