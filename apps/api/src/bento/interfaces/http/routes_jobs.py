"""Jobs: the queue listing (with device wait reasons), retries and a full reindex."""

from __future__ import annotations

from fastapi import APIRouter, Request
from fastapi.responses import JSONResponse
from pydantic import BaseModel

from bento.application.jobs import ListJobsQuery
from bento.domain.errors import DomainError
from bento.domain.jobs import Job, JobType
from bento.interfaces.http.routes_common import (
    _domain_error_response,
    _photo_details,
    _product_dependencies,
    _safe_limit,
    _settings,
)

router = APIRouter()


class JobResponse(BaseModel):
    id: str
    type: str
    status: str
    priority: int
    attempts: int
    max_attempts: int
    asset_id: str | None
    error: str | None
    created_at: str
    updated_at: str
    # Queued jobs held back by device conditions (Android): `offline|thermal|battery|charging|wifi`.
    wait_reason: str | None = None


class JobsResponse(BaseModel):
    items: list[JobResponse]
    next_cursor: str | None


class ReindexResponse(BaseModel):
    enqueued: int
    job_ids: list[str]


@router.get("/jobs", response_model=JobsResponse)
async def list_jobs(
    request: Request,
    cursor: str | None = None,
    limit: int = 50,
) -> JobsResponse | JSONResponse:
    try:
        result = await _product_dependencies(request).jobs.list_jobs(
            ListJobsQuery(cursor=cursor, limit=_safe_limit(limit))
        )
        items = [_job_response(job) for job in result.items]
        reasons = _wait_reasons(request, result.items)
        for item in items:
            item.wait_reason = reasons.get(item.id)
        return JobsResponse(items=items, next_cursor=result.next_cursor)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.post("/jobs/{job_id}/retry", response_model=JobResponse)
async def retry_job(job_id: str, request: Request) -> JobResponse | JSONResponse:
    try:
        job = await _product_dependencies(request).jobs.retry_failed_job(job_id)
        return _job_response(job)
    except DomainError as exc:
        return _domain_error_response(request, exc)


@router.post("/admin/reindex", response_model=ReindexResponse)
async def enqueue_reindex(request: Request) -> ReindexResponse | JSONResponse:
    try:
        job = await _product_dependencies(request).jobs_queue.enqueue(
            type=JobType.REINDEX,
            priority=4,
            payload={"scope": "all"},
            asset_id=None,
        )
        return ReindexResponse(enqueued=1, job_ids=[job.id])
    except DomainError as exc:
        return _domain_error_response(request, exc)


def _wait_reasons(request: Request, jobs: tuple[Job, ...]) -> dict[str, str]:
    from bento.adapters.jobs.sqlite_queue import job_class
    from bento.domain.jobs import JobStatus
    from bento.infrastructure import services

    deferral = services.get_job_eligibility(_settings(request)).current()
    waiting = [job for job in jobs if job.status in {JobStatus.QUEUED, JobStatus.RETRYING}]
    if deferral.empty or not waiting:
        return {}
    videos = _photo_details(request).video_asset_ids([job.asset_id for job in waiting if job.asset_id])
    reasons: dict[str, str] = {}
    for job in waiting:
        reason = deferral.reasons.get(job_class(job, is_video=job.asset_id in videos))
        cutoff = deferral.wifi_override_before
        if reason is not None and not (reason.value == "wifi" and cutoff is not None and job.created_at <= cutoff):
            reasons[job.id] = reason.value
    return reasons


def _job_response(job: Job) -> JobResponse:
    return JobResponse(
        id=job.id,
        type=job.type.value,
        status=job.status.value,
        priority=job.priority,
        attempts=job.attempts,
        max_attempts=job.max_attempts,
        asset_id=job.asset_id,
        error=job.error,
        created_at=job.created_at.isoformat(),
        updated_at=job.updated_at.isoformat(),
    )
