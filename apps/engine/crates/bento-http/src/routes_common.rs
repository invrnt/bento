//! Shared pieces of the product routes (Drive, Photos, assets, jobs): the asset and folder response models, the
//! cached route dependencies, the asset response builders and the domain error mapping. It also holds the HTTP
//! plumbing every route module shares : the error-model JSON (`error_json`),
//! request ids, ISO-8601 datetime rendering, the FastAPI-compatible `422` (`ValidJson`, `QueryParams`).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Timelike, Utc};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};

use bento_adapters::jobs::SQLiteJobQueue;
use bento_adapters::media::LocalBlobPathResolver;
use bento_adapters::media::playback_state::SQLitePlaybackStateRepository;
use bento_adapters::repositories::photo_details::SQLitePhotoDetails;
use bento_adapters::repositories::{SQLiteAssetRepository, SQLiteFolderRepository};
use bento_adapters::storage::local_blob_store::LocalBlobStoreAdapter;
use bento_application::drive::DriveUseCases;
use bento_application::drive_quick_access::DriveQuickAccessUseCases;
use bento_application::ingestion::{AssetFileQueryService, AssetIngestionService};
use bento_application::jobs::JobsUseCases;
use bento_application::photos::PhotosUseCases;
use bento_domain::assets::{Asset, AssetKind, MediaSubtype};
use bento_domain::drive::Folder;
use bento_domain::errors::DomainError;
use bento_domain::exif::summarize_exif;
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpacePerson};
use bento_infrastructure::settings::Settings;
use bento_ports::playback::PlaybackStateRepositoryPort;
use bento_ports::repositories::FolderRepositoryPort;
use bento_ports::spaces::SpaceItemKind;

use crate::main_module::AppState;
use crate::routes_content::pipeline as storage_pipeline;

// Value rendering -------------------------------------------------------------------------------------------

/// ISO-8601 of a UTC datetime: `2024-05-01T10:20:30+00:00`, with `.ffffff` only when
/// the microseconds are not zero. Used wherever a route renders a datetime itself.
pub fn isoformat(moment: &DateTime<Utc>) -> String {
    let micros = moment.nanosecond() / 1_000 % 1_000_000;
    let base = moment.format("%Y-%m-%dT%H:%M:%S");
    if micros == 0 {
        format!("{base}+00:00")
    } else {
        format!("{base}.{micros:06}+00:00")
    }
}

pub fn isoformat_opt(moment: Option<&DateTime<Utc>>) -> Option<String> {
    moment.map(isoformat)
}

/// Pydantic v2 JSON of a UTC `datetime` field (`2024-05-01T10:20:30Z`, `.ffffff` when not zero). Used for response
/// models whose fields were typed `datetime` instead of pre-rendered strings.
pub fn pydantic_datetime(moment: &DateTime<Utc>) -> String {
    let micros = moment.nanosecond() / 1_000 % 1_000_000;
    let base = moment.format("%Y-%m-%dT%H:%M:%S");
    if micros == 0 {
        format!("{base}Z")
    } else {
        format!("{base}.{micros:06}Z")
    }
}

/// `serialize_with` for `DateTime<Utc>` fields rendered like Pydantic.
pub fn serialize_pydantic_datetime<S: serde::Serializer>(
    value: &Option<DateTime<Utc>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        Some(moment) => serializer.serialize_str(&pydantic_datetime(moment)),
        None => serializer.serialize_none(),
    }
}

/// Characters `urllib.parse.quote(value, safe="")` escapes: everything except `A-Za-z0-9_.-~`.
pub const QUOTE_SAFE_NONE: &AsciiSet = &NON_ALPHANUMERIC.remove(b'_').remove(b'.').remove(b'-').remove(b'~');

/// Percent-encodes `value` with no safe characters (`urllib.parse.quote(value, safe="")`).
pub fn quote(value: &str) -> String {
    utf8_percent_encode(value, QUOTE_SAFE_NONE).to_string()
}

// Error model -----------------------------------------------------------------------------------------------

/// `X-Request-ID` of the request, or a fresh `uuid4().hex`.
pub fn request_id(headers: &HeaderMap) -> String {
    headers
        .get("x-request-id")
        .map(|value| {
            value
                .as_bytes()
                .iter()
                .map(|byte| char::from(*byte))
                .collect::<String>()
        })
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string())
}

/// `{"error": {code, message, details, request_id}}` (`docs/api/error-model.md`).
pub fn error_body(code: &str, message: &str, details: &Map<String, Value>, request_id: &str) -> Value {
    json!({"error": {"code": code, "message": message, "details": details, "request_id": request_id}})
}

/// The error-model response of `error` with `status`; every route module's `*_error_response` ends here.
pub fn error_json(status: StatusCode, headers: &HeaderMap, error: &DomainError) -> Response {
    let body = error_body(&error.code, &error.message, &error.details, &request_id(headers));
    json_response(status, &body)
}

/// A JSON response (FastAPI `JSONResponse`: compact, UTF-8, `application/json`).
pub fn json_response<T: Serialize + ?Sized>(status: StatusCode, value: &T) -> Response {
    match serde_json::to_vec(value) {
        Ok(bytes) => {
            let mut response = Response::new(axum::body::Body::from(bytes));
            *response.status_mut() = status;
            response
                .headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            response
        }
        Err(error) => {
            tracing::error!("response serialization failed: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// `200` JSON of a response model.
pub fn ok_json<T: Serialize + ?Sized>(value: &T) -> Response {
    json_response(StatusCode::OK, value)
}

/// FastAPI's response to an unhandled exception: a plain-text `500 Internal Server Error` (the error is logged).
pub fn internal_server_error(error: &dyn std::fmt::Display) -> Response {
    tracing::error!(target: "bento.http", "Unhandled route error: {error}");
    (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
}

/// Product routes (`routes_common._domain_error_response`): Drive, Photos, assets, jobs.
pub fn _domain_error_response(headers: &HeaderMap, error: &DomainError) -> Response {
    error_json(_status_code(error), headers, error)
}

pub fn _status_code(error: &DomainError) -> StatusCode {
    match error.code.as_str() {
        "asset_not_found"
        | "folder_not_found"
        | "album_not_found"
        | "person_not_found"
        | "job_not_found"
        | "path_not_found"
        | "selection_not_found"
        | "spaces_disabled"
        | "space_not_found"
        | "space_request_not_found"
        | "space_transfer_not_found"
        | "space_member_not_found"
        | "space_comment_not_found" => StatusCode::NOT_FOUND,
        "space_owner_required" | "space_purge_not_allowed" | "space_comment_not_allowed" => StatusCode::FORBIDDEN,
        "space_invite_expired" | "space_invite_revoked" => StatusCode::GONE,
        "duplicate_asset"
        | "invalid_folder_move"
        | "job_not_retryable"
        | "path_ambiguous"
        | "vault_not_ready"
        | "space_not_ready"
        | "space_limit_reached"
        | "space_members_limit"
        | "space_invites_limit"
        | "space_owner_cannot_leave"
        | "space_owner_cannot_be_removed"
        | "space_invite_used"
        | "space_invite_stale"
        | "space_request_changed"
        | "space_readmission_unconfirmed"
        | "space_already_member"
        | "space_former_member"
        | "space_grant_invalid"
        | "space_keys_unreadable"
        | "space_keys_missing"
        | "space_sync_pending"
        | "space_access_lost"
        | "space_uploads_pending" => StatusCode::CONFLICT,
        "space_social_limit" => StatusCode::TOO_MANY_REQUESTS,
        "upload_too_large" => StatusCode::PAYLOAD_TOO_LARGE,
        "unsupported_media_type" => StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "storage_unavailable" | "telegram_not_configured" | "channel_not_listed" => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::BAD_REQUEST,
    }
}

/// Runs a handler body and maps its domain error with `on_error` (the `try/except DomainError` of every route).
pub fn respond<T: Serialize>(
    headers: &HeaderMap,
    result: Result<T, DomainError>,
    on_error: fn(&HeaderMap, &DomainError) -> Response,
) -> Response {
    match result {
        Ok(value) => ok_json(&value),
        Err(error) => on_error(headers, &error),
    }
}

/// Like [`respond`] with another success status (`status_code=202` routes).
pub fn respond_with_status<T: Serialize>(
    status: StatusCode,
    headers: &HeaderMap,
    result: Result<T, DomainError>,
    on_error: fn(&HeaderMap, &DomainError) -> Response,
) -> Response {
    match result {
        Ok(value) => json_response(status, &value),
        Err(error) => on_error(headers, &error),
    }
}

// FastAPI request validation (422) ----------------------------------------------------------------------------

/// One item of FastAPI's `{"detail": [...]}` (Pydantic v2 error shape).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ValidationIssue {
    #[serde(rename = "type")]
    pub type_: String,
    pub loc: Vec<Value>,
    pub msg: String,
    pub input: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ctx: Option<Value>,
}

impl ValidationIssue {
    pub fn new(type_: &str, loc: Vec<Value>, msg: impl Into<String>, input: Value) -> Self {
        Self {
            type_: type_.into(),
            loc,
            msg: msg.into(),
            input,
            ctx: None,
        }
    }

    pub fn with_ctx(mut self, ctx: Value) -> Self {
        self.ctx = Some(ctx);
        self
    }

    pub fn missing(loc: Vec<Value>) -> Self {
        Self::new("missing", loc, "Field required", Value::Null)
    }
}

pub fn body_loc(field: &str) -> Vec<Value> {
    vec![Value::from("body"), Value::from(field)]
}

/// `422 {"detail": [...]}` (FastAPI `RequestValidationError`).
pub fn request_validation_response(issues: &[ValidationIssue]) -> Response {
    json_response(StatusCode::UNPROCESSABLE_ENTITY, &json!({ "detail": issues }))
}

/// Field constraints that Pydantic checked (`Field(min_length=…, ge=…)`); `issues` collects every failure.
pub trait Validate {
    fn validate(&self, _issues: &mut Vec<ValidationIssue>) {}
}

pub fn check_str_len(
    issues: &mut Vec<ValidationIssue>,
    field: &str,
    value: &str,
    min: Option<usize>,
    max: Option<usize>,
) {
    let length = value.chars().count();
    if let Some(min) = min
        && length < min
    {
        let unit = if min == 1 { "character" } else { "characters" };
        issues.push(
            ValidationIssue::new(
                "string_too_short",
                body_loc(field),
                format!("String should have at least {min} {unit}"),
                Value::from(value),
            )
            .with_ctx(json!({ "min_length": min })),
        );
    }
    if let Some(max) = max
        && length > max
    {
        let unit = if max == 1 { "character" } else { "characters" };
        issues.push(
            ValidationIssue::new(
                "string_too_long",
                body_loc(field),
                format!("String should have at most {max} {unit}"),
                Value::from(value),
            )
            .with_ctx(json!({ "max_length": max })),
        );
    }
}

pub fn check_opt_str_len(
    issues: &mut Vec<ValidationIssue>,
    field: &str,
    value: Option<&str>,
    min: Option<usize>,
    max: Option<usize>,
) {
    if let Some(value) = value {
        check_str_len(issues, field, value, min, max);
    }
}

pub fn check_int_range(issues: &mut Vec<ValidationIssue>, field: &str, value: i64, ge: Option<i64>, le: Option<i64>) {
    if let Some(ge) = ge
        && value < ge
    {
        issues.push(
            ValidationIssue::new(
                "greater_than_equal",
                body_loc(field),
                format!("Input should be greater than or equal to {ge}"),
                Value::from(value),
            )
            .with_ctx(json!({ "ge": ge })),
        );
    }
    if let Some(le) = le
        && value > le
    {
        issues.push(
            ValidationIssue::new(
                "less_than_equal",
                body_loc(field),
                format!("Input should be less than or equal to {le}"),
                Value::from(value),
            )
            .with_ctx(json!({ "le": le })),
        );
    }
}

pub fn check_list_len(
    issues: &mut Vec<ValidationIssue>,
    field: &str,
    length: usize,
    min: Option<usize>,
    max: Option<usize>,
    input: impl FnOnce() -> Value,
) {
    if let Some(min) = min
        && length < min
    {
        let unit = if min == 1 { "item" } else { "items" };
        issues.push(
            ValidationIssue::new(
                "too_short",
                body_loc(field),
                format!("List should have at least {min} {unit} after validation, not {length}"),
                input(),
            )
            .with_ctx(json!({"field_type": "List", "min_length": min, "actual_length": length})),
        );
        return;
    }
    if let Some(max) = max
        && length > max
    {
        let unit = if max == 1 { "item" } else { "items" };
        issues.push(
            ValidationIssue::new(
                "too_long",
                body_loc(field),
                format!("List should have at most {max} {unit} after validation, not {length}"),
                input(),
            )
            .with_ctx(json!({"field_type": "List", "max_length": max, "actual_length": length})),
        );
    }
}

/// `deserialize_with` for `Option<Option<T>>` fields: absent → `None`, `null` → `Some(None)`
/// (Pydantic `model_fields_set`). Pair with `#[serde(default)]`.
pub fn deserialize_some<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

fn parse_body<T: DeserializeOwned + Validate>(bytes: &[u8]) -> Result<T, Vec<ValidationIssue>> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Err(vec![ValidationIssue::missing(vec![Value::from("body")])]);
    }
    let raw: Value = serde_json::from_slice(bytes).map_err(|error| {
        let position = error.column();
        vec![
            ValidationIssue::new(
                "json_invalid",
                vec![Value::from("body"), Value::from(position)],
                "JSON decode error",
                json!({}),
            )
            .with_ctx(json!({ "error": error.to_string() })),
        ]
    })?;
    if !raw.is_object() {
        return Err(vec![ValidationIssue::new(
            "model_attributes_type",
            vec![Value::from("body")],
            "Input should be a valid dictionary or object to extract fields from",
            raw,
        )]);
    }
    let parsed: T = serde_json::from_value(raw.clone()).map_err(|error| {
        let message = error.to_string();
        let issue = match message
            .strip_prefix("missing field `")
            .and_then(|rest| rest.split('`').next())
        {
            Some(field) => ValidationIssue::missing(body_loc(field)),
            // The input is not echoed: bodies may carry secrets (login codes, passwords, recovery codes).
            None => ValidationIssue::new("value_error", vec![Value::from("body")], message, Value::Null),
        };
        vec![issue]
    })?;
    let mut issues = Vec::new();
    parsed.validate(&mut issues);
    if issues.is_empty() { Ok(parsed) } else { Err(issues) }
}

/// A JSON request body validated like a Pydantic model; failures answer FastAPI's `422`.
#[derive(Debug, Clone)]
pub struct ValidJson<T>(pub T);

impl<S, T> FromRequest<S> for ValidJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Validate,
{
    type Rejection = Response;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = Bytes::from_request(request, state)
            .await
            .map_err(IntoResponse::into_response)?;
        parse_body(&bytes)
            .map(ValidJson)
            .map_err(|issues| request_validation_response(&issues))
    }
}

/// An optional JSON body (`body: Model | None = None`): an empty body is `None`.
#[derive(Debug, Clone)]
pub struct OptionalValidJson<T>(pub Option<T>);

impl<S, T> FromRequest<S> for OptionalValidJson<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Validate,
{
    type Rejection = Response;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = Bytes::from_request(request, state)
            .await
            .map_err(IntoResponse::into_response)?;
        if bytes.iter().all(u8::is_ascii_whitespace) || bytes.as_ref() == b"null" {
            return Ok(OptionalValidJson(None));
        }
        parse_body(&bytes)
            .map(|value| OptionalValidJson(Some(value)))
            .map_err(|issues| request_validation_response(&issues))
    }
}

/// The raw query string as Starlette `QueryParams` (the last value of a repeated key wins for scalars).
#[derive(Debug, Clone, Default)]
pub struct QueryParams(pub Vec<(String, String)>);

impl QueryParams {
    pub fn parse(query: Option<&str>) -> Self {
        QueryParams(
            url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
                .map(|(key, value)| (key.into_owned(), value.into_owned()))
                .collect(),
        )
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn get_all(&self, name: &str) -> Vec<&str> {
        self.0
            .iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .collect()
    }

    /// `name: str | None = None`.
    pub fn string(&self, name: &str) -> Option<String> {
        self.get(name).map(str::to_string)
    }

    /// `name: bool = default` with Pydantic's lax parsing.
    pub fn boolean(&self, name: &str, default: bool) -> Result<bool, ValidationIssue> {
        match self.get(name) {
            None => Ok(default),
            Some(value) => parse_bool(value).ok_or_else(|| {
                ValidationIssue::new(
                    "bool_parsing",
                    vec![Value::from("query"), Value::from(name)],
                    "Input should be a valid boolean, unable to interpret input",
                    Value::from(value),
                )
            }),
        }
    }

    /// `name: int | None = None`.
    pub fn integer(&self, name: &str) -> Result<Option<i64>, ValidationIssue> {
        match self.get(name) {
            None => Ok(None),
            Some(value) => value.trim().parse::<i64>().map(Some).map_err(|_| {
                ValidationIssue::new(
                    "int_parsing",
                    vec![Value::from("query"), Value::from(name)],
                    "Input should be a valid integer, unable to parse string as an integer",
                    Value::from(value),
                )
            }),
        }
    }

    /// `name: int = Query(default, ge=…, le=…)`.
    pub fn bounded_integer(
        &self,
        name: &str,
        default: i64,
        ge: Option<i64>,
        le: Option<i64>,
    ) -> Result<i64, ValidationIssue> {
        let value = self.integer(name)?.unwrap_or(default);
        let loc = vec![Value::from("query"), Value::from(name)];
        if let Some(ge) = ge
            && value < ge
        {
            return Err(ValidationIssue::new(
                "greater_than_equal",
                loc,
                format!("Input should be greater than or equal to {ge}"),
                Value::from(self.get(name).unwrap_or_default()),
            )
            .with_ctx(json!({ "ge": ge })));
        }
        if let Some(le) = le
            && value > le
        {
            return Err(ValidationIssue::new(
                "less_than_equal",
                loc,
                format!("Input should be less than or equal to {le}"),
                Value::from(self.get(name).unwrap_or_default()),
            )
            .with_ctx(json!({ "le": le })));
        }
        Ok(value)
    }
}

impl<S: Send + Sync> FromRequestParts<S> for QueryParams {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(QueryParams::parse(parts.uri.query()))
    }
}

/// Pydantic's lax boolean strings.
pub fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "t" | "true" | "y" | "yes" => Some(true),
        "0" | "off" | "f" | "false" | "n" | "no" => Some(false),
        _ => None,
    }
}

// Response models -------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExifSummaryResponse {
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub lens_model: Option<String>,
    pub exposure_time_s: Option<f64>,
    pub exposure_display: Option<String>,
    pub f_number: Option<f64>,
    pub iso: Option<i64>,
    pub focal_length_mm: Option<f64>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetSourceResponse {
    pub device_id: String,
    pub device_name: Option<String>,
    pub kind: String,
    pub label: Option<String>,
    pub added_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssetResponse {
    pub id: String,
    pub space_id: String,
    pub kind: String,
    pub mode: String,
    pub folder_id: Option<String>,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: i64,
    pub sha256: String,
    pub favorite: bool,
    pub processing_state: String,
    pub created_at: String,
    pub updated_at: String,
    pub duplicate: bool,
    pub preview_url: Option<String>,
    pub taken_at: Option<String>,
    pub thumbnail_url: Option<String>,
    /// `width`/`height` of the original (orientation applied), else of the largest stored thumbnail.
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration_ms: Option<i64>,
    pub remote_state: Option<String>,
    pub thumbnail_etag: Option<String>,
    /// Where the original is (`api/android-endpoints.md` §6): pinned for offline use, and openable offline.
    pub offline_pinned: bool,
    pub locally_available: bool,
    /// Parsed camera summary; absent when the file carries no usable EXIF.
    pub exif: Option<ExifSummaryResponse>,
    pub taken_offset_min: Option<i64>,
    /// Local wall time of the capture (`YYYY-MM-DDTHH:MM:SS.ffffff`): the timeline sort and grouping key.
    pub taken_local: Option<String>,
    pub taken_source: Option<String>,
    /// The capture time comes from the file name, the file date or the upload time.
    pub date_estimated: bool,
    pub media_subtype: Option<String>,
    pub thumbhash: Option<String>,
    pub rotation: i64,
    pub placement: String,
    pub replaced_by: Option<String>,
    /// A Motion Photo: `GET /assets/{id}/motion` streams its video.
    pub motion: bool,
    /// `/api/assets/{id}/playback` when the video has a playback copy (`architecture/video-playback-copies.md` §5).
    pub playback_url: Option<String>,
    /// Detail only (`GET /photos/{id}`).
    pub sources: Vec<AssetSourceResponse>,
    /// Detail only: the trashed asset this edited version replaced.
    pub previous_version_id: Option<String>,
    /// Who added it; absent outside shared spaces and until this device knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_by: Option<SpacePerson>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FolderResponse {
    pub id: String,
    pub space_id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub deleted_at: Option<String>,
    /// `null` = not pinned; pinned folders sort ascending. Per device (not synced yet).
    #[serde(default)]
    pub pin_position: Option<f64>,
    /// Who added it; absent outside shared spaces and until this device knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_by: Option<SpacePerson>,
}

// Route dependencies ----------------------------------------------------------------------------------------

#[derive(Clone)]
pub struct AssetRouteDependencies {
    pub ingestion: Arc<AssetIngestionService>,
    pub files: Arc<AssetFileQueryService>,
    pub blob_store: Arc<LocalBlobStoreAdapter>,
    pub data_dir: PathBuf,
    pub resolver: Arc<LocalBlobPathResolver>,
}

#[derive(Clone)]
pub struct ProductRouteDependencies {
    pub assets: Arc<SQLiteAssetRepository>,
    pub drive: Arc<DriveUseCases>,
    pub folders: Arc<SQLiteFolderRepository>,
    pub jobs: Arc<JobsUseCases>,
    pub jobs_queue: Arc<SQLiteJobQueue>,
    pub photos: Arc<PhotosUseCases>,
    pub quick_access: Arc<DriveQuickAccessUseCases>,
}

pub fn _settings(state: &AppState) -> Arc<Settings> {
    state.settings.clone()
}

pub fn _data_dir(settings: &Settings) -> PathBuf {
    PathBuf::from(&settings.data_dir)
}

pub fn _safe_limit(limit: i64) -> i64 {
    limit.clamp(1, 200)
}

/// A response item that says who added it to a shared space.
pub trait Attributed {
    const KIND: SpaceItemKind;

    fn item_id(&self) -> &str;

    fn item_space(&self) -> &str;

    fn credit(&mut self, person: SpacePerson);
}

macro_rules! attributed {
    ($response:ty, $kind:ident) => {
        impl Attributed for $response {
            const KIND: SpaceItemKind = SpaceItemKind::$kind;

            fn item_id(&self) -> &str {
                &self.id
            }

            fn item_space(&self) -> &str {
                &self.space_id
            }

            fn credit(&mut self, person: SpacePerson) {
                self.added_by = Some(person);
            }
        }
    };
}
pub(crate) use attributed;

attributed!(AssetResponse, Asset);
attributed!(FolderResponse, Folder);

/// Fills `added_by` of the items of shared spaces: one query for the page, none for a personal one.
pub async fn _apply_added_by<T: Attributed + Send>(state: &AppState, items: Vec<&mut T>) -> Result<(), DomainError> {
    let mut shared: Vec<&mut T> = items
        .into_iter()
        .filter(|item| item.item_space() != PERSONAL_SPACE_ID)
        .collect();
    if shared.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> = shared.iter().map(|item| item.item_id().to_string()).collect();
    let people = state.services.attribution.added_by(T::KIND, &ids).await?;
    for item in &mut shared {
        if let Some(person) = people.get(item.item_id()).cloned() {
            item.credit(person);
        }
    }
    Ok(())
}

/// One response with who added its item.
pub async fn _attributed<T: Attributed + Send>(state: &AppState, mut response: T) -> Result<T, DomainError> {
    _apply_added_by(state, vec![&mut response]).await?;
    Ok(response)
}

pub fn _photo_details(state: &AppState) -> Result<SQLitePhotoDetails, DomainError> {
    Ok(SQLitePhotoDetails::new(
        storage_pipeline(state)?.session_factory.clone(),
    ))
}

pub fn _asset_dependencies(state: &AppState) -> Result<Arc<AssetRouteDependencies>, DomainError> {
    if let Some(dependencies) = state.cache.asset_route_dependencies.get() {
        return Ok(dependencies.clone());
    }
    let components = storage_pipeline(state)?;
    let dependencies = Arc::new(AssetRouteDependencies {
        ingestion: components.ingestion.clone(),
        files: components.files.clone(),
        blob_store: components.local_store.clone(),
        data_dir: components.data_dir.clone(),
        resolver: components.local_resolver.clone(),
    });
    Ok(state
        .cache
        .asset_route_dependencies
        .get_or_init(|| dependencies)
        .clone())
}

/// The product route dependencies. The
/// [`Services`](bento_infrastructure::services::Services) already holds the same repositories and use cases over that
/// cached database, so they are shared rather than rebuilt.
pub fn _product_dependencies(state: &AppState) -> Arc<ProductRouteDependencies> {
    state
        .cache
        .product_route_dependencies
        .get_or_init(|| {
            let services = &state.services;
            Arc::new(ProductRouteDependencies {
                assets: services.assets.clone(),
                folders: services.folders.clone(),
                drive: services.drive.clone(),
                photos: services.photos.clone(),
                jobs: services.jobs.clone(),
                jobs_queue: services.jobs_queue.clone(),
                quick_access: Arc::new(
                    DriveQuickAccessUseCases::new(services.folders.clone(), services.assets.clone())
                        .with_spaces(services.space_access.clone()),
                ),
            })
        })
        .clone()
}

// Response builders -----------------------------------------------------------------------------------------

pub fn _asset_response(asset: &Asset, duplicate: bool) -> AssetResponse {
    let media_version = quote(&isoformat(&asset.updated_at));
    let has_media = matches!(asset.kind, AssetKind::Image | AssetKind::Pdf | AssetKind::Video);
    let metadata = &asset.metadata;
    AssetResponse {
        id: asset.id.clone(),
        space_id: asset.space_id.clone(),
        kind: asset.kind.as_str().to_string(),
        mode: asset.mode.as_str().to_string(),
        folder_id: asset.folder_id.clone(),
        filename: asset.filename.clone(),
        mime_type: metadata.mime_type.clone(),
        size_bytes: metadata.size_bytes,
        sha256: metadata.sha256.clone(),
        favorite: asset.favorite,
        processing_state: asset.processing_state.as_str().to_string(),
        created_at: isoformat(&asset.created_at),
        updated_at: isoformat(&asset.updated_at),
        duplicate,
        preview_url: has_media.then(|| format!("/api/assets/{}/preview?v={media_version}", asset.id)),
        taken_at: metadata.taken_at.as_ref().map(isoformat),
        thumbnail_url: has_media.then(|| format!("/api/assets/{}/thumbnail?size=256&v={media_version}", asset.id)),
        width: metadata.width,
        height: metadata.height,
        duration_ms: metadata.duration_ms,
        remote_state: None,
        thumbnail_etag: None,
        offline_pinned: false,
        locally_available: false,
        exif: _exif_response(asset),
        taken_offset_min: metadata.taken_offset_min,
        taken_local: metadata.taken_local.clone(),
        taken_source: metadata.taken_source.as_ref().map(|source| source.as_str().to_string()),
        date_estimated: metadata.taken_source.as_ref().is_some_and(|source| source.estimated()),
        media_subtype: metadata
            .media_subtype
            .as_ref()
            .map(|subtype| subtype.as_str().to_string()),
        thumbhash: metadata.thumbhash.clone(),
        rotation: asset.rotation,
        placement: asset.placement.as_str().to_string(),
        replaced_by: asset.replaced_by.clone(),
        motion: metadata.media_subtype == Some(MediaSubtype::MotionPhoto)
            && metadata.motion_video_bytes.is_some_and(|bytes| bytes != 0),
        playback_url: None,
        sources: Vec::new(),
        previous_version_id: None,
        added_by: None,
    }
}

pub fn _exif_response(asset: &Asset) -> Option<ExifSummaryResponse> {
    let summary = summarize_exif(asset.metadata.exif.as_ref())?;
    Some(ExifSummaryResponse {
        camera_make: summary.camera_make,
        camera_model: summary.camera_model,
        lens_model: summary.lens_model,
        exposure_time_s: summary.exposure_time_s,
        exposure_display: summary.exposure_display,
        f_number: summary.f_number,
        iso: summary.iso,
        focal_length_mm: summary.focal_length_mm,
        latitude: summary.latitude,
        longitude: summary.longitude,
    })
}

/// Grid overlays for a page (`api/android-endpoints.md` §5): remote state, thumbnail etag, and the thumbnail's
/// dimensions when the asset has none of its own; then the local states. Batched queries only.
pub async fn _apply_grid_details(
    state: &AppState,
    mut responses: Vec<AssetResponse>,
) -> Result<Vec<AssetResponse>, DomainError> {
    let ids: Vec<String> = responses.iter().map(|response| response.id.clone()).collect();
    let details = _photo_details(state)?.details(&ids)?;
    for response in &mut responses {
        let Some(item) = details.get(&response.id) else {
            continue;
        };
        if response.width.is_none() || response.height.is_none() {
            response.width = item.width;
            response.height = item.height;
        }
        response.remote_state = Some(item.remote_state.clone());
        response.thumbnail_etag = item.thumbnail_etag.clone();
        if response.thumbnail_url.is_some()
            && let Some(etag) = item.thumbnail_etag.as_deref().filter(|etag| !etag.is_empty())
        {
            response.thumbnail_url = Some(format!("/api/assets/{}/thumbnail?size=256&etag={etag}", response.id));
        }
    }
    _apply_local_states(state, responses).await
}

/// Fills `offline_pinned`/`locally_available`, `playback_url` and `added_by` for a page of assets: one batched lookup
/// each.
pub async fn _apply_local_states(
    state: &AppState,
    mut responses: Vec<AssetResponse>,
) -> Result<Vec<AssetResponse>, DomainError> {
    let ids: Vec<String> = responses.iter().map(|response| response.id.clone()).collect();
    let states = _photo_details(state)?.local_states(&ids)?;
    let with_playback = _playback_ids(state, &responses).await?;
    for response in &mut responses {
        if let Some(local) = states.get(&response.id) {
            response.offline_pinned = local.offline_pinned;
            response.locally_available = local.locally_available;
        }
        if with_playback.contains(&response.id) {
            response.playback_url = Some(format!("/api/assets/{}/playback", response.id));
        }
    }
    _apply_added_by(state, responses.iter_mut().collect()).await?;
    Ok(responses)
}

/// The videos among `responses` that have a playback copy: one query for the page, none without videos.
async fn _playback_ids(state: &AppState, responses: &[AssetResponse]) -> Result<HashSet<String>, DomainError> {
    let videos: Vec<String> = responses
        .iter()
        .filter(|response| response.kind == AssetKind::Video.as_str())
        .map(|response| response.id.clone())
        .collect();
    if videos.is_empty() {
        return Ok(HashSet::new());
    }
    let components = storage_pipeline(state)?;
    let repository = SQLitePlaybackStateRepository::new(components.session_factory.clone(), components.clock.clone());
    Ok(repository.with_playback(&videos).await?.into_iter().collect())
}

/// One asset with its local states (`_apply_local_states(request, [response])[0]`).
pub async fn _apply_local_state(state: &AppState, response: AssetResponse) -> Result<AssetResponse, DomainError> {
    let mut responses = _apply_local_states(state, vec![response]).await?;
    responses
        .pop()
        .ok_or_else(|| DomainError::new("internal_error", "Empty response page", Map::new()))
}

pub fn _folder_response(folder: &Folder) -> FolderResponse {
    FolderResponse {
        id: folder.id.clone(),
        space_id: folder.space_id.clone(),
        name: folder.name.clone(),
        parent_id: folder.parent_id.clone(),
        created_at: isoformat(&folder.created_at),
        updated_at: isoformat(&folder.updated_at),
        deleted_at: folder.deleted_at.as_ref().map(isoformat),
        pin_position: folder.pin_position,
        added_by: None,
    }
}

/// Default `space_id` of response models (`PERSONAL_SPACE_ID`).
pub fn personal_space_id() -> String {
    PERSONAL_SPACE_ID.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn error(code: &str) -> DomainError {
        DomainError::new(code, "message", Map::new())
    }

    #[test]
    fn status_codes_follow_the_error_model() {
        for code in [
            "asset_not_found",
            "folder_not_found",
            "path_not_found",
            "space_not_found",
            "selection_not_found",
            "spaces_disabled",
            "space_request_not_found",
            "space_member_not_found",
            "space_transfer_not_found",
        ] {
            assert_eq!(_status_code(&error(code)), StatusCode::NOT_FOUND, "{code}");
        }
        for code in ["space_owner_required", "space_purge_not_allowed"] {
            assert_eq!(_status_code(&error(code)), StatusCode::FORBIDDEN, "{code}");
        }
        for code in ["space_invite_expired", "space_invite_revoked"] {
            assert_eq!(_status_code(&error(code)), StatusCode::GONE, "{code}");
        }
        for code in ["space_mismatch", "space_confirm_mismatch", "space_invite_invalid"] {
            assert_eq!(_status_code(&error(code)), StatusCode::BAD_REQUEST, "{code}");
        }
        for code in [
            "duplicate_asset",
            "invalid_folder_move",
            "job_not_retryable",
            "path_ambiguous",
            "space_request_changed",
            "space_readmission_unconfirmed",
            "space_uploads_pending",
            "space_not_ready",
            "space_limit_reached",
            "space_members_limit",
            "space_invites_limit",
            "space_owner_cannot_leave",
            "space_owner_cannot_be_removed",
            "space_invite_used",
            "space_invite_stale",
            "space_already_member",
            "space_former_member",
            "space_grant_invalid",
            "space_keys_unreadable",
            "space_keys_missing",
            "space_sync_pending",
            "space_access_lost",
            "vault_not_ready",
        ] {
            assert_eq!(_status_code(&error(code)), StatusCode::CONFLICT, "{code}");
        }
        assert_eq!(_status_code(&error("upload_too_large")), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(
            _status_code(&error("unsupported_media_type")),
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
        assert_eq!(
            _status_code(&error("storage_unavailable")),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            _status_code(&error("channel_not_listed")),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            _status_code(&error("telegram_not_configured")),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(_status_code(&error("validation_failed")), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn domain_error_response_uses_the_request_id() {
        let mut headers = HeaderMap::new();
        headers.insert("x-request-id", HeaderValue::from_static("req-1"));
        let mut details = Map::new();
        details.insert("asset_id".into(), Value::from("a1"));
        let response = _domain_error_response(
            &headers,
            &DomainError::new("asset_not_found", "Asset not found", details),
        );
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body,
            json!({"error": {"code": "asset_not_found", "message": "Asset not found",
                             "details": {"asset_id": "a1"}, "request_id": "req-1"}})
        );
        let fresh = request_id(&HeaderMap::new());
        assert_eq!(fresh.len(), 32);
        assert!(fresh.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn isoformat_keeps_the_offset_and_microseconds() {
        let whole = Utc.with_ymd_and_hms(2024, 5, 1, 10, 20, 30).unwrap();
        assert_eq!(isoformat(&whole), "2024-05-01T10:20:30+00:00");
        assert_eq!(pydantic_datetime(&whole), "2024-05-01T10:20:30Z");
        let fraction = whole + chrono::Duration::microseconds(1500);
        assert_eq!(isoformat(&fraction), "2024-05-01T10:20:30.001500+00:00");
        assert_eq!(quote(&isoformat(&whole)), "2024-05-01T10%3A20%3A30%2B00%3A00");
    }

    #[test]
    fn safe_limit_is_clamped() {
        assert_eq!(_safe_limit(0), 1);
        assert_eq!(_safe_limit(50), 50);
        assert_eq!(_safe_limit(1000), 200);
    }

    #[derive(Debug, Deserialize)]
    struct Sample {
        name: String,
        #[serde(default, deserialize_with = "deserialize_some")]
        since_ms: Option<Option<i64>>,
    }

    impl Validate for Sample {
        fn validate(&self, issues: &mut Vec<ValidationIssue>) {
            check_str_len(issues, "name", &self.name, Some(1), Some(4));
        }
    }

    #[test]
    fn body_parsing_reports_fastapi_issues() {
        let missing = parse_body::<Sample>(b"").unwrap_err();
        assert_eq!(missing[0].type_, "missing");
        assert_eq!(missing[0].loc, vec![Value::from("body")]);
        let field = parse_body::<Sample>(b"{}").unwrap_err();
        assert_eq!(field[0].loc, body_loc("name"));
        let invalid = parse_body::<Sample>(b"{nope").unwrap_err();
        assert_eq!(invalid[0].type_, "json_invalid");
        let long = parse_body::<Sample>(br#"{"name": "toolong"}"#).unwrap_err();
        assert_eq!(long[0].type_, "string_too_long");
        assert_eq!(long[0].msg, "String should have at most 4 characters");
        let absent = parse_body::<Sample>(br#"{"name": "ok"}"#).unwrap();
        assert_eq!(absent.since_ms, None);
        let null = parse_body::<Sample>(br#"{"name": "ok", "since_ms": null}"#).unwrap();
        assert_eq!(null.since_ms, Some(None));
        let set = parse_body::<Sample>(br#"{"name": "ok", "since_ms": 5}"#).unwrap();
        assert_eq!(set.since_ms, Some(Some(5)));
    }

    #[test]
    fn query_params_parse_like_starlette_and_pydantic() {
        let query = QueryParams::parse(Some("include_removed=yes&size=512&size=1024&space=a%20b&bad=x"));
        assert_eq!(query.boolean("include_removed", false), Ok(true));
        assert_eq!(query.boolean("absent", true), Ok(true));
        assert_eq!(query.integer("size"), Ok(Some(1024)));
        assert_eq!(query.string("space").as_deref(), Some("a b"));
        assert_eq!(query.integer("bad").unwrap_err().type_, "int_parsing");
        assert_eq!(query.boolean("bad", false).unwrap_err().type_, "bool_parsing");
        assert_eq!(
            query.bounded_integer("size", 3, Some(1), Some(20)).unwrap_err().type_,
            "less_than_equal"
        );
    }
}
