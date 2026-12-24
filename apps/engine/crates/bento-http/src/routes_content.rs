//! `GET /assets/{id}/content`: decrypted, range-capable streaming of an asset's original; `GET /assets/{id}/motion`:
//! the same for the video trailing a Motion Photo; `GET /assets/{id}/playback`: a video's playback copy
//! (`docs/architecture/video-playback-copies.md` §5). Also the storage-pipeline accessor (`pipeline`) and the error
//! mapping (`error_response`) that the backup, activity and Android routes share.
//!
//! Bodies are read on the plaintext `IO_CHUNK_BYTES` grid (so the content service can cache whole chunks). The first
//! read happens before the response is built, so its failure is still a JSON error; a remote original then keeps up
//! to `STREAM_READ_AHEAD` chunk reads in flight (one MTProto round trip each), a local file is read sequentially.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use futures::future::{BoxFuture, FutureExt};
use futures::stream::{self, BoxStream, StreamExt};

use bento_application::content::{AssetContentService, ContentSource, PLAYBACK_UNAVAILABLE};
use bento_domain::assets::MediaSubtype;
use bento_domain::errors::DomainError;
use bento_domain::file_io::IO_CHUNK_BYTES;
use bento_domain::playback::{PLAYBACK_MIME_TYPE, playback_filename};
use bento_infrastructure::storage_pipeline::{StoragePipelineComponents, get_storage_pipeline};

use crate::main_module::AppState;
use crate::routes_common::{error_json, quote};

pub const CONTENT_SECURITY_POLICY: &str =
    "default-src 'none'; img-src 'self'; media-src 'self'; style-src 'unsafe-inline'; sandbox";

/// Sent on every response that carries user file bytes, so a crafted file can never run as a page on the API origin.
pub const FILE_HARDENING_HEADERS: [(&str, &str); 2] = [
    ("Content-Security-Policy", CONTENT_SECURITY_POLICY),
    ("X-Content-Type-Options", "nosniff"),
];

pub fn apply_file_hardening_headers(headers: &mut HeaderMap) {
    for (name, value) in FILE_HARDENING_HEADERS {
        headers.insert(
            HeaderName::from_static(lowercase_static(name)),
            HeaderValue::from_static(value),
        );
    }
}

fn lowercase_static(name: &'static str) -> &'static str {
    match name {
        "Content-Security-Policy" => "content-security-policy",
        "X-Content-Type-Options" => "x-content-type-options",
        other => other,
    }
}

/// A malformed or unsatisfiable byte range (416).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("range not satisfiable: {0}")]
pub struct RangeNotSatisfiableError(pub String);

/// Inclusive `(start, end)` of a single `bytes=` range, or None to serve the whole file.
///
/// Other units and multi-range requests are ignored (full response). Malformed or unsatisfiable byte ranges
/// return `RangeNotSatisfiableError` (416).
pub fn parse_byte_range(header: Option<&str>, size: i64) -> Result<Option<(i64, i64)>, RangeNotSatisfiableError> {
    let Some(header) = header else {
        return Ok(None);
    };
    let text = header.trim();
    let (unit, spec) = text.split_once('=').unwrap_or((text, ""));
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return Ok(None);
    }
    let spec = spec.trim();
    if spec.contains(',') {
        return Ok(None);
    }
    let unsatisfiable = || RangeNotSatisfiableError(spec.to_string());
    let Some((first, last)) = spec.split_once('-') else {
        return Err(unsatisfiable());
    };
    let (first, last) = (first.trim(), last.trim());
    let is_digits = |value: &str| !value.is_empty() && value.chars().all(|c| c.is_ascii_digit());
    if (!first.is_empty() && !is_digits(first)) || (!last.is_empty() && !is_digits(last)) {
        return Err(unsatisfiable());
    }
    if first.is_empty() && last.is_empty() {
        return Err(unsatisfiable());
    }
    if first.is_empty() {
        let suffix: i64 = last.parse().unwrap_or(i64::MAX);
        if suffix == 0 || size == 0 {
            return Err(unsatisfiable());
        }
        return Ok(Some(((size - suffix).max(0), size - 1)));
    }
    let start: i64 = first.parse().unwrap_or(i64::MAX);
    let end: i64 = if last.is_empty() {
        size - 1
    } else {
        last.parse().unwrap_or(i64::MAX)
    };
    if end < start || start >= size {
        return Err(unsatisfiable());
    }
    Ok(Some((start, end.min(size - 1))))
}

pub fn inline_disposition(filename: &str) -> String {
    let fallback: String = filename
        .chars()
        .map(|ch| {
            if (32..127).contains(&(ch as u32)) && !"\"\\;".contains(ch) {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let fallback = if fallback.is_empty() {
        "file".to_string()
    } else {
        fallback
    };
    format!("inline; filename=\"{fallback}\"; filename*=UTF-8''{}", quote(filename))
}

/// The storage pipeline of this app: the test/embedder override, else the process-wide one for the settings.
/// Fails (a `500` at the route) only when the storage backend cannot be built.
pub fn pipeline(state: &AppState) -> Result<Arc<StoragePipelineComponents>, DomainError> {
    if let Some(components) = state.cache.storage_pipeline.get() {
        return Ok(components.clone());
    }
    get_storage_pipeline(&state.settings)
}

/// Error model for content, backup, activity and Android routes.
pub fn error_response(headers: &HeaderMap, error: &DomainError) -> Response {
    error_json(_status_code(error), headers, error)
}

pub fn _status_code(error: &DomainError) -> StatusCode {
    let code = error.code.as_str();
    if (code.ends_with("_not_found") && code != "vault_not_found") || code == PLAYBACK_UNAVAILABLE {
        return StatusCode::NOT_FOUND;
    }
    match code {
        "settings_source_locked" | "settings_revision_conflict" | "duplicate_asset" | "space_not_ready" => {
            StatusCode::CONFLICT
        }
        "space_purge_not_allowed" => StatusCode::FORBIDDEN,
        "unsupported_media_type" => StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "storage_unavailable"
        | "vault_locked"
        | "vault_not_found"
        | "telegram_not_authorized"
        | "telegram_flood_wait" => StatusCode::SERVICE_UNAVAILABLE,
        "integrity_failed" => StatusCode::BAD_GATEWAY,
        _ => StatusCode::BAD_REQUEST,
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        // axum answers HEAD on GET routes (outside the schema).
        .route("/assets/{asset_id}/content", get(asset_content))
        .route("/assets/{asset_id}/motion", get(asset_motion_video))
        .route("/assets/{asset_id}/playback", get(asset_playback))
}

pub async fn asset_content(
    Path(asset_id): Path<String>,
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let content = match pipeline(&state) {
        Ok(components) => components.content.clone(),
        Err(error) => return error_response(&headers, &error),
    };
    let source = match content.open_original(&asset_id).await {
        Ok(source) => source,
        Err(error) => return error_response(&headers, &error),
    };
    let size = source.size_bytes;
    let media_type = source.asset.metadata.mime_type.clone();
    let filename = source.asset.filename.clone();
    _range_response(
        &method,
        &headers,
        content,
        Arc::new(source),
        0,
        size,
        &media_type,
        &filename,
    )
    .await
}

/// The MP4 trailing a Motion Photo's original (its last `motion_video_bytes`), range-capable; 404 otherwise.
pub async fn asset_motion_video(
    Path(asset_id): Path<String>,
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let content = match pipeline(&state) {
        Ok(components) => components.content.clone(),
        Err(error) => return error_response(&headers, &error),
    };
    let source = match content.open_original(&asset_id).await {
        Ok(source) => source,
        Err(error) => return error_response(&headers, &error),
    };
    let metadata = &source.asset.metadata;
    let length = metadata.motion_video_bytes.unwrap_or(0);
    if metadata.media_subtype != Some(MediaSubtype::MotionPhoto) || length <= 0 || length > source.size_bytes {
        return error_response(&headers, &DomainError::asset_not_found(&asset_id));
    }
    let stem = source
        .asset
        .filename
        .rsplit_once('.')
        .map_or(source.asset.filename.as_str(), |(stem, _)| stem);
    let filename = if stem.is_empty() {
        "motion.mp4".to_string()
    } else {
        format!("{stem}.mp4")
    };
    let base = source.size_bytes - length;
    _range_response(
        &method,
        &headers,
        content,
        Arc::new(source),
        base,
        length,
        "video/mp4",
        &filename,
    )
    .await
}

/// A video's playback copy (720p H.264 MP4), range-capable like `/content`; 404 `playback_unavailable` without one.
/// A copy that is not on this device always streams by ranges, never fetched whole.
pub async fn asset_playback(
    Path(asset_id): Path<String>,
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let content = match pipeline(&state) {
        Ok(components) => components.content.clone(),
        Err(error) => return error_response(&headers, &error),
    };
    let source = match content.open_playback(&asset_id).await {
        Ok(source) => source,
        Err(error) => return error_response(&headers, &error),
    };
    let size = source.size_bytes;
    let filename = playback_filename(&source.asset.filename);
    _range_response(
        &method,
        &headers,
        content,
        Arc::new(source),
        0,
        size,
        PLAYBACK_MIME_TYPE,
        &filename,
    )
    .await
}

/// Serves `size` bytes of `source` starting at `base`, honouring a single `Range` relative to that window. Reads are
/// aligned on absolute plaintext positions (`base + offset`), see [`chunk_windows`].
#[allow(clippy::too_many_arguments)]
pub async fn _range_response(
    method: &Method,
    request_headers: &HeaderMap,
    content: Arc<AssetContentService>,
    source: Arc<ContentSource>,
    base: i64,
    size: i64,
    media_type: &str,
    filename: &str,
) -> Response {
    let range_header = request_headers.get(header::RANGE).and_then(|value| value.to_str().ok());
    let byte_range = match parse_byte_range(range_header, size) {
        Ok(range) => range,
        Err(_) => {
            let mut response = Response::new(Body::empty());
            *response.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            insert(
                response.headers_mut(),
                header::CONTENT_RANGE,
                &format!("bytes */{size}"),
            );
            insert(response.headers_mut(), header::ACCEPT_RANGES, "bytes");
            return response;
        }
    };
    let mut headers = HeaderMap::new();
    insert(&mut headers, header::ACCEPT_RANGES, "bytes");
    insert(&mut headers, header::CACHE_CONTROL, "private, no-store");
    insert(&mut headers, header::CONTENT_DISPOSITION, &inline_disposition(filename));
    apply_file_hardening_headers(&mut headers);
    let mut status = StatusCode::OK;
    let (mut start, mut end) = (0, size - 1);
    if let Some((range_start, range_end)) = byte_range {
        (start, end) = (range_start, range_end);
        status = StatusCode::PARTIAL_CONTENT;
        insert(
            &mut headers,
            header::CONTENT_RANGE,
            &format!("bytes {start}-{end}/{size}"),
        );
    }
    let length = (end - start + 1).max(0);
    insert(&mut headers, header::CONTENT_LENGTH, &length.to_string());
    insert(&mut headers, header::CONTENT_TYPE, &media_type_header(media_type));
    if method == Method::HEAD || length == 0 {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = status;
        *response.headers_mut() = headers;
        return response;
    }
    let mut windows = chunk_windows(base + start, length);
    let Some((first_position, first_wanted)) = windows.next() else {
        return error_response(request_headers, &DomainError::invalid("Empty content range"));
    };
    let first = match content.read_source_range(&source, first_position, first_wanted).await {
        Ok(first) => first,
        Err(error) => return error_response(request_headers, &error),
    };
    let body = Body::from_stream(_stream(content, source, (first, first_wanted), windows));
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

/// Plaintext reads of a remote original kept in flight ahead of the client, per response (memory bound:
/// `STREAM_READ_AHEAD * IO_CHUNK_BYTES`).
pub const STREAM_READ_AHEAD: usize = 4;

/// The `(position, length)` reads covering `[start, start + length)` on the plaintext chunk grid: the first one up
/// to the next `IO_CHUNK_BYTES` boundary, then whole chunks, the last one truncated at the end.
pub fn chunk_windows(start: i64, length: i64) -> impl Iterator<Item = (i64, i64)> + Send + 'static {
    let chunk = IO_CHUNK_BYTES as i64;
    let end = start.saturating_add(length.max(0));
    let mut position = start.max(0);
    std::iter::from_fn(move || {
        if position >= end {
            return None;
        }
        let next = ((position / chunk + 1) * chunk).min(end);
        let window = (position, next - position);
        position = next;
        Some(window)
    })
}

/// The body: `first` (the bytes read for the first window and the length asked), then the remaining `windows`.
///
/// A remote source keeps up to [`STREAM_READ_AHEAD`] reads in flight, each in its own task so it completes (and
/// frees its MTProto slot) even while the client is not reading; chunks are still sent in order. A local file is
/// read one chunk at a time as the client consumes. The body ends after an empty or short read, and fails at the
/// first error; dropping it (client gone) aborts the reads in flight.
pub fn _stream(
    content: Arc<AssetContentService>,
    source: Arc<ContentSource>,
    first: (Vec<u8>, i64),
    windows: impl Iterator<Item = (i64, i64)> + Send + 'static,
) -> impl futures::Stream<Item = Result<Vec<u8>, std::io::Error>> + Send + 'static {
    struct BodyState {
        first: Option<(Vec<u8>, i64)>,
        reads: BoxStream<'static, (Result<Vec<u8>, DomainError>, i64)>,
        done: bool,
    }
    let remote = source.path.is_none();
    let depth = if remote { STREAM_READ_AHEAD } else { 1 };
    let reads = stream::iter(windows)
        .map(move |(position, wanted)| read_window(content.clone(), source.clone(), position, wanted, remote))
        .buffered(depth)
        .boxed();
    let state = BodyState {
        first: Some(first),
        reads,
        done: false,
    };
    stream::unfold(state, |mut state| async move {
        if state.done {
            return None;
        }
        let (result, wanted) = match state.first.take() {
            Some((chunk, wanted)) => (Ok(chunk), wanted),
            None => match state.reads.next().await {
                Some(read) => read,
                None => return None,
            },
        };
        match result {
            Ok(chunk) if chunk.is_empty() => None,
            Ok(chunk) => {
                state.done = (chunk.len() as i64) < wanted;
                Some((Ok(chunk), state))
            }
            Err(error) => {
                // Headers are gone: abort the body so the client sees a truncated transfer, not bad bytes.
                tracing::warn!(code = %error.code, "content stream aborted");
                state.done = true;
                Some((Err(std::io::Error::other(error.code.clone())), state))
            }
        }
    })
}

/// One window read; spawned for remote sources (aborted when the returned future is dropped).
fn read_window(
    content: Arc<AssetContentService>,
    source: Arc<ContentSource>,
    position: i64,
    wanted: i64,
    spawn: bool,
) -> BoxFuture<'static, (Result<Vec<u8>, DomainError>, i64)> {
    let read = async move { content.read_source_range(&source, position, wanted).await };
    if !spawn {
        return async move { (read.await, wanted) }.boxed();
    }
    let task = AbortOnDrop(tokio::spawn(read));
    async move {
        let result = task
            .await
            .unwrap_or_else(|_| Err(DomainError::simple("content_io_error", "Content could not be read")));
        (result, wanted)
    }
    .boxed()
}

/// A spawned task that is aborted when its handle is dropped.
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl<T> Future for AbortOnDrop<T> {
    type Output = Result<T, tokio::task::JoinError>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.get_mut().0).poll(context)
    }
}

/// Starlette appends `; charset=utf-8` to `text/*` media types.
pub fn media_type_header(media_type: &str) -> String {
    if media_type.starts_with("text/") && !media_type.contains("charset") {
        format!("{media_type}; charset=utf-8")
    } else {
        media_type.to_string()
    }
}

fn insert(headers: &mut HeaderMap, name: HeaderName, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.insert(name, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(header: &str, size: i64) -> Result<Option<(i64, i64)>, RangeNotSatisfiableError> {
        parse_byte_range(Some(header), size)
    }

    #[test]
    fn byte_ranges_follow_the_range_rules() {
        assert_eq!(parse_byte_range(None, 16), Ok(None));
        assert_eq!(range("bytes=2-5", 16), Ok(Some((2, 5))));
        assert_eq!(range("bytes=-3", 16), Ok(Some((13, 15))));
        assert_eq!(range("bytes=10-", 16), Ok(Some((10, 15))));
        assert_eq!(range("bytes=15-99", 16), Ok(Some((15, 15))));
        assert_eq!(range("bytes=-99", 16), Ok(Some((0, 15))));
        assert_eq!(range("bytes=0-1,4-5", 16), Ok(None));
        assert_eq!(range("items=0-1", 16), Ok(None));
        assert_eq!(range(" BYTES = 1-2 ", 16), Ok(Some((1, 2))));
        for invalid in [
            "bytes=16-",
            "bytes=9-3",
            "bytes=x-1",
            "bytes=-0",
            "bytes=-",
            "bytes=5",
            "bytes=+1-2",
        ] {
            assert!(range(invalid, 16).is_err(), "{invalid}");
        }
        assert!(range("bytes=-1", 0).is_err());
    }

    #[test]
    fn inline_disposition_has_an_ascii_fallback_and_utf8_name() {
        assert_eq!(
            inline_disposition("nota.txt"),
            "inline; filename=\"nota.txt\"; filename*=UTF-8''nota.txt"
        );
        assert_eq!(
            inline_disposition("año \"x\";.pdf"),
            "inline; filename=\"a_o _x__.pdf\"; filename*=UTF-8''a%C3%B1o%20%22x%22%3B.pdf"
        );
        assert_eq!(inline_disposition(""), "inline; filename=\"file\"; filename*=UTF-8''");
    }

    #[test]
    fn status_codes() {
        let error = |code: &str| DomainError::new(code, "m", serde_json::Map::new());
        assert_eq!(_status_code(&error("asset_not_found")), StatusCode::NOT_FOUND);
        assert_eq!(_status_code(&error("backup_source_not_found")), StatusCode::NOT_FOUND);
        assert_eq!(_status_code(&error("vault_not_found")), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(_status_code(&error("duplicate_asset")), StatusCode::CONFLICT);
        assert_eq!(_status_code(&error("integrity_failed")), StatusCode::BAD_GATEWAY);
        assert_eq!(
            _status_code(&error("unsupported_media_type")),
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
        assert_eq!(_status_code(&error("backup_source_invalid")), StatusCode::BAD_REQUEST);
        assert_eq!(_status_code(&error("playback_unavailable")), StatusCode::NOT_FOUND);
    }

    #[test]
    fn text_media_types_get_a_charset() {
        assert_eq!(media_type_header("text/plain"), "text/plain; charset=utf-8");
        assert_eq!(media_type_header("video/mp4"), "video/mp4");
    }
}

#[cfg(test)]
#[path = "routes_content_range_tests.rs"]
mod range_tests;
