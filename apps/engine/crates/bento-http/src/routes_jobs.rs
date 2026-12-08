//! Port of `bento/interfaces/http/routes_jobs.py`: the queue listing (with device wait reasons), retries and a full
//! reindex.

use std::collections::{HashMap, HashSet};

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use bento_adapters::jobs::sqlite_queue::job_class;
use bento_application::jobs::ListJobsQuery;
use bento_domain::errors::DomainError;
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_ports::jobs::{EnqueueOptions, JobQueuePort};

use crate::main_module::AppState;
use crate::routes_common::{_domain_error_response, _photo_details, _product_dependencies, _safe_limit};
use crate::routes_system::support::{isoformat, parse_query, respond};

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReindexResponse {
    pub enqueued: i64,
    pub job_ids: Vec<String>,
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

async fn enqueue_reindex(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let mut payload = Map::new();
    payload.insert("scope".to_owned(), json!("all"));
    let result = _product_dependencies(&state)
        .jobs_queue
        .enqueue(
            JobType::Reindex,
            4,
            payload,
            EnqueueOptions {
                asset_id: None,
                ..EnqueueOptions::default()
            },
        )
        .await
        .map(|job| ReindexResponse {
            enqueued: 1,
            job_ids: vec![job.id],
        });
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
