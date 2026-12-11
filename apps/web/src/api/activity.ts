import type { ApiClient } from "./client";
import { apiClient } from "./client";

// `GET /activity` returns an untyped dict (no `response_model`), so the OpenAPI snapshot has no schema for these
// shapes; they stay hand-written until the backend declares one (`docs/architecture/api-integration.md`).

export type ActivitySummary =
  | "up_to_date"
  | "uploading"
  | "downloading"
  | "syncing"
  | "paused"
  | "offline"
  | "attention";

export type TransferStats = {
  active: number;
  bytes_done: number;
  bytes_total: number;
  eta_seconds: number | null;
  /** Live upload speed (bytes/s) when the API process is the uploader (Android); null on desktop and for downloads. */
  bytes_per_second?: number | null;
  /** Original uploads of the current batch that reached the remote; downloads report 0. */
  files_done?: number;
  /** Files in the current batch: uploaded + uploading + queued + not yet prepared; downloads report 0. */
  files_total?: number;
  queued: number;
};

export type AttentionKind =
  | "upload_failed"
  | "sync_error"
  | "flood_wait"
  | "recovery_kit"
  | "inbox_failed"
  | "new_device"
  | "device_removed"
  | "clock_skew"
  | "worker_failed";

export type AttentionAction = "retry" | "open_settings" | "save_recovery_kit" | "open_devices" | "none";

export type AttentionItem = {
  action: AttentionAction;
  id: string;
  kind: AttentionKind;
  params: Record<string, unknown>;
  title_key: string;
};

export type Activity = {
  attention: AttentionItem[];
  downloads: TransferStats;
  /** The backup is paused only because the computer runs on battery ("Pause on battery"); absent on older engines. */
  paused_on_battery?: boolean;
  summary: ActivitySummary;
  uploads: TransferStats;
};

export function getActivity(client: ApiClient = apiClient): Promise<Activity> {
  return client.request<Activity>("/activity");
}
