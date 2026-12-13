//! The exact cases of the byte range parser, and streaming on the plaintext chunk grid over a fake remote store.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;

use bento_application::content::{
    AssetContentOptions, AssetContentService, ContentAssetsPort, ContentBlobCatalogPort, ContentCachePort,
    ContentLease, ContentSource, PLAYBACK_UNAVAILABLE,
};
use bento_application::storage_pipeline::{LocalBlobFilesPort, RemoteStoreProvider};
use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, ProcessingState};
use bento_domain::errors::DomainError;
use bento_domain::file_io::IO_CHUNK_BYTES;
use bento_domain::playback::{PLAYBACK_MIME_TYPE, playback_filename};
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
use bento_ports::blob_store::{BlobStorePort, RemoteBlobStorePort, RemoteBlobUpload, StoreOptions};

use super::{_range_response, chunk_windows, inline_disposition, parse_byte_range};

#[test]
fn parse_byte_range_cases() {
    for (header, expected) in [
        (None, None),
        (Some("bytes=0-0"), Some((0, 0))),
        (Some("bytes=0-99"), Some((0, 99))),
        (Some("bytes=10-"), Some((10, 99))),
        (Some("bytes=90-500"), Some((90, 99))),
        (Some("bytes=99-99"), Some((99, 99))),
        (Some("bytes=-10"), Some((90, 99))),
        (Some("bytes=-500"), Some((0, 99))),
        (Some(" bytes = 5 - 6 "), Some((5, 6))),
        (Some("items=0-5"), None),
        (Some("bytes=0-1,4-5"), None),
    ] {
        assert_eq!(parse_byte_range(header, 100).ok(), Some(expected), "{header:?}");
    }
}

#[test]
fn unsatisfiable_or_malformed_byte_ranges() {
    for header in [
        "bytes=100-",
        "bytes=150-200",
        "bytes=5-2",
        "bytes=-0",
        "bytes=abc",
        "bytes=-",
        "bytes=1-x",
        "bytes=--5",
    ] {
        assert!(parse_byte_range(Some(header), 100).is_err(), "{header}");
    }
}

#[test]
fn empty_files_cannot_satisfy_any_range() {
    assert!(parse_byte_range(Some("bytes=0-"), 0).is_err());
    assert!(parse_byte_range(Some("bytes=-1"), 0).is_err());
}

#[test]
fn inline_disposition_escapes_quotes_and_keeps_utf8_name() {
    let header = inline_disposition("fac\"tura; año.pdf");
    assert!(header.starts_with("inline; filename=\"fac_tura_ a_o.pdf\""), "{header}");
    assert!(
        header.contains("filename*=UTF-8''fac%22tura%3B%20a%C3%B1o.pdf"),
        "{header}"
    );
}

// Streaming on the plaintext chunk grid --------------------------------------------------------------------------

const MIB: i64 = IO_CHUNK_BYTES as i64;

#[test]
fn chunk_windows_follow_the_plaintext_grid() {
    let windows = |start: i64, length: i64| chunk_windows(start, length).collect::<Vec<_>>();
    assert_eq!(windows(0, 10), vec![(0, 10)]);
    assert!(windows(5, 0).is_empty());
    assert_eq!(windows(MIB - 2, 4), vec![(MIB - 2, 2), (MIB, 2)]);
    assert_eq!(windows(0, 2 * MIB), vec![(0, MIB), (MIB, MIB)]);
    assert_eq!(
        windows(MIB + 7, 2 * MIB),
        vec![(MIB + 7, MIB - 7), (2 * MIB, MIB), (3 * MIB, 7)]
    );
}

/// Plaintext served by range like the Telegram store, recording every read and the peak of concurrent reads.
struct FakeRemote {
    data: Vec<u8>,
    delay: Duration,
    fail_at: Option<i64>,
    active: AtomicUsize,
    peak: AtomicUsize,
    reads: Mutex<Vec<(i64, i64)>>,
}

impl FakeRemote {
    fn new(data: Vec<u8>, delay: Duration, fail_at: Option<i64>) -> Arc<Self> {
        Arc::new(Self {
            data,
            delay,
            fail_at,
            active: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            reads: Mutex::new(Vec::new()),
        })
    }

    fn reads(&self) -> Vec<(i64, i64)> {
        self.reads.lock().unwrap().clone()
    }
}

fn unsupported() -> DomainError {
    DomainError::simple("unsupported", "not used by these tests")
}

#[async_trait]
impl BlobStorePort for FakeRemote {
    async fn probe(&self) -> Result<bool, DomainError> {
        Ok(true)
    }

    async fn store(
        &self,
        _source_ref: &str,
        _asset_id: Option<&str>,
        _kind: BlobKind,
        _metadata: &AssetMetadata,
        _options: StoreOptions,
    ) -> Result<BlobRef, DomainError> {
        Err(unsupported())
    }

    async fn get(&self, _blob_id: &str) -> Result<Option<BlobRef>, DomainError> {
        Ok(None)
    }

    async fn download(&self, _blob_ref: &BlobRef, _destination_path: &Path) -> Result<PathBuf, DomainError> {
        Err(unsupported())
    }

    async fn delete(&self, _blob_id: &str) -> Result<(), DomainError> {
        Err(unsupported())
    }
}

#[async_trait]
impl RemoteBlobStorePort for FakeRemote {
    async fn store_many(&self, _uploads: &[RemoteBlobUpload]) -> Result<Vec<BlobRef>, DomainError> {
        Err(unsupported())
    }

    async fn delete_ref(&self, _blob_ref: &BlobRef) -> Result<(), DomainError> {
        Err(unsupported())
    }

    async fn read_range(&self, _blob_ref: &BlobRef, start: i64, length: i64) -> Result<Vec<u8>, DomainError> {
        let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        self.reads.lock().unwrap().push((start, length));
        tokio::time::sleep(self.delay).await;
        self.active.fetch_sub(1, Ordering::SeqCst);
        if self.fail_at.is_some_and(|fail| start <= fail && fail < start + length) {
            return Err(DomainError::storage_unavailable("telegram"));
        }
        let end = (start + length).min(self.data.len() as i64);
        Ok(self.data[start as usize..end as usize].to_vec())
    }
}

struct NoAssets;

#[async_trait]
impl ContentAssetsPort for NoAssets {
    async fn get(&self, _asset_id: &str) -> Result<Option<Asset>, DomainError> {
        Ok(None)
    }
}

#[async_trait]
impl ContentBlobCatalogPort for NoAssets {
    async fn latest_for_asset(&self, _asset_id: &str, _kind: BlobKind) -> Result<Option<BlobRef>, DomainError> {
        Ok(None)
    }
}

impl LocalBlobFilesPort for NoAssets {
    fn resolve(&self, _blob_ref: &BlobRef) -> Result<PathBuf, DomainError> {
        Err(unsupported())
    }
}

/// A blob cache that holds nothing.
struct EmptyCache;

#[async_trait]
impl ContentCachePort for EmptyCache {
    async fn lookup(&self, _blob_id: &str) -> Result<Option<PathBuf>, DomainError> {
        Ok(None)
    }

    async fn touch(&self, _blob_id: &str) -> Result<(), DomainError> {
        Ok(())
    }

    async fn register(&self, _blob_id: &str, _path: &Path, _size_bytes: i64) -> Result<(), DomainError> {
        Ok(())
    }

    fn path_for(&self, blob_id: &str) -> PathBuf {
        std::env::temp_dir().join("bento-stream-tests").join(blob_id)
    }

    fn lease(&self, _blob_id: &str) -> ContentLease {
        Box::new(())
    }
}

fn service(remote: &Arc<FakeRemote>) -> Arc<AssetContentService> {
    let remote = remote.clone();
    let provider: RemoteStoreProvider = Arc::new(move || Some(remote.clone() as Arc<dyn RemoteBlobStorePort>));
    Arc::new(AssetContentService::new(
        Arc::new(NoAssets),
        Arc::new(NoAssets),
        Arc::new(EmptyCache),
        Arc::new(NoAssets),
        provider,
        AssetContentOptions::default(),
    ))
}

/// An original of `size` bytes with no local plaintext (`path: None`) unless `path` is given.
fn source(size: i64, path: Option<PathBuf>) -> Arc<ContentSource> {
    let now = chrono::Utc::now();
    let sha256 = "0".repeat(64);
    let metadata = AssetMetadata::new("clip.mp4", "video/mp4", size, sha256).unwrap();
    let asset = Asset::new(
        "asset_stream",
        AssetKind::Video,
        AssetMode::Photos,
        None,
        "clip.mp4",
        metadata,
        ProcessingState::BlobStored,
        false,
        now,
        now,
    )
    .unwrap();
    let blob_ref = BlobRef::new(
        "blob_stream",
        Some("asset_stream".to_string()),
        StorageBackend::Telegram,
        BlobKind::Original,
        "vault/blob_stream",
        size,
    )
    .unwrap();
    Arc::new(ContentSource {
        asset,
        blob_ref,
        size_bytes: size,
        path,
    })
}

fn bytes(size: i64) -> Vec<u8> {
    (0..size).map(|index| (index % 251) as u8).collect()
}

/// `GET` of the `[base, base + size)` window of `source`, with an optional inclusive `range` relative to it.
async fn get(
    content: Arc<AssetContentService>,
    source: Arc<ContentSource>,
    base: i64,
    size: i64,
    range: Option<(i64, i64)>,
) -> Response {
    let mut headers = HeaderMap::new();
    if let Some((start, end)) = range {
        headers.insert(
            header::RANGE,
            HeaderValue::from_str(&format!("bytes={start}-{end}")).unwrap(),
        );
    }
    _range_response(
        &Method::GET,
        &headers,
        content,
        source,
        base,
        size,
        "video/mp4",
        "clip.mp4",
    )
    .await
}

async fn body(response: Response) -> Result<Vec<u8>, axum::Error> {
    axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .map(|bytes| bytes.to_vec())
}

/// Every store read stays inside one chunk of the plaintext grid.
fn assert_on_grid(reads: &[(i64, i64)]) {
    for &(start, length) in reads {
        assert!(
            length > 0 && start % MIB + length <= MIB,
            "read {start}+{length} crosses a chunk"
        );
    }
}

#[tokio::test]
async fn remote_content_ranges_are_byte_exact_across_chunks() {
    let size = 3 * MIB + 123_457;
    let data = bytes(size);
    for (range, from, to) in [
        (None, 0, size - 1),
        (Some((0, 0)), 0, 0),
        (Some((MIB - 3, MIB + 2)), MIB - 3, MIB + 2),
        (Some((100, 3 * MIB + 5)), 100, 3 * MIB + 5),
        (Some((MIB, 2 * MIB - 1)), MIB, 2 * MIB - 1),
        (Some((2 * MIB + 9, size + 50)), 2 * MIB + 9, size - 1),
    ] {
        let remote = FakeRemote::new(data.clone(), Duration::from_millis(2), None);
        let response = get(service(&remote), source(size, None), 0, size, range).await;
        let expected_status = if range.is_some() {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        };
        assert_eq!(response.status(), expected_status, "{range:?}");
        let length = (to - from + 1).to_string();
        assert_eq!(
            response.headers().get(header::CONTENT_LENGTH).unwrap(),
            length.as_str(),
            "{range:?}"
        );
        let served = body(response).await.unwrap();
        assert!(served[..] == data[from as usize..=to as usize], "{range:?}");
        assert_on_grid(&remote.reads());
    }
}

#[tokio::test]
async fn remote_motion_windows_align_on_absolute_plaintext_positions() {
    let size = 3 * MIB + 500_000;
    let motion = 2 * MIB + 77;
    let base = size - motion; // not on a chunk boundary
    let data = bytes(size);
    for (range, from, to) in [
        (None, 0, motion - 1),
        (Some((10, MIB + 20)), 10, MIB + 20),
        (Some((motion - 5, motion - 1)), motion - 5, motion - 1),
    ] {
        let remote = FakeRemote::new(data.clone(), Duration::from_millis(2), None);
        let response = get(service(&remote), source(size, None), base, motion, range).await;
        assert!(response.status().is_success(), "{range:?}");
        let served = body(response).await.unwrap();
        assert!(
            served[..] == data[(base + from) as usize..=(base + to) as usize],
            "{range:?}"
        );
        let reads = remote.reads();
        assert_on_grid(&reads);
        let first_chunk = base / MIB * MIB;
        assert!(reads.iter().all(|&(start, _)| start >= first_chunk), "{reads:?}");
    }
}

#[tokio::test]
async fn remote_chunks_are_read_ahead_concurrently_and_in_order() {
    let size = 8 * MIB + 3;
    let data = bytes(size);
    let remote = FakeRemote::new(data.clone(), Duration::from_millis(40), None);
    let response = get(service(&remote), source(size, None), 0, size, Some((17, size - 1))).await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    let served = body(response).await.unwrap();
    assert!(served[..] == data[17..]);
    let peak = remote.peak.load(Ordering::SeqCst);
    assert!(peak > 1, "reads did not overlap (peak {peak})");
    assert!(
        peak <= super::STREAM_READ_AHEAD,
        "too many reads in flight (peak {peak})"
    );
}

#[tokio::test]
async fn a_failing_first_chunk_is_a_json_error_and_a_later_one_aborts_the_body() {
    let size = 4 * MIB;
    let data = bytes(size);

    let remote = FakeRemote::new(data.clone(), Duration::ZERO, Some(10));
    let response = get(service(&remote), source(size, None), 0, size, None).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let content_type = response.headers().get(header::CONTENT_TYPE).cloned();
    assert_eq!(content_type.unwrap(), "application/json");

    let remote = FakeRemote::new(data, Duration::ZERO, Some(2 * MIB + 1));
    let response = get(service(&remote), source(size, None), 0, size, None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let served = body(response).await;
    assert!(served.is_err(), "the body must fail, not end short and clean");
}

#[tokio::test]
async fn local_files_stream_byte_exact_without_the_remote_store() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("blob");
    let size = 2 * MIB + 999;
    let data = bytes(size);
    std::fs::write(&path, &data).unwrap();
    let remote = FakeRemote::new(Vec::new(), Duration::ZERO, None);
    let response = get(
        service(&remote),
        source(size, Some(path)),
        0,
        size,
        Some((MIB - 1, size - 1)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert!(body(response).await.unwrap()[..] == data[(MIB - 1) as usize..]);
    assert!(remote.reads().is_empty());
}

/// One video (`asset_stream`) whose only blob is a remote playback copy of `.0` bytes.
struct PlaybackCatalog(i64);

impl PlaybackCatalog {
    fn copy(&self) -> ContentSource {
        let mut source = Arc::unwrap_or_clone(source(self.0, None));
        source.blob_ref.id = "blob_playback".to_string();
        source.blob_ref.kind = BlobKind::Playback;
        source
    }
}

#[async_trait]
impl ContentAssetsPort for PlaybackCatalog {
    async fn get(&self, asset_id: &str) -> Result<Option<Asset>, DomainError> {
        Ok((asset_id == "asset_stream").then(|| self.copy().asset))
    }
}

#[async_trait]
impl ContentBlobCatalogPort for PlaybackCatalog {
    async fn latest_for_asset(&self, asset_id: &str, kind: BlobKind) -> Result<Option<BlobRef>, DomainError> {
        Ok((asset_id == "asset_stream" && kind == BlobKind::Playback).then(|| self.copy().blob_ref))
    }
}

#[tokio::test]
async fn remote_playback_copies_stream_by_ranges_even_when_small() {
    // Under FULL_FETCH_THRESHOLD_BYTES: an original this size would be downloaded whole on open.
    let size = 2 * MIB + 5;
    let data = bytes(size);
    let remote = FakeRemote::new(data.clone(), Duration::ZERO, None);
    let store = remote.clone();
    let provider: RemoteStoreProvider = Arc::new(move || Some(store.clone() as Arc<dyn RemoteBlobStorePort>));
    let catalog = Arc::new(PlaybackCatalog(size));
    let content = Arc::new(AssetContentService::new(
        catalog.clone(),
        catalog,
        Arc::new(EmptyCache),
        Arc::new(NoAssets),
        provider,
        AssetContentOptions::default(),
    ));

    // The fake store cannot download whole blobs: opening succeeds only because nothing is fetched.
    let source = content.open_playback("asset_stream").await.unwrap();
    assert_eq!(source.blob_ref.kind, BlobKind::Playback);
    assert!(source.path.is_none());
    let filename = playback_filename(&source.asset.filename);
    let mut headers = HeaderMap::new();
    headers.insert(header::RANGE, HeaderValue::from_static("bytes=1048573-1048578"));
    let response = _range_response(
        &Method::GET,
        &headers,
        content.clone(),
        Arc::new(source),
        0,
        size,
        PLAYBACK_MIME_TYPE,
        &filename,
    )
    .await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "video/mp4");
    assert_eq!(
        response.headers()[header::CONTENT_RANGE],
        format!("bytes {}-{}/{size}", MIB - 3, MIB + 2).as_str()
    );
    let disposition = response.headers()[header::CONTENT_DISPOSITION]
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        disposition.starts_with("inline; filename=\"clip.playback.mp4\""),
        "{disposition}"
    );
    assert!(body(response).await.unwrap()[..] == data[(MIB - 3) as usize..=(MIB + 2) as usize]);
    assert_on_grid(&remote.reads());

    let missing = content.open_playback("asset_other").await.unwrap_err();
    assert_eq!(missing.code, "asset_not_found");
    let unavailable = bento_application::content::playback_unavailable("asset_stream");
    assert_eq!(unavailable.code, PLAYBACK_UNAVAILABLE);
    assert_eq!(super::_status_code(&unavailable), StatusCode::NOT_FOUND);
}
