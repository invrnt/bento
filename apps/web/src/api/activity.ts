import type { ApiClient } from "./client";
import { apiClient } from "./client";

// `GET /activity` returns an untyped dict (no `response_model`), so the OpenAPI snapshot has no schema for these
// shapes; they stay hand-written until the backend declares one.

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
  /** Live upload speed (bytes/s) over the last 10 s; null when unknown and for downloads, 0 when nothing moved. */
  bytes_per_second?: number | null;
  /** Bytes sent and size of the file going up now, when exactly one is in flight. */
  current_bytes_done?: number | null;
  current_bytes_total?: number | null;
  /** Seconds since an upload last started, sent bytes or finished; null when unknown. */
  seconds_since_progress?: number | null;
  /** Seconds left of a Telegram wait (flood wait) holding the uploads back; null when nothing waits. */
  wait_seconds?: number | null;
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
  | "worker_failed"
  | "space_join_request"
  | "space_joined"
  | "space_member_joined"
  | "space_removed"
  | "space_closed"
  | "space_bulk_trash"
  | "space_key_changed"
  | "space_keys_unreadable";

export type AttentionAction =
  | "retry"
  | "open_settings"
  | "save_recovery_kit"
  | "open_devices"
  | "open_space"
  | "open_space_people"
  | "open_space_trash"
  | "dismiss_space"
  | "none";

export type AttentionItem = {
  action: AttentionAction;
  id: string;
  kind: AttentionKind;
  params: Record<string, unknown>;
  title_key: string;
};

export type TelegramSendState = "preparing" | "sending" | "failed";

/** A file going out to a Telegram chat for the first time (later sends reuse Telegram's copy and are instant). */
export type TelegramSend = {
  asset_id: string;
  bytes_done: number;
  bytes_total: number;
  error_code: string | null;
  filename: string;
  id: string;
  state: TelegramSendState;
};

export type Activity = {
  attention: AttentionItem[];
  downloads: TransferStats;
  /** The backup is paused only because the computer runs on battery ("Pause on battery"); absent on older engines. */
  paused_on_battery?: boolean;
  summary: ActivitySummary;
  /** Sends to Telegram in flight, and failed ones for a few minutes; absent on older engines. */
  telegram_sends?: TelegramSend[];
  uploads: TransferStats;
};

export function getActivity(client: ApiClient = apiClient): Promise<Activity> {
  return client.request<Activity>("/activity");
}
