import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type { Loose, Narrow, Override } from "./derive";
import type * as Api from "./generated/schema";
import type { IndexRepairScope } from "./work";

/** `JobStatus` (backend `StrEnum`, serialized as `str`). */
export type JobStatus = "queued" | "running" | "succeeded" | "failed" | "retrying";

/**
 * The job types the jobs page labels. The backend `JobType` has more (`account_reload`, `inbox_import`,
 * `remote_upload`, `backup_scan`, `backup_upload`, `trash_purge`, `cache_evict`, `sync_snapshot`, `pack_thumbnails`,
 * `video_playback`, `space_rekey`, `space_unmount`, `space_transfer`), which reach the UI with a value outside this
 * union.
 */
export type JobType =
  | "thumbnail"
  | "metadata"
  | "ocr"
  | "embedding"
  | "pdf_thumbnail"
  | "video_thumbnail"
  | "reindex"
  | "takeout_import"
  | "telegram_import"
  | "journal_export"
  | "model_download"
  | "reembed"
  | "text_extract";

/** `JobResponse` without `wait_reason`; `asset_id` and `error` are optional for fixtures. */
export type JobRecord = Narrow<
  Omit<Api.JobResponse, "wait_reason">,
  { asset_id?: string | null; error?: string | null; status: JobStatus; type: JobType }
>;

// `JobRecord` drops `wait_reason`, so the items are not a narrowing of `JobResponse[]`.
export type JobsListResponse = Override<Api.JobsResponse, { items: JobRecord[]; next_cursor?: string | null }>;

export type ListJobsParams = {
  cursor?: string | null;
  limit?: number;
};

// `repair_id` and `created` come with the Rust engine's idempotent repair and are not in the OpenAPI snapshot yet.
export type ReindexResponse = Override<
  Loose<Api.ReindexResponse, "enqueued" | "job_ids">,
  { created?: boolean; repair_id?: string | null }
>;

export type ReindexEstimate = {
  estimated_seconds: number | null;
  files: number;
  scope: IndexRepairScope;
};

export type CancelRepairResponse = { cancelled_jobs: number };

export function listJobs(params: ListJobsParams = {}, client: ApiClient = apiClient): Promise<JobsListResponse> {
  return client.request<JobsListResponse>("/jobs", { query: params });
}

export function retryJob(jobId: string, client: ApiClient = apiClient): Promise<JobRecord> {
  return client.request<JobRecord>(`/jobs/${encodeURIComponent(jobId)}/retry`, { method: "POST" });
}

/** Starts (or joins) an index repair. Idempotent: a repair already running is returned with `created: false`. */
export function startIndexRepair(scope: IndexRepairScope, client: ApiClient = apiClient): Promise<ReindexResponse> {
  return client.request<ReindexResponse>("/admin/reindex", { body: { scope }, method: "POST" });
}

export function getReindexEstimate(scope: IndexRepairScope, client: ApiClient = apiClient): Promise<ReindexEstimate> {
  return client.request<ReindexEstimate>("/admin/reindex/estimate", { query: { scope } });
}

export function cancelIndexRepair(repairId: string, client: ApiClient = apiClient): Promise<CancelRepairResponse> {
  return client.request<CancelRepairResponse>(`/admin/reindex/${encodeURIComponent(repairId)}/cancel`, {
    method: "POST",
  });
}
