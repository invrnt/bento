//! Backup sources, suggestions, policy, status, run-now and
//! "free up space".

use std::collections::BTreeMap;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, patch, post};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use bento_adapters::db::clock::SystemClock;
use bento_adapters::device_state::SQLiteRunNowState;
use bento_domain::backup::{BackupPolicy, BackupSource, BackupSuggestion};
use bento_domain::device::{JobDeferral, WaitReason};
use bento_domain::errors::DomainError;
use bento_domain::jobs::JobType;
use bento_infrastructure::mtproto::wiring::try_session_factory;
use bento_infrastructure::services;
use bento_ports::jobs::{ClaimOptions, SelectiveJobQueuePort};

use crate::main_module::AppState;
use crate::routes_common::{
    QueryParams, ValidJson, Validate, ValidationIssue, check_int_range, check_list_len, check_opt_str_len,
    check_str_len, deserialize_some, json_response, ok_json, pydantic_datetime, request_validation_response,
    serialize_pydantic_datetime,
};
use crate::routes_content::{error_response, pipeline};

pub const _BACKUP_JOB_TYPES: [JobType; 3] = [JobType::BackupScan, JobType::BackupUpload, JobType::RemoteUpload];
pub const _MAX_SINCE_MS: i64 = 1_000_000_000_000_000;

// Requests --------------------------------------------------------------------------------------------------

fn default_kind() -> String {
    "folder".to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct BackupSourceCreateRequest {
    /// `folder` | `media_store`.
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub bucket_id: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub since_ms: Option<i64>,
    #[serde(default)]
    pub one_shot: bool,
    /// The space new files go to; only `personal` until shared spaces ship.
    #[serde(default)]
    pub space_id: Option<String>,
}

impl Validate for BackupSourceCreateRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        if self.kind != "folder" && self.kind != "media_store" {
            issues.push(
                ValidationIssue::new(
                    "literal_error",
                    crate::routes_common::body_loc("kind"),
                    "Input should be 'folder' or 'media_store'",
                    Value::from(self.kind.clone()),
                )
                .with_ctx(serde_json::json!({"expected": "'folder' or 'media_store'"})),
            );
        }
        check_opt_str_len(issues, "path", self.path.as_deref(), Some(1), Some(4096));
        check_opt_str_len(issues, "bucket_id", self.bucket_id.as_deref(), Some(1), Some(64));
        check_opt_str_len(issues, "label", self.label.as_deref(), None, Some(255));
        if let Some(since) = self.since_ms {
            check_int_range(issues, "since_ms", since, Some(0), Some(_MAX_SINCE_MS));
        }
        check_opt_str_len(issues, "space_id", self.space_id.as_deref(), None, Some(64));
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct BackupImportOnceRequest {
    pub path: String,
    #[serde(default)]
    pub label: Option<String>,
}

impl Validate for BackupImportOnceRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        check_str_len(issues, "path", &self.path, Some(1), Some(4096));
        check_opt_str_len(issues, "label", self.label.as_deref(), None, Some(255));
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct BackupSourcePatchRequest {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub label: Option<String>,
    /// Present with null = back up everything again; absent = unchanged.
    #[serde(default, deserialize_with = "deserialize_some")]
    pub since_ms: Option<Option<i64>>,
    #[serde(default)]
    pub space_id: Option<String>,
}

impl Validate for BackupSourcePatchRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        check_opt_str_len(issues, "label", self.label.as_deref(), None, Some(255));
        if let Some(Some(since)) = self.since_ms {
            check_int_range(issues, "since_ms", since, Some(0), Some(_MAX_SINCE_MS));
        }
        check_opt_str_len(issues, "space_id", self.space_id.as_deref(), None, Some(64));
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct BackupPolicyPatchRequest {
    #[serde(default)]
    pub paused: Option<bool>,
    #[serde(default)]
    pub pause_on_battery: Option<bool>,
    #[serde(default)]
    pub bandwidth_limit_kbps: Option<i64>,
    #[serde(default)]
    pub camera_auto: Option<bool>,
    #[serde(default)]
    pub include_videos: Option<bool>,
}

impl Validate for BackupPolicyPatchRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        if let Some(limit) = self.bandwidth_limit_kbps {
            check_int_range(issues, "bandwidth_limit_kbps", limit, Some(0), Some(1_000_000));
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct BackupPowerRequest {
    pub on_battery: bool,
}

impl Validate for BackupPowerRequest {}

#[derive(Debug, Clone, Deserialize)]
pub struct FreeUpSpaceConfirmRequest {
    pub media_ids: Vec<Value>,
}

impl Validate for FreeUpSpaceConfirmRequest {
    fn validate(&self, issues: &mut Vec<ValidationIssue>) {
        check_list_len(issues, "media_ids", self.media_ids.len(), None, Some(10_000), || {
            Value::Null
        });
        for (index, item) in self.media_ids.iter().enumerate() {
            if !item.is_string() {
                issues.push(ValidationIssue::new(
                    "string_type",
                    vec![Value::from("body"), Value::from("media_ids"), Value::from(index)],
                    "Input should be a valid string",
                    item.clone(),
                ));
            }
        }
    }
}

// Responses -------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackupSourceResponse {
    pub id: String,
    pub space_id: String,
    pub kind: String,
    pub bucket_id: Option<String>,
    pub bucket_kind: Option<String>,
    pub path: String,
    pub label: String,
    pub enabled: bool,
    pub state: String,
    pub files_total: i64,
    pub files_done: i64,
    pub files_pending: i64,
    pub bytes_pending: i64,
    #[serde(serialize_with = "serialize_pydantic_datetime")]
    pub last_scan_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
    pub since_ms: Option<i64>,
    pub one_shot: bool,
    /// Files whose shared space ended: choosing a destination now would send them there.
    pub space_ended_files: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackupSourcesResponse {
    pub items: Vec<BackupSourceResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackupSuggestionResponse {
    pub path: String,
    pub label: String,
    pub kind: String,
    pub bucket_id: Option<String>,
    pub bucket_kind: Option<String>,
    pub count: Option<i64>,
    pub size_bytes: Option<i64>,
    pub recommended: bool,
    pub is_new: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackupSuggestionsResponse {
    pub items: Vec<BackupSuggestionResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackupSuggestionsAckResponse {
    pub acknowledged: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackupPolicyResponse {
    pub paused: bool,
    pub pause_on_battery: bool,
    pub bandwidth_limit_kbps: i64,
    pub on_battery: bool,
    pub effective_paused: bool,
    pub camera_auto: bool,
    pub include_videos: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackupStatusResponse {
    pub pending: i64,
    /// Every `WaitReason` value, in enum order.
    pub waiting: serde_json::Map<String, Value>,
    pub uploaded_today: i64,
    #[serde(serialize_with = "serialize_pydantic_datetime")]
    pub last_backup_at: Option<DateTime<Utc>>,
    pub partial_access: bool,
    pub location_access: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackupRemovedResponse {
    pub removed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackupRunNowResponse {
    pub accepted: bool,
    pub pending: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FreeUpSpaceItemResponse {
    pub asset_id: String,
    pub media_id: String,
    pub size_bytes: i64,
    /// Where its copy is.
    pub space_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FreeUpSpacePreviewResponse {
    pub items: Vec<FreeUpSpaceItemResponse>,
    pub total_bytes: i64,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FreeUpSpaceConfirmResponse {
    pub freed: i64,
}

// Routes ----------------------------------------------------------------------------------------------------

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/backup/sources", get(list_backup_sources).post(add_backup_source))
        .route("/backup/import-once", post(import_folder_once))
        .route(
            "/backup/sources/{source_id}",
            patch(update_backup_source).delete(remove_backup_source),
        )
        .route("/backup/sources/{source_id}/scan", post(scan_backup_source))
        .route("/backup/suggestions", get(backup_suggestions))
        .route("/backup/suggestions/ack", post(acknowledge_backup_suggestions))
        .route("/backup/policy", get(get_backup_policy).patch(update_backup_policy))
        .route("/backup/power", post(report_power))
        .route("/backup/status", get(backup_status))
        .route("/backup/run-now", post(backup_run_now))
        .route("/backup/free-up-space/preview", get(free_up_space_preview))
        .route("/backup/free-up-space/confirm", post(free_up_space_confirm))
}

fn reply<T: Serialize>(headers: &HeaderMap, result: Result<T, DomainError>) -> Response {
    match result {
        Ok(value) => ok_json(&value),
        Err(error) => error_response(headers, &error),
    }
}

fn invalid_source(reason: &str) -> DomainError {
    let mut details = serde_json::Map::new();
    details.insert("reason".into(), Value::from(reason));
    DomainError::new("backup_source_invalid", "Folder cannot be backed up", details)
}

pub async fn list_backup_sources(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { pipeline(&state)?.backup.list_sources().await }.await;
    reply(
        &headers,
        result.map(|sources| BackupSourcesResponse {
            items: sources.iter().map(_source).collect(),
        }),
    )
}

pub async fn add_backup_source(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<BackupSourceCreateRequest>,
) -> Response {
    let result = async {
        let backup = pipeline(&state)?.backup.clone();
        if body.kind == "media_store" {
            let Some(bucket_id) = body.bucket_id.as_deref().filter(|bucket| !bucket.is_empty()) else {
                return Err(invalid_source("invalid_bucket"));
            };
            return backup
                .add_media_source(
                    bucket_id,
                    body.label.as_deref(),
                    body.since_ms,
                    body.space_id.as_deref(),
                )
                .await;
        }
        let Some(path) = body.path.as_deref().filter(|path| !path.is_empty()) else {
            return Err(invalid_source("invalid_path"));
        };
        backup
            .add_source(
                path,
                body.label.as_deref(),
                body.since_ms,
                body.one_shot,
                body.space_id.as_deref(),
            )
            .await
    }
    .await;
    reply(&headers, result.map(|source| _source(&source)))
}

/// "Importar una carpeta una vez": uploads a folder without watching it; the source goes away when done.
pub async fn import_folder_once(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<BackupImportOnceRequest>,
) -> Response {
    let result = async {
        pipeline(&state)?
            .backup
            .import_once(&body.path, body.label.as_deref())
            .await
    }
    .await;
    reply(&headers, result.map(|source| _source(&source)))
}

pub async fn update_backup_source(
    Path(source_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<BackupSourcePatchRequest>,
) -> Response {
    let result = async {
        // `since_ms`: None = UNSET (unchanged), Some(None) = back up everything again.
        pipeline(&state)?
            .backup
            .update_source(
                &source_id,
                body.enabled,
                body.label.as_deref(),
                body.since_ms,
                body.space_id.as_deref(),
            )
            .await
    }
    .await;
    reply(&headers, result.map(|source| _source(&source)))
}

pub async fn remove_backup_source(
    Path(source_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let result = async { pipeline(&state)?.backup.remove_source(&source_id).await }.await;
    reply(&headers, result.map(|()| BackupRemovedResponse { removed: true }))
}

pub async fn scan_backup_source(
    Path(source_id): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let result = async { pipeline(&state)?.backup.request_scan(&source_id).await }.await;
    reply(&headers, result.map(|source| _source(&source)))
}

pub async fn backup_suggestions(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { pipeline(&state)?.backup.suggestions().await }.await;
    reply(
        &headers,
        result.map(|items| BackupSuggestionsResponse {
            items: items.iter().map(_suggestion).collect(),
        }),
    )
}

/// "Revisar": every folder listed so far stops being new.
pub async fn acknowledge_backup_suggestions(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { pipeline(&state)?.backup.acknowledge_suggestions().await }.await;
    reply(
        &headers,
        result.map(|acknowledged| BackupSuggestionsAckResponse {
            acknowledged: acknowledged as i64,
        }),
    )
}

pub async fn get_backup_policy(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async { pipeline(&state)?.backup.get_policy().await }.await;
    reply(&headers, result.map(|policy| _policy(&policy)))
}

pub async fn update_backup_policy(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<BackupPolicyPatchRequest>,
) -> Response {
    let result = async {
        pipeline(&state)?
            .backup
            .update_policy(bento_application::backup::UpdatePolicyOptions {
                paused: body.paused,
                pause_on_battery: body.pause_on_battery,
                bandwidth_limit_kbps: body.bandwidth_limit_kbps,
                camera_auto: body.camera_auto,
                include_videos: body.include_videos,
            })
            .await
    }
    .await;
    reply(&headers, result.map(|policy| _policy(&policy)))
}

pub async fn report_power(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<BackupPowerRequest>,
) -> Response {
    let result = async { pipeline(&state)?.backup.set_power(body.on_battery).await }.await;
    reply(&headers, result.map(|policy| _policy(&policy)))
}

/// Phone-backup header: pending work, what it waits for, today's progress, and media access.
pub async fn backup_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async {
        let components = pipeline(&state)?;
        let deferral = services::get_job_eligibility(&state.settings)?.current();
        let backlog = components.jobs.backlog(backup_claim_options(Some(deferral))).await?;
        let summary = components.backup.media_summary().await?;
        let pending = components.backup.pending_files().await? + backlog.remaining();
        let mut waiting = serde_json::Map::new();
        for reason in WaitReason::ALL {
            let count = backlog.deferred.get(&reason).copied().unwrap_or(0);
            waiting.insert(reason.as_str().to_string(), Value::from(count));
        }
        Ok::<_, DomainError>(BackupStatusResponse {
            pending,
            waiting,
            uploaded_today: summary.uploaded_today,
            last_backup_at: summary.last_backup_at,
            partial_access: summary.partial_access,
            location_access: summary.location_access,
        })
    }
    .await;
    reply(&headers, result)
}

fn backup_claim_options(deferral: Option<JobDeferral>) -> ClaimOptions {
    ClaimOptions {
        types: Some(_BACKUP_JOB_TYPES.iter().copied().collect()),
        deferral,
    }
}

/// "Respaldar ahora": lifts the Wi-Fi rule for the current backlog (battery and thermal rules still apply).
pub async fn backup_run_now(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result = async {
        let components = pipeline(&state)?;
        SQLiteRunNowState::new(
            try_session_factory(&state.settings)?,
            std::sync::Arc::new(SystemClock::default()),
        )
        .request()?;
        components.backup.enqueue_scans_for_all(None, false).await?;
        components.backup.ensure_upload_job(0.0).await?;
        let backlog = components.jobs.backlog(backup_claim_options(None)).await?;
        let pending = components.backup.pending_files().await? + backlog.remaining();
        Ok::<_, DomainError>(BackupRunNowResponse {
            accepted: true,
            pending,
        })
    }
    .await;
    match result {
        Ok(response) => json_response(StatusCode::ACCEPTED, &response),
        Err(error) => error_response(&headers, &error),
    }
}

pub async fn free_up_space_preview(State(state): State<AppState>, query: QueryParams, headers: HeaderMap) -> Response {
    let source_id = query.string("source_id");
    let result = async {
        pipeline(&state)?
            .backup
            .free_up_space_preview(source_id.as_deref())
            .await
    }
    .await;
    reply(
        &headers,
        result.map(|preview| FreeUpSpacePreviewResponse {
            items: preview
                .items
                .iter()
                .map(|item| FreeUpSpaceItemResponse {
                    asset_id: item.asset_id.clone(),
                    media_id: item.media_id.clone(),
                    size_bytes: item.size_bytes,
                    space_id: item.space_id.clone(),
                })
                .collect(),
            total_bytes: preview.total_bytes(),
            count: preview.items.len() as i64,
        }),
    )
}

pub async fn free_up_space_confirm(
    State(state): State<AppState>,
    headers: HeaderMap,
    ValidJson(body): ValidJson<FreeUpSpaceConfirmRequest>,
) -> Response {
    let media_ids: Vec<String> = body
        .media_ids
        .iter()
        .filter_map(Value::as_str)
        .map(|item| item.chars().take(64).collect())
        .collect();
    let result = async { pipeline(&state)?.backup.free_up_space_confirm(&media_ids).await }.await;
    reply(
        &headers,
        result.map(|freed| FreeUpSpaceConfirmResponse { freed: freed as i64 }),
    )
}

pub fn _suggestion(item: &BackupSuggestion) -> BackupSuggestionResponse {
    BackupSuggestionResponse {
        path: item.path.clone(),
        label: item.label.clone(),
        kind: item.kind.as_str().to_string(),
        bucket_id: item.bucket_id.clone(),
        bucket_kind: item.bucket_kind.as_ref().map(|kind| kind.as_str().to_string()),
        count: item.count,
        size_bytes: item.size_bytes,
        recommended: item.recommended,
        is_new: item.is_new,
    }
}

pub fn _source(source: &BackupSource) -> BackupSourceResponse {
    BackupSourceResponse {
        id: source.id.clone(),
        space_id: source.space_id.clone(),
        kind: source.kind.as_str().to_string(),
        bucket_id: source.bucket_id.clone(),
        bucket_kind: source.bucket_kind.as_ref().map(|kind| kind.as_str().to_string()),
        path: source.path.clone(),
        label: source.label.clone(),
        enabled: source.enabled,
        state: source.state.as_str().to_string(),
        files_total: source.files_total,
        files_done: source.files_done,
        files_pending: source.files_pending,
        bytes_pending: source.bytes_pending,
        last_scan_at: source.last_scan_at,
        error: source.error_code.clone(),
        since_ms: source.since_ms,
        one_shot: source.one_shot,
        space_ended_files: source.space_ended_files,
    }
}

pub fn _policy(policy: &BackupPolicy) -> BackupPolicyResponse {
    BackupPolicyResponse {
        paused: policy.paused,
        pause_on_battery: policy.pause_on_battery,
        bandwidth_limit_kbps: policy.bandwidth_limit_kbps,
        on_battery: policy.on_battery,
        effective_paused: policy.effective_paused(),
        camera_auto: policy.camera_auto,
        include_videos: policy.include_videos,
    }
}

/// Unused helper kept for parity checks in tests: the Pydantic rendering of `last_*_at` fields.
pub fn render_datetime(moment: Option<&DateTime<Utc>>) -> Value {
    moment.map_or(Value::Null, |moment| Value::from(pydantic_datetime(moment)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse<T: serde::de::DeserializeOwned + Validate>(json: &str) -> Result<T, Vec<ValidationIssue>> {
        let value: T = serde_json::from_str(json).map_err(|_| Vec::new())?;
        let mut issues = Vec::new();
        value.validate(&mut issues);
        if issues.is_empty() { Ok(value) } else { Err(issues) }
    }

    #[test]
    fn create_request_defaults_and_limits() {
        let body: BackupSourceCreateRequest = parse(r#"{"path": "/home/a/Fotos"}"#).unwrap();
        assert_eq!(body.kind, "folder");
        assert!(!body.one_shot);
        let issues = parse::<BackupSourceCreateRequest>(r#"{"kind": "cloud"}"#).unwrap_err();
        assert_eq!(issues[0].type_, "literal_error");
        let issues = parse::<BackupSourceCreateRequest>(r#"{"path": ""}"#).unwrap_err();
        assert_eq!(issues[0].type_, "string_too_short");
        let issues = parse::<BackupSourceCreateRequest>(r#"{"since_ms": -1}"#).unwrap_err();
        assert_eq!(issues[0].type_, "greater_than_equal");
    }

    #[test]
    fn patch_distinguishes_absent_and_null_since() {
        let absent: BackupSourcePatchRequest = parse(r#"{"enabled": false}"#).unwrap();
        assert_eq!(absent.since_ms, None);
        let null: BackupSourcePatchRequest = parse(r#"{"since_ms": null}"#).unwrap();
        assert_eq!(null.since_ms, Some(None));
        let set: BackupSourcePatchRequest = parse(r#"{"since_ms": 1700000000000}"#).unwrap();
        assert_eq!(set.since_ms, Some(Some(1_700_000_000_000)));
    }

    #[test]
    fn policy_bandwidth_is_bounded() {
        let issues = parse::<BackupPolicyPatchRequest>(r#"{"bandwidth_limit_kbps": 1000001}"#).unwrap_err();
        assert_eq!(issues[0].type_, "less_than_equal");
    }

    #[test]
    fn confirm_accepts_at_most_10000_string_ids() {
        let issues = parse::<FreeUpSpaceConfirmRequest>(r#"{"media_ids": [1]}"#).unwrap_err();
        assert_eq!(issues[0].type_, "string_type");
        let ids = format!("{{\"media_ids\": [{}]}}", vec!["\"m\""; 10_001].join(","));
        assert_eq!(
            parse::<FreeUpSpaceConfirmRequest>(&ids).unwrap_err()[0].type_,
            "too_long"
        );
    }

    #[test]
    fn source_response_has_its_keys() {
        let response = BackupSourceResponse {
            id: "s".into(),
            space_id: "personal".into(),
            kind: "folder".into(),
            bucket_id: None,
            bucket_kind: None,
            path: "/p".into(),
            label: "p".into(),
            enabled: true,
            state: "scanning".into(),
            files_total: 0,
            files_done: 0,
            files_pending: 0,
            bytes_pending: 0,
            last_scan_at: None,
            error: None,
            since_ms: None,
            one_shot: false,
            space_ended_files: 0,
        };
        let value = serde_json::to_value(&response).unwrap();
        let keys: BTreeMap<_, _> = value.as_object().unwrap().iter().collect();
        assert_eq!(keys.len(), 18);
        assert_eq!(value["last_scan_at"], Value::Null);
    }
}
