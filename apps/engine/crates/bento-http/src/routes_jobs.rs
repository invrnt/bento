//! Port of `bento/interfaces/http/routes_jobs.py`: the queue listing (with device wait reasons), retries and a full
//! reindex. Rust engine only: Activity (`/work/summary`, `/work/pause`, `/work/resume`) and repairs (idempotent
//! `/admin/reindex`, its estimate and cancel); contract `docs/api/jobs-events-contract.md` §Activity.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use bento_adapters::db::clock::SystemClock;
use bento_adapters::jobs::sqlite_queue::job_class;
use bento_adapters::jobs::{SQLiteJobQueue, SQLiteWorkPause, SQLiteWorkStats};
use bento_adapters::media::SQLiteBlobRefCatalog;
use bento_adapters::models::sqlite_status::SQLiteSmartSearchStatusRepository;
use bento_adapters::ocr::SQLiteOCRCompletionStore;
use bento_adapters::repositories::{SQLiteAssetRepository, SqlAssetSourceRepository};
use bento_adapters::search::sqlite_vec::{SQLiteVecSearchIndex, SQLiteVecSearchIndexOptions};
use bento_application::indexing::Flag;
use bento_application::indexing::reindex::{ReindexOptions, ReindexService};
use bento_application::jobs::ListJobsQuery;
use bento_application::work::{RepairEstimate, WorkService, WorkSummary};
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobStatus, JobType, RepairScope, WorkGroup};
use bento_infrastructure::settings::{live_embeddings_provider, live_index_peer_assets};
use bento_ports::repositories::ClockPort;

use crate::main_module::AppState;
use crate::routes_common::{_domain_error_response, _photo_details, _product_dependencies, _safe_limit};
use crate::routes_content::pipeline;
use crate::routes_system::support::{isoformat, parse_body, parse_query, respond, try_app_cached};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobResponse {
    pub id: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub status: String,
    pub priority: i64,
    pub attempts: i64,
    pub max_attempts: i64,
    pub asset_id: Option<String>,
    pub error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    /// Queued jobs held back by device conditions (Android): `offline|thermal|battery|charging|wifi`.
    pub wait_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobsResponse {
    pub items: Vec<JobResponse>,
    pub next_cursor: Option<String>,
}

/// `enqueued`/`job_ids` as before; `repair_id` names the repair and `created` is false when one of the same scope was
/// already queued or running (nothing new was queued then).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReindexResponse {
    pub enqueued: i64,
    pub job_ids: Vec<String>,
    pub repair_id: String,
    pub created: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct ReindexRequest {
    scope: Option<RepairScope>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct EstimateParams {
    scope: Option<RepairScope>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CancelRepairResponse {
    pub cancelled_jobs: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct JobsParams {
    cursor: Option<String>,
    limit: Option<i64>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/jobs", get(list_jobs))
        .route("/jobs/{job_id}/retry", post(retry_job))
        .route("/admin/reindex", post(enqueue_reindex))
        .route("/admin/reindex/estimate", get(estimate_reindex))
        .route("/admin/reindex/{repair_id}/cancel", post(cancel_reindex))
        .route("/work/summary", get(work_summary))
        .route("/work/pause", post(pause_work))
        .route("/work/resume", post(resume_work))
}

/// The Activity service, built once per app.
pub fn work_service(state: &AppState) -> Result<Arc<WorkService>, DomainError> {
    try_app_cached(state, || {
        let settings = state.settings.clone();
        let db = state.services.database.clone();
        let clock: Arc<dyn ClockPort> = Arc::new(SystemClock);
        let jobs = Arc::new(SQLiteJobQueue::new(db.clone(), clock.clone()));
        let vectors = Arc::new(SQLiteVecSearchIndex::new(
            db.clone(),
            clock.clone(),
            SQLiteVecSearchIndexOptions::default(),
        )?);
        let ocr_on = settings.ocr_provider.as_str() != "disabled";
        let ocr_enabled: Flag = Arc::new(move || ocr_on);
        let provider = live_embeddings_provider(&settings);
        let embeddings_enabled: Flag = Arc::new(move || provider() != "disabled");
        let reindex = ReindexService::new(
            Arc::new(SQLiteAssetRepository::new(db.clone())),
            jobs.clone(),
            jobs.clone(),
            ocr_enabled,
            embeddings_enabled,
            ReindexOptions {
                spaces: Some(vectors.clone()),
                vectors: Some(vectors),
                source_kinds: Some(Arc::new(SqlAssetSourceRepository::new(db.clone()))),
                ocr_status: Some(Arc::new(SQLiteOCRCompletionStore::new(db.clone()))),
                blob_refs: Some(Arc::new(SQLiteBlobRefCatalog::new(db.clone(), clock.clone()))),
                allow_peer_assets: live_index_peer_assets(&settings),
                ..Default::default()
            },
        );
        let mut service = WorkService::new(
            Arc::new(SQLiteWorkStats::new(db.clone(), clock.clone())),
            Arc::new(SQLiteWorkPause::new(db.clone())),
            jobs,
            clock.clone(),
        );
        service.smart_search = Some(Arc::new(SQLiteSmartSearchStatusRepository::new(db, clock)));
        service.reindex = Some(Arc::new(reindex));
        Ok::<_, DomainError>(service)
    })
}

/// Uploads/downloads get their byte counts from the transfer meter (`GET /api/activity`); best effort.
async fn with_transfers(state: &AppState, mut summary: WorkSummary) -> WorkSummary {
    let Ok(activity) = async { pipeline(state)?.activity.current().await }.await else {
        return summary;
    };
    for group in summary.groups.iter_mut() {
        let stats = match group.id {
            WorkGroup::Uploads => &activity.uploads,
            WorkGroup::Downloads => &activity.downloads,
            _ => continue,
        };
        if stats.bytes_total > 0 {
            group.bytes_done = Some(stats.bytes_done.min(stats.bytes_total).max(0));
            group.bytes_total = Some(stats.bytes_total);
        }
    }
    summary
}

async fn work_summary(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result: Result<WorkSummary, DomainError> = async {
        let summary = work_service(&state)?.summary().await?;
        Ok(with_transfers(&state, summary).await)
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

async fn pause_work(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let result: Result<WorkSummary, DomainError> = async {
        let summary = work_service(&state)?.pause().await?;
        Ok(with_transfers(&state, summary).await)
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

async fn resume_work(State(state): State<AppState>, headers: HeaderMap) -> Response {
    // The worker reads the flag before each claim, so it resumes within its idle poll (1 s).
    let result: Result<WorkSummary, DomainError> = async {
        let summary = work_service(&state)?.resume().await?;
        Ok(with_transfers(&state, summary).await)
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

async fn estimate_reindex(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let params: EstimateParams = match parse_query(&uri) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let scope = params.scope.unwrap_or(RepairScope::MissingOnly);
    let result: Result<RepairEstimate, DomainError> = async { work_service(&state)?.estimate(scope).await }.await;
    respond(result, |error| _domain_error_response(&headers, error))
}

async fn cancel_reindex(State(state): State<AppState>, Path(repair_id): Path<String>, headers: HeaderMap) -> Response {
    let result = async {
        let cancelled_jobs = work_service(&state)?.cancel_repair(&repair_id).await?;
        Ok::<_, DomainError>(CancelRepairResponse { cancelled_jobs })
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

async fn list_jobs(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let params: JobsParams = match parse_query(&uri) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let result = async {
        let result = _product_dependencies(&state)
            .jobs
            .list_jobs(&ListJobsQuery {
                cursor: params.cursor.clone(),
                limit: _safe_limit(params.limit.unwrap_or(50)),
            })
            .await?;
        let mut items: Vec<JobResponse> = result.items.iter().map(_job_response).collect();
        let reasons = _wait_reasons(&state, &result.items)?;
        for item in items.iter_mut() {
            item.wait_reason = reasons.get(&item.id).cloned();
        }
        Ok::<_, DomainError>(JobsResponse {
            items,
            next_cursor: result.next_cursor.clone(),
        })
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

async fn retry_job(State(state): State<AppState>, Path(job_id): Path<String>, headers: HeaderMap) -> Response {
    let result = _product_dependencies(&state)
        .jobs
        .retry_failed_job(&job_id)
        .await
        .map(|job| _job_response(&job));
    respond(result, |error| _domain_error_response(&headers, error))
}

/// Body (optional): `{"scope": "missing_only" | "all"}`; no body means `all` (the Python behaviour).
async fn enqueue_reindex(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let request: ReindexRequest = if body.iter().all(u8::is_ascii_whitespace) {
        ReindexRequest::default()
    } else {
        match parse_body(&body) {
            Ok(request) => request,
            Err(response) => return response,
        }
    };
    let scope = request.scope.unwrap_or(RepairScope::All);
    let result = async {
        let started = work_service(&state)?.reindex(scope).await?;
        Ok::<_, DomainError>(ReindexResponse {
            enqueued: i64::from(started.created),
            job_ids: vec![started.repair_id.clone()],
            repair_id: started.repair_id,
            created: started.created,
        })
    }
    .await;
    respond(result, |error| _domain_error_response(&headers, error))
}

/// Why each queued/retrying job is held back now (device conditions), by job id; empty off Android.
pub fn _wait_reasons(state: &AppState, jobs: &[Job]) -> Result<HashMap<String, String>, DomainError> {
    let deferral = state.services.job_eligibility.current();
    let waiting: Vec<&Job> = jobs
        .iter()
        .filter(|job| matches!(job.status, JobStatus::Queued | JobStatus::Retrying))
        .collect();
    if deferral.empty() || waiting.is_empty() {
        return Ok(HashMap::new());
    }
    let asset_ids: Vec<String> = waiting.iter().filter_map(|job| job.asset_id.clone()).collect();
    let videos: HashSet<String> = _photo_details(state)?
        .video_asset_ids(&asset_ids)?
        .into_iter()
        .collect();
    let mut reasons = HashMap::new();
    for job in waiting {
        let is_video = job.asset_id.as_ref().is_some_and(|asset_id| videos.contains(asset_id));
        let Some(reason) = deferral.reasons.get(&job_class(job, is_video)) else {
            continue;
        };
        let lifted = reason.as_str() == "wifi"
            && deferral
                .wifi_override_before
                .as_ref()
                .is_some_and(|cutoff| job.created_at <= *cutoff);
        if !lifted {
            reasons.insert(job.id.clone(), reason.as_str().to_owned());
        }
    }
    Ok(reasons)
}

pub fn _job_response(job: &Job) -> JobResponse {
    JobResponse {
        id: job.id.clone(),
        type_: job.type_.as_str().to_owned(),
        status: job.status.as_str().to_owned(),
        priority: job.priority,
        attempts: job.attempts,
        max_attempts: job.max_attempts,
        asset_id: job.asset_id.clone(),
        error: job.error.clone(),
        created_at: isoformat(&job.created_at),
        updated_at: isoformat(&job.updated_at),
        wait_reason: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    #[test]
    fn job_response_mirrors_the_python_fields() {
        let now = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        let job = Job {
            id: "job-1".to_owned(),
            type_: JobType::Reindex,
            status: JobStatus::Queued,
            priority: 4,
            payload: Map::new(),
            attempts: 0,
            max_attempts: 3,
            created_at: now,
            updated_at: now,
            asset_id: None,
            locked_by: None,
            locked_at: None,
            run_after: None,
            error: None,
            abandoned: 0,
        };
        let value = serde_json::to_value(_job_response(&job)).unwrap();
        assert_eq!(value["type"], "reindex");
        assert_eq!(value["status"], "queued");
        assert_eq!(value["created_at"], "2026-01-02T03:04:05+00:00");
        assert!(value["wait_reason"].is_null());
        let _: Value = value;
    }
}
