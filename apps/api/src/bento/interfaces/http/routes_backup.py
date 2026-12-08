from __future__ import annotations

from datetime import datetime
from typing import Literal

from fastapi import APIRouter, Request
from fastapi.responses import JSONResponse
from pydantic import BaseModel, Field

from bento.application.backup import UNSET
from bento.domain.backup import BackupPolicy, BackupSource, BackupSuggestion
from bento.domain.errors import BackupSourceInvalidError, DomainError
from bento.domain.jobs import JobType
from bento.domain.spaces import PERSONAL_SPACE_ID, resolve_space
from bento.interfaces.http.routes_content import error_response, pipeline

router = APIRouter()
_BACKUP_JOB_TYPES = frozenset({JobType.BACKUP_SCAN, JobType.BACKUP_UPLOAD, JobType.REMOTE_UPLOAD})
_MAX_SINCE_MS = 10**15


# Requests ------------------------------------------------------------------------------------------


class BackupSourceCreateRequest(BaseModel):
    kind: Literal["folder", "media_store"] = "folder"
    path: str | None = Field(default=None, min_length=1, max_length=4096)
    bucket_id: str | None = Field(default=None, min_length=1, max_length=64)
    label: str | None = Field(default=None, max_length=255)
    since_ms: int | None = Field(default=None, ge=0, le=_MAX_SINCE_MS)
    one_shot: bool = False
    space_id: str | None = Field(default=None, max_length=64)
    """The space new files go to; only `personal` until shared spaces ship."""


class BackupImportOnceRequest(BaseModel):
    path: str = Field(min_length=1, max_length=4096)
    label: str | None = Field(default=None, max_length=255)


class BackupSourcePatchRequest(BaseModel):
    enabled: bool | None = None
    label: str | None = Field(default=None, max_length=255)
    # Present with null = back up everything again; absent = unchanged.
    since_ms: int | None = Field(default=None, ge=0, le=_MAX_SINCE_MS)
    space_id: str | None = Field(default=None, max_length=64)


class BackupPolicyPatchRequest(BaseModel):
    paused: bool | None = None
    pause_on_battery: bool | None = None
    bandwidth_limit_kbps: int | None = Field(default=None, ge=0, le=1_000_000)
    camera_auto: bool | None = None
    include_videos: bool | None = None


class BackupPowerRequest(BaseModel):
    on_battery: bool


class FreeUpSpaceConfirmRequest(BaseModel):
    media_ids: list[str] = Field(max_length=10_000)


# Responses -----------------------------------------------------------------------------------------


class BackupSourceResponse(BaseModel):
    id: str
    space_id: str = PERSONAL_SPACE_ID
    kind: str
    bucket_id: str | None
    bucket_kind: str | None
    path: str
    label: str
    enabled: bool
    state: str
    files_total: int
    files_done: int
    files_pending: int
    bytes_pending: int
    last_scan_at: datetime | None
    error: str | None
    since_ms: int | None
    one_shot: bool


class BackupSourcesResponse(BaseModel):
    items: list[BackupSourceResponse]


class BackupSuggestionResponse(BaseModel):
    path: str
    label: str
    kind: str
    bucket_id: str | None = None
    bucket_kind: str | None = None
    count: int | None = None
    size_bytes: int | None = None
    recommended: bool = False
    is_new: bool = False


class BackupSuggestionsResponse(BaseModel):
    items: list[BackupSuggestionResponse]


class BackupSuggestionsAckResponse(BaseModel):
    acknowledged: int


class BackupPolicyResponse(BaseModel):
    paused: bool
    pause_on_battery: bool
    bandwidth_limit_kbps: int
    on_battery: bool
    effective_paused: bool
    camera_auto: bool
    include_videos: bool


class BackupStatusResponse(BaseModel):
    pending: int
    waiting: dict[str, int]
    uploaded_today: int
    last_backup_at: datetime | None
    partial_access: bool
    location_access: bool


class BackupRemovedResponse(BaseModel):
    removed: bool


class BackupRunNowResponse(BaseModel):
    accepted: bool
    pending: int


class FreeUpSpaceItemResponse(BaseModel):
    asset_id: str
    media_id: str
    size_bytes: int


class FreeUpSpacePreviewResponse(BaseModel):
    items: list[FreeUpSpaceItemResponse]
    total_bytes: int
    count: int


class FreeUpSpaceConfirmResponse(BaseModel):
    freed: int


# Routes --------------------------------------------------------------------------------------------


@router.get("/backup/sources", response_model=BackupSourcesResponse)
async def list_backup_sources(request: Request) -> BackupSourcesResponse | JSONResponse:
    try:
        sources = await pipeline(request).backup.list_sources()
        return BackupSourcesResponse(items=[_source(source) for source in sources])
    except DomainError as exc:
        return error_response(request, exc)


@router.post("/backup/sources", response_model=BackupSourceResponse)
async def add_backup_source(request: Request, body: BackupSourceCreateRequest) -> BackupSourceResponse | JSONResponse:
    try:
        resolve_space(body.space_id)
        backup = pipeline(request).backup
        if body.kind == "media_store":
            if not body.bucket_id:
                raise BackupSourceInvalidError("invalid_bucket")
            return _source(await backup.add_media_source(body.bucket_id, body.label, since_ms=body.since_ms))
        if not body.path:
            raise BackupSourceInvalidError("invalid_path")
        return _source(await backup.add_source(body.path, body.label, since_ms=body.since_ms, one_shot=body.one_shot))
    except DomainError as exc:
        return error_response(request, exc)


@router.post("/backup/import-once", response_model=BackupSourceResponse)
async def import_folder_once(request: Request, body: BackupImportOnceRequest) -> BackupSourceResponse | JSONResponse:
    """ "Importar una carpeta una vez": uploads a folder without watching it; the source goes away when done."""
    try:
        return _source(await pipeline(request).backup.import_once(body.path, body.label))
    except DomainError as exc:
        return error_response(request, exc)


@router.patch("/backup/sources/{source_id}", response_model=BackupSourceResponse)
async def update_backup_source(
    source_id: str, request: Request, body: BackupSourcePatchRequest
) -> BackupSourceResponse | JSONResponse:
    try:
        resolve_space(body.space_id)
        since = body.since_ms if "since_ms" in body.model_fields_set else UNSET
        source = await pipeline(request).backup.update_source(
            source_id, enabled=body.enabled, label=body.label, since_ms=since
        )
        return _source(source)
    except DomainError as exc:
        return error_response(request, exc)


@router.delete("/backup/sources/{source_id}", response_model=BackupRemovedResponse)
async def remove_backup_source(source_id: str, request: Request) -> BackupRemovedResponse | JSONResponse:
    try:
        await pipeline(request).backup.remove_source(source_id)
        return BackupRemovedResponse(removed=True)
    except DomainError as exc:
        return error_response(request, exc)


@router.post("/backup/sources/{source_id}/scan", response_model=BackupSourceResponse)
async def scan_backup_source(source_id: str, request: Request) -> BackupSourceResponse | JSONResponse:
    try:
        return _source(await pipeline(request).backup.request_scan(source_id))
    except DomainError as exc:
        return error_response(request, exc)


@router.get("/backup/suggestions", response_model=BackupSuggestionsResponse)
async def backup_suggestions(request: Request) -> BackupSuggestionsResponse | JSONResponse:
    try:
        items = await pipeline(request).backup.suggestions()
        return BackupSuggestionsResponse(items=[_suggestion(item) for item in items])
    except DomainError as exc:
        return error_response(request, exc)


@router.post("/backup/suggestions/ack", response_model=BackupSuggestionsAckResponse)
async def acknowledge_backup_suggestions(request: Request) -> BackupSuggestionsAckResponse | JSONResponse:
    """ "Revisar": every folder listed so far stops being new."""
    try:
        return BackupSuggestionsAckResponse(acknowledged=await pipeline(request).backup.acknowledge_suggestions())
    except DomainError as exc:
        return error_response(request, exc)


@router.get("/backup/policy", response_model=BackupPolicyResponse)
async def get_backup_policy(request: Request) -> BackupPolicyResponse | JSONResponse:
    try:
        return _policy(await pipeline(request).backup.get_policy())
    except DomainError as exc:
        return error_response(request, exc)


@router.patch("/backup/policy", response_model=BackupPolicyResponse)
async def update_backup_policy(request: Request, body: BackupPolicyPatchRequest) -> BackupPolicyResponse | JSONResponse:
    try:
        policy = await pipeline(request).backup.update_policy(
            paused=body.paused,
            pause_on_battery=body.pause_on_battery,
            bandwidth_limit_kbps=body.bandwidth_limit_kbps,
            camera_auto=body.camera_auto,
            include_videos=body.include_videos,
        )
        return _policy(policy)
    except DomainError as exc:
        return error_response(request, exc)


@router.post("/backup/power", response_model=BackupPolicyResponse)
async def report_power(request: Request, body: BackupPowerRequest) -> BackupPolicyResponse | JSONResponse:
    try:
        return _policy(await pipeline(request).backup.set_power(on_battery=body.on_battery))
    except DomainError as exc:
        return error_response(request, exc)


@router.get("/backup/status", response_model=BackupStatusResponse)
async def backup_status(request: Request) -> BackupStatusResponse | JSONResponse:
    """Phone-backup header: pending work, what it waits for, today's progress, and media access."""
    try:
        from bento.domain.device import WaitReason
        from bento.infrastructure import services

        components = pipeline(request)
        settings = request.app.state.settings
        backlog = await components.jobs.backlog(
            types=_BACKUP_JOB_TYPES, deferral=services.get_job_eligibility(settings).current()
        )
        summary = await components.backup.media_summary()
        last = summary["last_backup_at"]
        return BackupStatusResponse(
            pending=await components.backup.pending_files() + backlog.remaining,
            waiting={reason.value: backlog.deferred.get(reason, 0) for reason in WaitReason},
            uploaded_today=int(summary["uploaded_today"]),  # type: ignore[call-overload]
            last_backup_at=last if isinstance(last, datetime) else None,
            partial_access=bool(summary["partial_access"]),
            location_access=bool(summary["location_access"]),
        )
    except DomainError as exc:
        return error_response(request, exc)


@router.post("/backup/run-now", status_code=202, response_model=BackupRunNowResponse)
async def backup_run_now(request: Request) -> BackupRunNowResponse | JSONResponse:
    """ "Respaldar ahora": lifts the Wi-Fi rule for the current backlog (battery and thermal rules still apply)."""
    try:
        from bento.adapters.db.clock import SystemClock
        from bento.adapters.device_state import SQLiteRunNowState
        from bento.infrastructure.db.engine import create_app_session_factory

        components = pipeline(request)
        SQLiteRunNowState(create_app_session_factory(request.app.state.settings), SystemClock()).request()
        await components.backup.enqueue_scans_for_all()
        await components.backup.ensure_upload_job()
        backlog = await components.jobs.backlog(types=_BACKUP_JOB_TYPES)
        return BackupRunNowResponse(accepted=True, pending=await components.backup.pending_files() + backlog.remaining)
    except DomainError as exc:
        return error_response(request, exc)


@router.get("/backup/free-up-space/preview", response_model=FreeUpSpacePreviewResponse)
async def free_up_space_preview(
    request: Request, source_id: str | None = None
) -> FreeUpSpacePreviewResponse | JSONResponse:
    try:
        preview = await pipeline(request).backup.free_up_space_preview(source_id)
        return FreeUpSpacePreviewResponse(
            items=[
                FreeUpSpaceItemResponse(asset_id=item.asset_id, media_id=item.media_id, size_bytes=item.size_bytes)
                for item in preview.items
            ],
            total_bytes=preview.total_bytes,
            count=len(preview.items),
        )
    except DomainError as exc:
        return error_response(request, exc)


@router.post("/backup/free-up-space/confirm", response_model=FreeUpSpaceConfirmResponse)
async def free_up_space_confirm(
    request: Request, body: FreeUpSpaceConfirmRequest
) -> FreeUpSpaceConfirmResponse | JSONResponse:
    try:
        freed = await pipeline(request).backup.free_up_space_confirm(tuple(str(item)[:64] for item in body.media_ids))
        return FreeUpSpaceConfirmResponse(freed=freed)
    except DomainError as exc:
        return error_response(request, exc)


def _suggestion(item: BackupSuggestion) -> BackupSuggestionResponse:
    return BackupSuggestionResponse(
        path=item.path,
        label=item.label,
        kind=item.kind.value,
        bucket_id=item.bucket_id,
        bucket_kind=item.bucket_kind.value if item.bucket_kind is not None else None,
        count=item.count,
        size_bytes=item.size_bytes,
        recommended=item.recommended,
        is_new=item.is_new,
    )


def _source(source: BackupSource) -> BackupSourceResponse:
    return BackupSourceResponse(
        id=source.id,
        space_id=source.space_id,
        kind=source.kind.value,
        bucket_id=source.bucket_id,
        bucket_kind=source.bucket_kind.value if source.bucket_kind is not None else None,
        path=source.path,
        label=source.label,
        enabled=source.enabled,
        state=source.state.value,
        files_total=source.files_total,
        files_done=source.files_done,
        files_pending=source.files_pending,
        bytes_pending=source.bytes_pending,
        last_scan_at=source.last_scan_at,
        error=source.error_code,
        since_ms=source.since_ms,
        one_shot=source.one_shot,
    )


def _policy(policy: BackupPolicy) -> BackupPolicyResponse:
    return BackupPolicyResponse(
        paused=policy.paused,
        pause_on_battery=policy.pause_on_battery,
        bandwidth_limit_kbps=policy.bandwidth_limit_kbps,
        on_battery=policy.on_battery,
        effective_paused=policy.effective_paused,
        camera_auto=policy.camera_auto,
        include_videos=policy.include_videos,
    )
