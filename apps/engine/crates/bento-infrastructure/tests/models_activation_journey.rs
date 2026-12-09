//! Smart-search model journeys over the real adapters, with a fake catalog and a fake download host (the
//! `FakeModelHost` journeys): activate, download through the
//! `https` URL rewrite seam to a loopback host (primary gone, mirror serves), verify on disk, hand over at `starting`,
//! remove, then switch to the other model. No network, no real model.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use parking_lot::Mutex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use bento_adapters::db::Database;
use bento_adapters::jobs::SQLiteJobQueue;
use bento_adapters::models::filesystem_store::FilesystemModelStore;
use bento_adapters::models::http_downloader::{HttpModelDownloader, HttpModelDownloaderOptions};
use bento_adapters::models::manifest_catalog::ManifestModelCatalog;
use bento_adapters::models::sqlite_status::SQLiteSmartSearchStatusRepository;
use bento_application::smart_search::activation::{
    DownloadJobResult, SmartSearchActivationService, SmartSearchHooksPort, SmartSearchProviderSwitchPort,
};
use bento_domain::errors::DomainError;
use bento_domain::jobs::JobType;
use bento_domain::smart_search::{EmbeddingSpace, ModelSpec, SmartSearchState};
use bento_infrastructure::models::{license_text, model_notice_text, packaged_model_catalog};
use bento_ports::jobs::JobQueuePort;
use bento_ports::repositories::ClockPort;

const PRIMARY_HOST: &str = "huggingface.bento.example";
const MIRROR_HOST: &str = "mirror.bento.example";

struct FixedClock;

impl ClockPort for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 26, 12, 0, 0).unwrap()
    }
}

#[derive(Default)]
struct Switch {
    value: Mutex<String>,
}

#[async_trait]
impl SmartSearchProviderSwitchPort for Switch {
    async fn locked(&self) -> Result<bool, DomainError> {
        Ok(false)
    }

    async fn enable(&self) -> Result<(), DomainError> {
        *self.value.lock() = "managed".into();
        Ok(())
    }

    async fn disable(&self) -> Result<(), DomainError> {
        *self.value.lock() = "disabled".into();
        Ok(())
    }
}

#[derive(Default)]
struct Hooks {
    started: Mutex<Vec<(String, std::path::PathBuf)>>,
    stopped: Mutex<Vec<Option<String>>>,
}

#[async_trait]
impl SmartSearchHooksPort for Hooks {
    async fn starting(&self, _spec: &ModelSpec, space: &EmbeddingSpace, weights: &Path) -> Result<(), DomainError> {
        self.started.lock().push((space.id.clone(), weights.to_path_buf()));
        Ok(())
    }

    async fn update_ready(
        &self,
        _spec: &ModelSpec,
        _space: &EmbeddingSpace,
        _weights: &Path,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    async fn stopped(&self, space_id: Option<&str>) -> Result<(), DomainError> {
        self.stopped.lock().push(space_id.map(str::to_string));
        Ok(())
    }
}

/// Loopback stand-in for Hugging Face and the mirror: `GET /<host>/<path>` serves the blob registered for that
/// path (with `Range` support); unknown or `missing` paths answer 404.
struct FakeHost {
    port: u16,
    blobs: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    seen: Arc<Mutex<Vec<(String, u16, Option<String>)>>>,
}

impl FakeHost {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let blobs: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
        let seen: Arc<Mutex<Vec<(String, u16, Option<String>)>>> = Arc::default();
        let (b, s) = (blobs.clone(), seen.clone());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (b, s) = (b.clone(), s.clone());
                tokio::spawn(async move { serve(stream, b, s).await });
            }
        });
        Self { port, blobs, seen }
    }

    fn rewrite(&self) -> Arc<dyn Fn(&str) -> String + Send + Sync> {
        let port = self.port;
        Arc::new(move |url: &str| format!("http://127.0.0.1:{port}/{}", url.trim_start_matches("https://")))
    }

    fn statuses_for(&self, host: &str) -> Vec<u16> {
        let prefix = format!("/{host}/");
        self.seen
            .lock()
            .iter()
            .filter(|(path, _, _)| path.starts_with(&prefix))
            .map(|(_, s, _)| *s)
            .collect()
    }
}

async fn serve(
    stream: tokio::net::TcpStream,
    blobs: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    seen: Arc<Mutex<Vec<(String, u16, Option<String>)>>>,
) {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).await.unwrap_or(0) == 0 {
        return;
    }
    let path = request_line.split_whitespace().nth(1).unwrap_or("/").to_string();
    let mut range = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await.unwrap_or(0) == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.trim().eq_ignore_ascii_case("range")
        {
            range = Some(value.trim().to_string());
        }
    }
    let mut stream = reader.into_inner();
    let blob = blobs.lock().get(&path).cloned();
    let Some(body) = blob else {
        seen.lock().push((path, 404, range));
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        return;
    };
    let start: usize = range
        .as_deref()
        .map(|r| {
            r.trim_start_matches("bytes=")
                .trim_end_matches('-')
                .parse()
                .unwrap_or(0)
        })
        .unwrap_or(0);
    let head = if start > 0 {
        format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
            body.len() - start,
            start,
            body.len() - 1,
            body.len()
        )
    } else {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
            body.len()
        )
    };
    seen.lock().push((path, if start > 0 { 206 } else { 200 }, range));
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&body[start..]).await;
    let _ = stream.flush().await;
}

fn blob(size: usize, seed: usize) -> Vec<u8> {
    (0..size).map(|i| ((i * 31 + seed) % 253) as u8).collect()
}

/// A packaged spec shrunk to a tiny weights file served by the fake host (primary first, then the mirror).
fn tiny(spec: &ModelSpec, data: &[u8]) -> ModelSpec {
    let mut spec = spec.clone();
    let mut weights = spec.weights().clone();
    weights.name = format!("{}-tiny.gguf", spec.model_id);
    weights.urls = vec![
        format!("https://{PRIMARY_HOST}/{}/{}", spec.model_id, weights.name),
        format!("https://{MIRROR_HOST}/{}/{}", spec.model_id, weights.name),
    ];
    weights.size_bytes = data.len() as i64;
    weights.sha256 = hex::encode(Sha256::digest(data));
    spec.files = vec![weights];
    spec
}

struct Kit {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
    host: FakeHost,
    service: SmartSearchActivationService,
    repository: Arc<SQLiteSmartSearchStatusRepository>,
    jobs: Arc<SQLiteJobQueue>,
    store: Arc<FilesystemModelStore>,
    switch: Arc<Switch>,
    hooks: Arc<Hooks>,
    specs: Vec<ModelSpec>,
}

impl Kit {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("models");
        let host = FakeHost::start().await;
        let packaged = packaged_model_catalog().expect("catalog");
        let specs: Vec<ModelSpec> = packaged
            .all()
            .iter()
            .enumerate()
            .map(|(index, spec)| {
                let data = blob(300 * 1024 + index * 4096, index * 7 + 1);
                let spec = tiny(spec, &data);
                // Only the mirror has the files: the primary answers 404.
                host.blobs.lock().insert(
                    format!("/{}", spec.weights().urls[1].trim_start_matches("https://")),
                    data,
                );
                spec
            })
            .collect();
        let catalog = ManifestModelCatalog::new(specs.clone(), specs[0].model_id.clone()).expect("fake catalog");
        let database = Database::open(dir.path().join("bento.sqlite3")).expect("db");
        let clock: Arc<dyn ClockPort> = Arc::new(FixedClock);
        let repository = Arc::new(SQLiteSmartSearchStatusRepository::new(database.clone(), clock.clone()));
        let jobs = Arc::new(SQLiteJobQueue::new(database, clock));
        let store = Arc::new(FilesystemModelStore::new(&root));
        let switch = Arc::new(Switch::default());
        *switch.value.lock() = "disabled".into();
        let hooks = Arc::new(Hooks::default());
        let downloader = HttpModelDownloader::new(HttpModelDownloaderOptions {
            user_agent: "Bento/0.0.0-test".into(),
            rewrite_url: Some(host.rewrite()),
            allow_http_loopback: true,
            ..Default::default()
        })
        .expect("downloader");
        let mut service = SmartSearchActivationService::new(
            Arc::new(catalog),
            store.clone(),
            repository.clone(),
            jobs.clone(),
            switch.clone(),
        );
        let license_store = store.clone();
        service.write_license = Some(Arc::new(move |spec: &ModelSpec| {
            let license = license_text(&spec.license_spdx)
                .map_err(|error| DomainError::new("license_not_found", error.to_string(), Default::default()))?;
            license_store.write_license(spec, &license, model_notice_text(&spec.model_id).as_deref())
        }));
        service.hooks = hooks.clone();
        service.downloader = Some(Arc::new(downloader));
        service.sleep =
            Arc::new(|_seconds: f64| -> futures::future::BoxFuture<'static, ()> { Box::pin(tokio::task::yield_now()) });
        service.network_retry_delays = vec![0.0];
        Self {
            _dir: dir,
            root,
            host,
            service,
            repository,
            jobs,
            store,
            switch,
            hooks,
            specs,
        }
    }

    /// Run the queued `model_download` job of the current space, as the worker would.
    async fn run_download(&self) -> DownloadJobResult {
        let space_id = self.repository.load().await.expect("status").space_id.expect("space");
        let (jobs, _) = self.jobs.list(None, 100).await.expect("jobs");
        let job = jobs
            .into_iter()
            .filter(|job| job.type_ == JobType::ModelDownload)
            .rfind(|job| job.payload.get("space_id") == Some(&Value::String(space_id.clone())))
            .expect("download job");
        self.service
            .run_download_job(&job.payload, false)
            .await
            .expect("download job ran")
    }
}

#[tokio::test]
async fn activate_downloads_from_the_mirror_verifies_and_hands_over_at_starting() {
    let kit = Kit::new().await;
    let spec = kit.specs[0].clone();
    let space_id = spec.space(None, false).expect("space").id;

    let view = kit.service.activate(None, None).await.expect("activate");
    assert_eq!(view.status.state, SmartSearchState::Downloading);
    assert_eq!(view.status.space_id.as_deref(), Some(space_id.as_str()));
    assert_eq!(*kit.switch.value.lock(), "managed");

    assert_eq!(kit.run_download().await, DownloadJobResult::Starting);

    let status = kit.repository.load().await.expect("status");
    assert_eq!(status.state, SmartSearchState::Starting);
    assert_eq!(status.bytes_done, spec.weights().size_bytes);
    assert_eq!(kit.host.statuses_for(PRIMARY_HOST), vec![404]);
    assert_eq!(kit.host.statuses_for(MIRROR_HOST), vec![200]);
    let weights = kit.store.path_for(&spec, spec.weights()).expect("path");
    assert_eq!(
        std::fs::metadata(&weights).expect("weights").len() as i64,
        spec.weights().size_bytes
    );
    assert!(kit.store.verify(&spec));
    assert!(weights.with_file_name("LICENSE").exists());
    assert_eq!(*kit.hooks.started.lock(), vec![(space_id.clone(), weights)]);

    kit.service.runtime_ready(&space_id).await.expect("runtime ready");
    let state = kit.repository.load().await.expect("status").state;
    assert!(
        matches!(state, SmartSearchState::Indexing | SmartSearchState::Ready),
        "{state:?}"
    );
}

#[tokio::test]
async fn remove_frees_every_byte_then_switching_downloads_the_other_model() {
    let kit = Kit::new().await;
    kit.service.activate(None, None).await.expect("activate");
    assert_eq!(kit.run_download().await, DownloadJobResult::Starting);
    assert_eq!(kit.store.installed().len(), 1);

    let (view, freed) = kit.service.remove().await.expect("remove");
    assert_eq!(view.status.state, SmartSearchState::Off);
    assert!(freed >= kit.specs[0].weights().size_bytes);
    assert!(kit.store.installed().is_empty());
    assert_eq!(*kit.switch.value.lock(), "disabled");
    let leftover: Vec<_> = walk(&kit.root);
    assert!(leftover.is_empty(), "{leftover:?}");

    let other = kit.specs[1].clone();
    let view = kit
        .service
        .activate(Some(&other.model_id), None)
        .await
        .expect("activate other");
    let other_space = other.space(None, false).expect("space").id;
    assert_eq!(view.status.space_id.as_deref(), Some(other_space.as_str()));
    assert_eq!(kit.run_download().await, DownloadJobResult::Starting);
    let installed = kit.store.installed();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].model_id, other.model_id);
    assert_eq!(kit.hooks.started.lock().last().expect("started").0, other_space);
}

#[tokio::test]
async fn cancel_mid_journey_leaves_no_model_bytes_behind() {
    let kit = Kit::new().await;
    kit.service.activate(None, None).await.expect("activate");
    let (jobs, _) = kit.jobs.list(None, 100).await.expect("jobs");
    let payload = jobs
        .into_iter()
        .find(|job| job.type_ == JobType::ModelDownload)
        .expect("job")
        .payload;
    let view = kit.service.cancel().await.expect("cancel");
    assert_eq!(view.status.state, SmartSearchState::Off);
    let result = kit.service.run_download_job(&payload, false).await.expect("job");
    assert_eq!(result, DownloadJobResult::Skipped);
    assert!(kit.host.seen.lock().is_empty());
    assert!(kit.store.installed().is_empty());
}

fn walk(root: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(walk(&path));
        } else {
            found.push(path);
        }
    }
    found
}
