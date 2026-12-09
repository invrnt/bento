import type { ApiClient } from "./client";
import { apiClient } from "./client";

// `GET /work/summary` is new with the Rust engine and not in the OpenAPI snapshot yet; these shapes are hand-written
// from the contract in `docs/design/activity.md` until the generated schema carries them.

export const workGroupIds = [
  "smart_search",
  "uploads",
  "downloads",
  "text_extraction",
  "thumbnails",
  "sync",
  "trash",
] as const;

/** Background work grouped by what it is for, not by job type. */
export type WorkGroupId = (typeof workGroupIds)[number];

export type WorkHeadlineState = "idle" | "working" | "paused" | "attention";

export type WorkHeadline = {
  eta_seconds: number | null;
  group: WorkGroupId | null;
  state: WorkHeadlineState;
};

export type WorkGroupState = "active" | "idle" | "paused";

export type WorkGroup = {
  current_item: string | null;
  done: number;
  eta_seconds: number | null;
  id: WorkGroupId;
  rate_per_min: number | null;
  state: WorkGroupState;
  total: number;
};

/** A failed job, described by the file it was for; `job_id` is only used to retry it, never shown. */
export type WorkAttentionItem = {
  asset_id: string | null;
  can_retry: boolean;
  error_code: string;
  failed_at: string;
  file_name: string | null;
  group: WorkGroupId;
  job_id: string;
  message: string;
};

export type IndexRepairScope = "missing_only" | "all";

export type IndexRepair = {
  done: number;
  id: string;
  scope: IndexRepairScope;
  state: "queued" | "running";
  total: number;
};

export type WorkSummary = {
  attention: WorkAttentionItem[];
  groups: WorkGroup[];
  headline: WorkHeadline;
  paused: boolean;
  repair: IndexRepair | null;
  up_to_date: WorkGroupId[];
};

export function getWorkSummary(client: ApiClient = apiClient): Promise<WorkSummary> {
  return client.request<WorkSummary>("/work/summary");
}

/** Pauses every background group at once; there is no per-group pause. */
export function pauseWork(client: ApiClient = apiClient): Promise<WorkSummary> {
  return client.request<WorkSummary>("/work/pause", { method: "POST" });
}

export function resumeWork(client: ApiClient = apiClient): Promise<WorkSummary> {
  return client.request<WorkSummary>("/work/resume", { method: "POST" });
}
