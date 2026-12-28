//! Assets: upload, detail, download, thumbnails and previews, offline pinning, local storage usage and deletion.

use std::io::SeekFrom;
use std::path::{Path as FsPath, PathBuf};
use std::str::FromStr;
use std::time::UNIX_EPOCH;

use axum::Router;
use axum::body::Body;
use axum::extract::{FromRequest, Multipart, Path, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post, put};
use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;

use bento_application::ingestion::UploadedAssetFile;
use bento_domain::asset_sources::{AssetSource, AssetSourceKind};
use bento_domain::assets::AssetMode;
use bento_domain::errors::DomainError;
use bento_domain::photo_layout::Placement;
use bento_domain::playback::PLAYBACK_MIME_TYPE;
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};

use crate::main_module::AppState;
use crate::routes_common::{
    _apply_local_state, _asset_dependencies, _asset_response, _attributed, _data_dir, _domain_error_response,
    _photo_details, AssetResponse, QueryParams, ValidJson, Validate, ValidationIssue, check_opt_str_len, check_str_len,
    json_response, ok_json, request_validation_response,
};
use crate::routes_content::{
    apply_file_hardening_headers, media_type_header, parse_byte_range, pipeline as storage_pipeline,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OfflinePinResponse {
    pub asset_id: String,
    pub pinned: bool,
    pub downloading: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocalStorageResponse {
    pub cache_bytes: i64,
    pub cache_files: i64,
    pub pinned_bytes: i64,
    pub pinned_count: i64,
    pub cache_limit_bytes: i64,
    pub thumbs_bytes: i64,
}

pub const THUMBNAIL_SIZES: [i64; 3] = [256, 512, 1024];
pub const DEFAULT_THUMBNAIL_SIZE: i64 = 256;
const UPLOAD_CHUNK_BYTES: usize = 1024 * 1024;
const IMMUTABLE_CACHE_CONTROL: &str = "private, max-age=31536000, immutable";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/assets/upload", post(upload_asset))
        .route("/assets/upload-local", post(upload_local_asset))
        .route("/photos/{asset_id}/edited-copy", post(upload_edited_copy))
        .route("/assets/{asset_id}", get(asset_detail).delete(delete_asset))
        .route("/assets/{asset_id}/download", get(download_asset))
        .route("/assets/{asset_id}/thumbnail", get(asset_thumbnail))
        .route(
            "/assets/{asset_id}/offline",
            put(pin_asset_offline).delete(unpin_asset_offline),
        )
        .route("/storage/local", get(local_storage))
        .route("/assets/{asset_id}/preview", get(asset_preview))
}

// Upload ----------------------------------------------------------------------------------------------------

/// The multipart form of an upload: text fields plus the `file` part, already spooled to `temp_path`.
#[derive(Debug, Default)]
struct UploadForm {
    fields: Map<String, Value>,
    file: Option<SpooledFile>,
}

#[derive(Debug)]
struct SpooledFile {
    temp_path: PathBuf,
    filename: Option<String>,
    content_type: Option<String>,
}

impl Drop for SpooledFile {
    fn drop(&mut self) {
        // Remove the temporary file whatever happened (a missing file is fine).
        let _ = std::fs::remove_file(&self.temp_path);
    }
}

enum FormError {
    Parse,
    Domain(DomainError),
}

/// Multipart `file`, optional `folder_id`, `space_id` (the folder's space, else `personal`), `mode`,
/// `file_mtime_ms` (epoch ms of the picked file) and `source_kind` (`upload` | `share`). A live duplicate is
/// returned as is (`X-Bento-Duplicate: true`).
pub async fn upload_asset(State(state): State<AppState>, request: Request) -> Response {
    let headers = request.headers().clone();
    let upload_dir = _data_dir(&state.settings).join("cache").join("uploads");
    let form = match read_upload_form(request, &state, &upload_dir).await {
        Ok(form) => form,
        Err(FormError::Parse) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                &json!({"detail": "There was an error parsing the body"}),
            );
        }
        Err(FormError::Domain(error)) => return _domain_error_response(&headers, &error),
    };
    match upload(&state, form).await {
        Ok((response, duplicate)) => {
            let mut response = ok_json(&response);
            response.headers_mut().insert(
                HeaderName::from_static("x-bento-duplicate"),
                HeaderValue::from_static(if duplicate { "true" } else { "false" }),
            );
            response
        }
        Err(error) => _domain_error_response(&headers, &error),
    }
}

/// A file on this computer, read in place by the engine (never moved or changed). The desktop app sends these
/// for dropped files the web view can't read, such as Windows paths over 260 characters.
#[derive(Debug, Clone, Deserialize)]
pub struct LocalUploadRequest {
    pub path: String,
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default)]
    pub space_id: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
}

impl Validate for LocalUploadRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        check_str_len(issues, "path", &self.path, Some(1), Some(32_767));
        check_opt_str_len(issues, "folder_id", self.folder_id.as_deref(), None, Some(64));
        check_opt_str_len(issues, "space_id", self.space_id.as_deref(), None, Some(64));
        check_opt_str_len(issues, "mode", self.mode.as_deref(), None, Some(16));
    }
}

/// `{path, folder_id?, space_id?, mode?}`: uploads a local file by its absolute path, like `/assets/upload`.
pub async fn upload_local_asset(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<LocalUploadRequest>,
) -> Response {
    match upload_local(&state, body).await {
        Ok((response, duplicate)) => {
            let mut response = ok_json(&response);
            response.headers_mut().insert(
                HeaderName::from_static("x-bento-duplicate"),
                HeaderValue::from_static(if duplicate { "true" } else { "false" }),
            );
            response
        }
        Err(error) => _domain_error_response(&headers, &error),
    }
}

fn invalid_local_path(reason: &str) -> DomainError {
    let mut details = Map::new();
    details.insert("reason".into(), Value::from(reason));
    DomainError::validation_failed("Local file cannot be uploaded", details)
}

/// Checks a local path and returns it canonical (on Windows `\\?\`-prefixed, so long paths open) with its
/// file name and mtime. Bento's own data directory is refused.
async fn local_upload_file(
    raw_path: &str,
    data_dir: &FsPath,
) -> Result<(PathBuf, String, Option<DateTime<Utc>>), DomainError> {
    let requested = PathBuf::from(raw_path);
    if raw_path.contains('\0') || !requested.is_absolute() {
        return Err(invalid_local_path("not_absolute"));
    }
    let data_dir = data_dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let path = std::fs::canonicalize(&requested).map_err(|_| invalid_local_path("not_found"))?;
        let metadata = std::fs::metadata(&path).map_err(|_| invalid_local_path("not_found"))?;
        if !metadata.is_file() {
            return Err(invalid_local_path("not_a_file"));
        }
        let data_dir = std::fs::canonicalize(&data_dir).unwrap_or(data_dir);
        if path.starts_with(&data_dir) {
            return Err(invalid_local_path("inside_data_dir"));
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .ok_or_else(|| invalid_local_path("not_a_file"))?;
        let mtime = metadata.modified().ok().map(DateTime::<Utc>::from);
        Ok((path, name, mtime))
    })
    .await
    .map_err(|_| invalid_local_path("not_found"))?
}

async fn upload_local(state: &AppState, body: LocalUploadRequest) -> Result<(AssetResponse, bool), DomainError> {
    let (path, filename, file_mtime) = local_upload_file(&body.path, &_data_dir(&state.settings)).await?;
    let folder_id = _optional_form_value(body.folder_id.as_deref());
    let space_id = _optional_form_value(body.space_id.as_deref());
    let mode = _optional_asset_mode(body.mode.as_deref())?;
    let source = _upload_source(state, None)?;
    let placement = folder_id.as_ref().map(|_| Placement::Manual);
    // Ingestion copies from `source_path` (as folder backups do); the person's file is left untouched.
    let result = _asset_dependencies(state)?
        .ingestion
        .upload_file(UploadedAssetFile {
            folder_id,
            mode,
            file_mtime,
            source,
            placement,
            space_id,
            ..UploadedAssetFile::new(path, filename)
        })
        .await?;
    let response = _apply_local_state(state, _asset_response(&result.asset, result.duplicate)).await?;
    Ok((response, result.duplicate))
}

async fn read_upload_form(request: Request, state: &AppState, upload_dir: &FsPath) -> Result<UploadForm, FormError> {
    let mut form = UploadForm::default();
    // A body that is not multipart is an empty form (Starlette), which then lacks `file`.
    let Ok(mut multipart) = Multipart::from_request(request, state).await else {
        return Ok(form);
    };
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(_) => return Err(FormError::Parse),
        };
        let name = field.name().unwrap_or_default().to_string();
        if field.file_name().is_some() {
            if name != "file" || form.file.is_some() {
                // Other file parts are ignored (drained), like Starlette keeps but never reads them.
                let mut field = field;
                while let Ok(Some(_)) = field.chunk().await {}
                continue;
            }
            let filename = field.file_name().map(str::to_string);
            let content_type = field.content_type().map(str::to_string);
            let temp_path = _new_upload_path(upload_dir).await.map_err(FormError::Domain)?;
            let spooled = SpooledFile {
                temp_path,
                filename,
                content_type,
            };
            let mut handle = tokio::fs::File::create(&spooled.temp_path)
                .await
                .map_err(|error| FormError::Domain(io_error("upload_spool_failed", &error)))?;
            let mut field = field;
            loop {
                match field.chunk().await {
                    Ok(Some(chunk)) => handle
                        .write_all(&chunk)
                        .await
                        .map_err(|error| FormError::Domain(io_error("upload_spool_failed", &error)))?,
                    Ok(None) => break,
                    Err(_) => return Err(FormError::Parse),
                }
            }
            handle
                .flush()
                .await
                .map_err(|error| FormError::Domain(io_error("upload_spool_failed", &error)))?;
            form.file = Some(spooled);
        } else {
            let text = field.text().await.map_err(|_| FormError::Parse)?;
            form.fields.insert(name, Value::String(text));
        }
    }
    Ok(form)
}

async fn upload(state: &AppState, form: UploadForm) -> Result<(AssetResponse, bool), DomainError> {
    let Some(file) = form.file.as_ref() else {
        return Err(DomainError::validation_failed(
            "Multipart field 'file' is required",
            Map::new(),
        ));
    };
    let field = |name: &str| form.fields.get(name).and_then(Value::as_str);
    let folder_id = _optional_form_value(field("folder_id"));
    let space_id = _optional_form_value(field("space_id"));
    let mode = _optional_asset_mode(field("mode"))?;
    let file_mtime = _optional_epoch_ms(field("file_mtime_ms"))?;
    let source = _upload_source(state, field("source_kind"))?;
    let placement = folder_id.as_ref().map(|_| Placement::Manual);
    let result = _asset_dependencies(state)?
        .ingestion
        .upload_file(UploadedAssetFile {
            declared_mime_type: file.content_type.clone(),
            folder_id,
            mode,
            file_mtime,
            source,
            // A folder chosen by the person is MANUAL; without one the layout rule decides (photo mode: AUTO).
            placement,
            space_id,
            ..UploadedAssetFile::new(
                file.temp_path.clone(),
                file.filename
                    .clone()
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| "upload".into()),
            )
        })
        .await?;
    let response = _apply_local_state(state, _asset_response(&result.asset, result.duplicate)).await?;
    Ok((response, result.duplicate))
}

/// The photo editor's output (`docs/design/photo-editor.md`): multipart `file` (PNG, JPEG or WebP) saved as a new
/// photo next to `asset_id`, in its space and folder (a MANUAL original keeps the copy in its folder) and with its
/// capture time. The original is never changed. Returns the copy.
pub async fn upload_edited_copy(
    State(state): State<AppState>,
    Path(asset_id): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let upload_dir = _data_dir(&state.settings).join("cache").join("uploads");
    let form = match read_upload_form(request, &state, &upload_dir).await {
        Ok(form) => form,
        Err(FormError::Parse) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                &json!({"detail": "There was an error parsing the body"}),
            );
        }
        Err(FormError::Domain(error)) => return _domain_error_response(&headers, &error),
    };
    match edited_copy(&state, &asset_id, form).await {
        Ok(response) => ok_json(&response),
        Err(error) => _domain_error_response(&headers, &error),
    }
}

async fn edited_copy(state: &AppState, original_id: &str, form: UploadForm) -> Result<AssetResponse, DomainError> {
    let Some(file) = form.file.as_ref() else {
        return Err(DomainError::validation_failed(
            "Multipart field 'file' is required",
            Map::new(),
        ));
    };
    let product = crate::routes_common::_product_dependencies(state);
    let original = bento_ports::repositories::AssetRepositoryPort::get(product.assets.as_ref(), original_id)
        .await?
        .filter(|asset| !asset.is_deleted())
        .ok_or_else(|| DomainError::asset_not_found(original_id))?;
    if original.kind != bento_domain::assets::AssetKind::Image {
        return Err(not_an_image("original"));
    }
    if _sniff_image_media_type(&file.temp_path, "").await.is_empty() {
        return Err(not_an_image("file"));
    }
    let manual = original.placement == Placement::Manual;
    let uploaded = _asset_dependencies(state)?
        .ingestion
        .upload_file(UploadedAssetFile {
            declared_mime_type: file.content_type.clone(),
            folder_id: if manual { original.folder_id.clone() } else { None },
            mode: Some(original.mode),
            source: _upload_source(state, None)?,
            placement: Some(original.placement),
            space_id: Some(original.space_id.clone()),
            ..UploadedAssetFile::new(
                file.temp_path.clone(),
                file.filename
                    .clone()
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| "edited.png".into()),
            )
        })
        .await?;
    let copy = product
        .photos
        .adopt_edited_copy(&original.id, &uploaded.asset.id)
        .await?;
    _apply_local_state(state, _asset_response(&copy, uploaded.duplicate)).await
}

fn not_an_image(field: &str) -> DomainError {
    let mut details = Map::new();
    details.insert("field".into(), Value::from(field));
    DomainError::validation_failed("Only photos can be edited", details)
}

/// A fresh `upload-*.tmp` in `upload_dir`.
pub async fn _new_upload_path(upload_dir: &FsPath) -> Result<PathBuf, DomainError> {
    tokio::fs::create_dir_all(upload_dir)
        .await
        .map_err(|error| io_error("upload_spool_failed", &error))?;
    Ok(upload_dir.join(format!("upload-{}.tmp", uuid::Uuid::new_v4().simple())))
}

fn io_error(code: &str, error: &std::io::Error) -> DomainError {
    tracing::warn!("upload spool failed: {}", error.kind());
    DomainError::new(code, "The upload could not be stored", Map::new())
}

// Detail, download, thumbnails, previews ----------------------------------------------------------------------

pub async fn asset_detail(Path(asset_id): Path<String>, State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async {
        let asset = _asset_dependencies(&state)?.files.get_asset(&asset_id).await?;
        _apply_local_state(&state, _asset_response(&asset, false)).await
    }
    .await;
    match result {
        Ok(response) => ok_json(&response),
        Err(error) => _domain_error_response(&headers, &error),
    }
}

pub async fn download_asset(
    Path(asset_id): Path<String>,
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let asset_file = _asset_dependencies(&state)?.files.original_file(&asset_id).await?;
        _file_response(
            &state,
            &method,
            &headers,
            &asset_file.blob_ref,
            &asset_file.asset.metadata.mime_type,
            Some(&asset_file.asset.filename),
        )
        .await
    }
    .await;
    result.unwrap_or_else(|error| _domain_error_response(&headers, &error))
}

/// Also serves thumbnails of trashed assets (the trash lists them).
///
/// `size` (256, 512, 1024; defaults to 256): serves from an encrypted `.tpack` bundle when available for 256 px,
/// otherwise the nearest resolvable thumbnail not smaller than requested (else the largest), with an `ETag` and
/// an immutable cache lifetime.
pub async fn asset_thumbnail(
    Path(asset_id): Path<String>,
    State(state): State<AppState>,
    query: QueryParams,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let size = match query.integer("size") {
        Ok(size) => size,
        Err(issue) => return request_validation_response(&[issue]),
    };
    let result = async {
        let effective_size = size.unwrap_or(DEFAULT_THUMBNAIL_SIZE);
        if !THUMBNAIL_SIZES.contains(&effective_size) {
            let mut details = Map::new();
            details.insert("size".into(), Value::from(effective_size));
            details.insert("allowed".into(), json!(THUMBNAIL_SIZES));
            return Err(DomainError::validation_failed("Unsupported thumbnail size", details));
        }
        let if_none_match: Vec<String> = headers
            .get(header::IF_NONE_MATCH)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .split(',')
            .map(|value| value.trim().to_string())
            .collect();
        if effective_size == DEFAULT_THUMBNAIL_SIZE
            && let Some(packed) = storage_pipeline(&state)?.pack_reader.read_thumbnail(&asset_id).await?
        {
            let etag = format!("\"{}\"", packed.etag);
            if if_none_match.contains(&etag) {
                return Ok(not_modified(&etag));
            }
            let mut response = Response::new(Body::from(packed.data));
            set(
                response.headers_mut(),
                header::CONTENT_TYPE,
                &media_type_header(&packed.mime_type),
            );
            set(response.headers_mut(), header::ETAG, &etag);
            set(response.headers_mut(), header::CACHE_CONTROL, IMMUTABLE_CACHE_CONTROL);
            apply_file_hardening_headers(response.headers_mut());
            return Ok(response);
        }
        let mut blob_ref = _photo_details(&state)?.thumbnail_for_size(&asset_id, effective_size)?;
        if blob_ref.is_none() {
            blob_ref = storage_pipeline(&state)?
                .blob_refs
                .latest_for_asset(&asset_id, BlobKind::Thumbnail)
                .await?;
        }
        let Some(blob_ref) = blob_ref else {
            return Err(DomainError::asset_not_found(&asset_id));
        };
        // A blob is of its asset's space.
        state.services.space_access.require_mounted(&blob_ref.space_id).await?;
        let etag = format!("\"{}\"", blob_ref.id);
        if if_none_match.contains(&etag) {
            return Ok(not_modified(&etag));
        }
        let mut response =
            _file_response(&state, &method, &headers, &blob_ref, &_blob_media_type(&blob_ref), None).await?;
        set(response.headers_mut(), header::ETAG, &etag);
        set(response.headers_mut(), header::CACHE_CONTROL, IMMUTABLE_CACHE_CONTROL);
        Ok(response)
    }
    .await;
    result.unwrap_or_else(|error| _domain_error_response(&headers, &error))
}

fn not_modified(etag: &str) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::NOT_MODIFIED;
    set(response.headers_mut(), header::ETAG, etag);
    set(response.headers_mut(), header::CACHE_CONTROL, IMMUTABLE_CACHE_CONTROL);
    response
}

/// "Disponible sin conexión": keep the original on this device, excluded from cache eviction.
pub async fn pin_asset_offline(
    Path(asset_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let components = storage_pipeline(&state)?;
        let asset_file = _asset_dependencies(&state)?.files.original_file(&asset_id).await?;
        let blob_ref = asset_file.blob_ref;
        if blob_ref.backend == StorageBackend::Local {
            // Never uploaded: already local, never evicted.
            return Ok(OfflinePinResponse {
                asset_id: asset_id.clone(),
                pinned: true,
                downloading: false,
            });
        }
        if components.cache.set_pinned(&blob_ref.id, true).await? {
            return Ok(OfflinePinResponse {
                asset_id: asset_id.clone(),
                pinned: true,
                downloading: false,
            });
        }
        _start_pinned_download(&state, blob_ref);
        Ok(OfflinePinResponse {
            asset_id: asset_id.clone(),
            pinned: false,
            downloading: true,
        })
    }
    .await;
    match result {
        Ok(response) => json_response(StatusCode::ACCEPTED, &response),
        Err(error) => _domain_error_response(&headers, &error),
    }
}

pub async fn unpin_asset_offline(
    Path(asset_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let asset_file = _asset_dependencies(&state)?.files.original_file(&asset_id).await?;
        storage_pipeline(&state)?
            .cache
            .set_pinned(&asset_file.blob_ref.id, false)
            .await?;
        Ok::<_, DomainError>(OfflinePinResponse {
            asset_id: asset_id.clone(),
            pinned: false,
            downloading: false,
        })
    }
    .await;
    match result {
        Ok(response) => ok_json(&response),
        Err(error) => _domain_error_response(&headers, &error),
    }
}

pub async fn local_storage(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async {
        let components = storage_pipeline(&state)?;
        let cached = components.cache.evictable_usage().await?;
        let pinned = components.cache.pinned_usage().await?;
        Ok::<_, DomainError>(LocalStorageResponse {
            cache_bytes: cached.bytes,
            cache_files: cached.files,
            pinned_bytes: pinned.bytes,
            pinned_count: pinned.files,
            cache_limit_bytes: components.cache_max_bytes,
            thumbs_bytes: _photo_details(&state)?.thumbnail_bytes()?,
        })
    }
    .await;
    match result {
        Ok(response) => ok_json(&response),
        Err(error) => _domain_error_response(&headers, &error),
    }
}

pub async fn asset_preview(
    Path(asset_id): Path<String>,
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let asset_file = _asset_dependencies(&state)?.files.preview_file(&asset_id).await?;
        let media_type = _blob_media_type(&asset_file.blob_ref);
        _file_response(&state, &method, &headers, &asset_file.blob_ref, &media_type, None).await
    }
    .await;
    result.unwrap_or_else(|error| _domain_error_response(&headers, &error))
}

pub async fn delete_asset(Path(asset_id): Path<String>, State(state): State<AppState>, headers: HeaderMap) -> Response {
    let dependencies = match _asset_dependencies(&state) {
        Ok(dependencies) => dependencies,
        Err(error) => return _domain_error_response(&headers, &error),
    };
    let result = async {
        let asset = dependencies.files.delete_asset(&asset_id).await?;
        _attributed(&state, _asset_response(&asset, false)).await
    }
    .await;
    match result {
        Ok(response) => ok_json(&response),
        Err(error) => _domain_error_response(&headers, &error),
    }
}

/// Fetch the original into the cache in the background, then pin it (202 semantics).
pub fn _start_pinned_download(state: &AppState, blob_ref: BlobRef) {
    let Ok(components) = storage_pipeline(state) else {
        return;
    };
    tokio::spawn(async move {
        // The next PUT retries; nothing to report to a finished request.
        if components.content.blob_path(&blob_ref).await.is_ok() {
            let _ = components.cache.set_pinned(&blob_ref.id, true).await;
        }
    });
}

// File responses (Starlette `FileResponse`) -------------------------------------------------------------------

/// Serve a blob from a local copy; remote-only blobs are downloaded into the cache first.
pub async fn _file_response(
    state: &AppState,
    method: &Method,
    request_headers: &HeaderMap,
    blob_ref: &BlobRef,
    media_type: &str,
    filename: Option<&str>,
) -> Result<Response, DomainError> {
    let path = storage_pipeline(state)?.content.blob_path(blob_ref).await?;
    let is_derivative = matches!(blob_ref.kind, BlobKind::Thumbnail | BlobKind::Preview);
    let resolved_media_type = if is_derivative {
        _sniff_image_media_type(&path, media_type).await
    } else {
        media_type.to_string()
    };
    let mut response = file_response(&path, method, request_headers, &resolved_media_type, filename).await?;
    apply_file_hardening_headers(response.headers_mut());
    set(
        response.headers_mut(),
        header::CACHE_CONTROL,
        if is_derivative {
            "private, max-age=3600"
        } else {
            "no-store"
        },
    );
    Ok(response)
}

/// Starlette `FileResponse(path, media_type=…, filename=…)`: `attachment` disposition, `ETag`/`Last-Modified`
/// from the file's stat, `Accept-Ranges`, and a single `Range` (multi-range requests get the whole file).
pub async fn file_response(
    path: &FsPath,
    method: &Method,
    request_headers: &HeaderMap,
    media_type: &str,
    filename: Option<&str>,
) -> Result<Response, DomainError> {
    let metadata = tokio::fs::metadata(path).await.map_err(|_| missing_file())?;
    if !metadata.is_file() {
        return Err(missing_file());
    }
    let size = metadata.len() as i64;
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok());
    let mut headers = HeaderMap::new();
    set(&mut headers, header::CONTENT_TYPE, &media_type_header(media_type));
    set(&mut headers, header::ACCEPT_RANGES, "bytes");
    if let Some(filename) = filename {
        let quoted = crate::routes_common::quote(filename);
        let disposition = if quoted != filename {
            format!("attachment; filename*=utf-8''{quoted}")
        } else {
            format!("attachment; filename=\"{filename}\"")
        };
        set(&mut headers, header::CONTENT_DISPOSITION, &disposition);
    }
    if let Some(modified) = modified {
        if let Some(moment) = Utc.timestamp_opt(modified.as_secs() as i64, 0).single() {
            set(
                &mut headers,
                header::LAST_MODIFIED,
                &moment.format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
            );
        }
        set(
            &mut headers,
            header::ETAG,
            &format!("\"{:x}-{:x}\"", modified.as_micros(), size),
        );
    }
    let range_header = request_headers.get(header::RANGE).and_then(|value| value.to_str().ok());
    let use_range = range_header.is_some() && (method == Method::GET || method == Method::HEAD);
    let range = if use_range {
        match parse_byte_range(range_header, size) {
            Ok(range) => range,
            Err(_) => {
                let mut response = Response::new(Body::empty());
                *response.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
                set(
                    response.headers_mut(),
                    header::CONTENT_RANGE,
                    &format!("bytes */{size}"),
                );
                return Ok(response);
            }
        }
    } else {
        None
    };
    let (status, start, length) = match range {
        Some((start, end)) => {
            set(
                &mut headers,
                header::CONTENT_RANGE,
                &format!("bytes {start}-{end}/{size}"),
            );
            (StatusCode::PARTIAL_CONTENT, start, end - start + 1)
        }
        None => (StatusCode::OK, 0, size),
    };
    set(&mut headers, header::CONTENT_LENGTH, &length.to_string());
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        let mut file = tokio::fs::File::open(path).await.map_err(|_| missing_file())?;
        if start > 0 {
            file.seek(SeekFrom::Start(start as u64))
                .await
                .map_err(|_| missing_file())?;
        }
        Body::from_stream(ReaderStream::with_capacity(file.take(length as u64), 64 * 1024))
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    Ok(response)
}

fn missing_file() -> DomainError {
    DomainError::storage_unavailable("local")
}

fn set(headers: &mut HeaderMap, name: HeaderName, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.insert(name, value);
    }
}

// Form values -----------------------------------------------------------------------------------------------

pub fn _optional_form_value(value: Option<&str>) -> Option<String> {
    let text = value?.trim();
    if text.is_empty() { None } else { Some(text.to_string()) }
}

pub fn _optional_epoch_ms(value: Option<&str>) -> Result<Option<DateTime<Utc>>, DomainError> {
    let Some(text) = _optional_form_value(value) else {
        return Ok(None);
    };
    let invalid = || {
        let mut details = Map::new();
        details.insert("file_mtime_ms".into(), Value::from(text.clone()));
        DomainError::validation_failed("Invalid file_mtime_ms", details)
    };
    let milliseconds: i64 = text.parse().map_err(|_| invalid())?;
    let moment = Utc.timestamp_millis_opt(milliseconds).single().ok_or_else(invalid)?;
    if milliseconds <= 0 {
        return Err(invalid());
    }
    Ok(Some(moment))
}

const UPLOAD_SOURCE_KINDS: [&str; 2] = ["share", "upload"];

/// "Añadido desde <este dispositivo>" for a manual upload or share; None before a vault exists (no device id).
/// `asset_id` is filled by the ingestion service once the asset exists.
pub fn _upload_source(state: &AppState, value: Option<&str>) -> Result<Option<AssetSource>, DomainError> {
    let text = _optional_form_value(value).unwrap_or_else(|| AssetSourceKind::Upload.as_str().to_string());
    let kind = match text.as_str() {
        "upload" => AssetSourceKind::Upload,
        "share" => AssetSourceKind::Share,
        _ => {
            let mut details = Map::new();
            details.insert("source_kind".into(), Value::from(text.clone()));
            details.insert("allowed".into(), json!(UPLOAD_SOURCE_KINDS));
            return Err(DomainError::validation_failed("Invalid source_kind", details));
        }
    };
    let Some(device_id) = _photo_details(state)?.current_device_id()? else {
        return Ok(None);
    };
    Ok(Some(AssetSource {
        asset_id: String::new(),
        device_id,
        kind,
        label: None,
        bucket_kind: None,
        added_at: Utc::now(),
    }))
}

pub fn _optional_asset_mode(value: Option<&str>) -> Result<Option<AssetMode>, DomainError> {
    let Some(text) = _optional_form_value(value) else {
        return Ok(None);
    };
    AssetMode::from_str(&text).map(Some).map_err(|_| {
        let mut details = Map::new();
        details.insert("mode".into(), Value::from(text.clone()));
        DomainError::validation_failed("Invalid asset mode", details)
    })
}

pub async fn _sniff_image_media_type(path: &FsPath, fallback: &str) -> String {
    let mut head = [0_u8; 12];
    let read = match tokio::fs::File::open(path).await {
        Ok(mut handle) => {
            let mut filled = 0;
            while filled < head.len() {
                match handle.read(&mut head[filled..]).await {
                    Ok(0) => break,
                    Ok(count) => filled += count,
                    Err(_) => return fallback.to_string(),
                }
            }
            filled
        }
        Err(_) => return fallback.to_string(),
    };
    sniff_image_head(&head[..read]).unwrap_or(fallback).to_string()
}

fn sniff_image_head(head: &[u8]) -> Option<&'static str> {
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if head.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    None
}

pub fn _blob_media_type(blob_ref: &BlobRef) -> String {
    let key = blob_ref.object_key.to_lowercase();
    let media_type = if blob_ref.kind == BlobKind::Playback {
        PLAYBACK_MIME_TYPE
    } else if key.ends_with(".webp") {
        "image/webp"
    } else if matches!(blob_ref.kind, BlobKind::Thumbnail | BlobKind::Preview) {
        "image/jpeg"
    } else if key.ends_with(".jpg") || key.ends_with(".jpeg") {
        "image/jpeg"
    } else if key.ends_with(".png") {
        "image/png"
    } else {
        "application/octet-stream"
    };
    media_type.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_values_are_trimmed_and_blank_is_none() {
        assert_eq!(_optional_form_value(None), None);
        assert_eq!(_optional_form_value(Some("   ")), None);
        assert_eq!(_optional_form_value(Some(" f1 ")).as_deref(), Some("f1"));
    }

    #[test]
    fn epoch_ms_must_be_positive_integers() {
        assert_eq!(_optional_epoch_ms(None).unwrap(), None);
        let moment = _optional_epoch_ms(Some("1700000000123")).unwrap().unwrap();
        assert_eq!(moment.timestamp_millis(), 1_700_000_000_123);
        for invalid in ["0", "-5", "abc", "1.5"] {
            let error = _optional_epoch_ms(Some(invalid)).unwrap_err();
            assert_eq!(error.code, "validation_failed", "{invalid}");
            assert_eq!(error.details["file_mtime_ms"], invalid);
        }
    }

    #[test]
    fn asset_modes_are_validated() {
        assert_eq!(_optional_asset_mode(None).unwrap(), None);
        let error = _optional_asset_mode(Some("nope")).unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert_eq!(error.details["mode"], "nope");
    }

    #[test]
    fn blob_media_types_follow_the_kind_and_key() {
        let blob =
            |kind: BlobKind, key: &str| BlobRef::new("blob_1", None, StorageBackend::Local, kind, key, 1).unwrap();
        assert_eq!(
            _blob_media_type(&blob(BlobKind::Playback, "playback/ab/cd")),
            "video/mp4"
        );
        assert_eq!(
            _blob_media_type(&blob(BlobKind::Preview, "preview/ab/cd")),
            "image/jpeg"
        );
        assert_eq!(
            _blob_media_type(&blob(BlobKind::Thumbnail, "thumbnail/ab.webp")),
            "image/webp"
        );
        assert_eq!(
            _blob_media_type(&blob(BlobKind::Original, "original/ab/cd")),
            "application/octet-stream"
        );
    }

    #[test]
    fn image_heads_are_sniffed() {
        assert_eq!(sniff_image_head(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_image_head(b"\x89PNG\r\n\x1a\n\0\0\0\0"), Some("image/png"));
        assert_eq!(sniff_image_head(b"\xff\xd8\xff\xe0"), Some("image/jpeg"));
        assert_eq!(sniff_image_head(b"GIF89a"), None);
    }

    #[tokio::test]
    async fn file_responses_serve_ranges_and_attachment_names() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("blob.bin");
        std::fs::write(&path, b"0123456789abcdef").unwrap();
        let mut request = HeaderMap::new();
        let full = file_response(&path, &Method::GET, &request, "application/pdf", Some("informe.pdf"))
            .await
            .unwrap();
        assert_eq!(full.status(), StatusCode::OK);
        assert_eq!(
            full.headers()["content-disposition"],
            "attachment; filename=\"informe.pdf\""
        );
        assert_eq!(full.headers()["content-length"], "16");
        let named = file_response(&path, &Method::GET, &request, "image/jpeg", Some("año.jpg"))
            .await
            .unwrap();
        assert_eq!(
            named.headers()["content-disposition"],
            "attachment; filename*=utf-8''a%C3%B1o.jpg"
        );
        request.insert(header::RANGE, HeaderValue::from_static("bytes=2-5"));
        let part = file_response(&path, &Method::GET, &request, "text/plain", None)
            .await
            .unwrap();
        assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(part.headers()["content-range"], "bytes 2-5/16");
        let bytes = axum::body::to_bytes(part.into_body(), usize::MAX).await.unwrap();
        assert_eq!(&bytes[..], b"2345");
        request.insert(header::RANGE, HeaderValue::from_static("bytes=99-"));
        let unsatisfiable = file_response(&path, &Method::GET, &request, "text/plain", None)
            .await
            .unwrap();
        assert_eq!(unsatisfiable.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(unsatisfiable.headers()["content-range"], "bytes */16");
        let sniffed = _sniff_image_media_type(&path, "image/jpeg").await;
        assert_eq!(sniffed, "image/jpeg");
    }
}
