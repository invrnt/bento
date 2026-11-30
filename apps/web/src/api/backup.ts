import { apiClient } from "./client";
import type { ApiClient } from "./client";

export type BackupSourceState = "idle" | "scanning" | "uploading" | "paused" | "error";

export type BackupSource = {
  bytes_pending: number;
  enabled: boolean;
  error: string | null;
  files_done: number;
  files_pending: number;
  files_total: number;
  id: string;
  label: string;
  last_scan_at: string | null;
  /** Desktop "Importar una carpeta una vez": scanned once, then removed (files kept). */
  one_shot?: boolean;
  path: string;
  /** Epoch ms; older items are skipped. */
  since_ms?: number | null;
  state: BackupSourceState;
};

/** `BucketKind` (contract §1.2). */
export type BackupBucketKind =
  | "camera"
  | "screenshots"
  | "screen_recordings"
  | "messaging"
  | "downloads"
  | "apps"
  | "other";

export type BackupSuggestion = {
  bucket_kind?: BackupBucketKind | null;
  /** Bucket first seen after the last `ackSuggestions()`. */
  is_new?: boolean;
  kind: "pictures" | "documents" | "desktop" | "downloads";
  label: string;
  path: string;
  recommended?: boolean;
  size_bytes?: number | null;
};

export type BackupPolicy = {
  bandwidth_limit_kbps: number;
  effective_paused: boolean;
  on_battery: boolean;
  pause_on_battery: boolean;
  paused: boolean;
  /** Auto-enable future camera buckets. */
  camera_auto?: boolean;
  include_videos?: boolean;
};

export function listBackupSources(client: ApiClient = apiClient): Promise<{ items: BackupSource[] }> {
  return client.request<{ items: BackupSource[] }>("/backup/sources");
}

export function addBackupSource(
  path: string,
  label?: string,
  client: ApiClient = apiClient,
  options: { one_shot?: boolean; since_ms?: number | null } = {},
): Promise<BackupSource> {
  const body: Record<string, unknown> = { path };
  if (label) {
    body.label = label;
  }
  if (options.since_ms !== undefined) {
    body.since_ms = options.since_ms;
  }
  if (options.one_shot) {
    body.one_shot = true;
  }
  return client.request<BackupSource>("/backup/sources", { body, method: "POST" });
}

/** `POST /backup/import-once`: creates a `one_shot` source for a folder imported a single time. */
export function importOnce(path: string, client: ApiClient = apiClient): Promise<BackupSource> {
  return client.request<BackupSource>("/backup/import-once", { body: { path }, method: "POST" });
}

export function updateBackupSource(
  id: string,
  patch: { enabled?: boolean; label?: string; since_ms?: number | null },
  client: ApiClient = apiClient,
): Promise<BackupSource> {
  return client.request<BackupSource>(`/backup/sources/${encodeURIComponent(id)}`, { body: patch, method: "PATCH" });
}

export function removeBackupSource(id: string, client: ApiClient = apiClient): Promise<{ removed: boolean }> {
  return client.request<{ removed: boolean }>(`/backup/sources/${encodeURIComponent(id)}`, { method: "DELETE" });
}

export function scanBackupSource(id: string, client: ApiClient = apiClient): Promise<BackupSource> {
  return client.request<BackupSource>(`/backup/sources/${encodeURIComponent(id)}/scan`, { method: "POST" });
}

export function listBackupSuggestions(client: ApiClient = apiClient): Promise<{ items: BackupSuggestion[] }> {
  return client.request<{ items: BackupSuggestion[] }>("/backup/suggestions");
}

/** `POST /backup/suggestions/ack`: marks every current suggestion as seen (clears `is_new`). */
export function ackSuggestions(client: ApiClient = apiClient): Promise<void> {
  return client.request<void>("/backup/suggestions/ack", { method: "POST" });
}

export function getBackupPolicy(client: ApiClient = apiClient): Promise<BackupPolicy> {
  return client.request<BackupPolicy>("/backup/policy");
}

export function updateBackupPolicy(
  patch: Partial<
    Pick<BackupPolicy, "bandwidth_limit_kbps" | "camera_auto" | "include_videos" | "pause_on_battery" | "paused">
  >,
  client: ApiClient = apiClient,
): Promise<BackupPolicy> {
  return client.request<BackupPolicy>("/backup/policy", { body: patch, method: "PATCH" });
}
