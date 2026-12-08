import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type { Loose, Narrow, Override } from "./derive";
import type * as Api from "./generated/schema";

/** `JobStatus` (backend `StrEnum`, serialized as `str`). */
export type JobStatus = "queued" | "running" | "succeeded" | "failed" | "retrying";

/**
 * The job types the jobs page labels. The backend `JobType` has more (`account_reload`, `inbox_import`,
 * `remote_upload`, `backup_scan`, `backup_upload`, `trash_purge`, `cache_evict`, `sync_snapshot`, `pack_thumbnails`),
 * which reach the UI with a value outside this union (see the API types report in `api-integration.md`).
 */
export type JobType =
  | "thumbnail"
  | "metadata"
  | "ocr"
  | "embedding"
  | "pdf_thumbnail"
  | "video_thumbnail"
  | "reindex"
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

export type ReindexResponse = Loose<Api.ReindexResponse, "enqueued" | "job_ids">;

export function listJobs(params: ListJobsParams = {}, client: ApiClient = apiClient): Promise<JobsListResponse> {
  return client.request<JobsListResponse>("/jobs", { query: params });
}

export function retryJob(jobId: string, client: ApiClient = apiClient): Promise<JobRecord> {
  return client.request<JobRecord>(`/jobs/${encodeURIComponent(jobId)}/retry`, { method: "POST" });
}

export function enqueueReindex(client: ApiClient = apiClient): Promise<ReindexResponse> {
  return client.request<ReindexResponse>("/admin/reindex", { method: "POST" });
}
