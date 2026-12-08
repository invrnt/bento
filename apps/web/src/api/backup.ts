import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type { Loose, Narrow } from "./derive";
import type * as Api from "./generated/schema";

/** `BackupSourceState` (backend `StrEnum`, serialized as `str`). */
export type BackupSourceState = "idle" | "scanning" | "uploading" | "paused" | "error";

/**
 * `BackupSourceResponse` without the Android-only bucket fields. `one_shot` (desktop "Importar una carpeta una vez":
 * scanned once, then removed, files kept) and `since_ms` (epoch ms; older items are skipped) are optional for fixtures.
 */
export type BackupSource = Narrow<
  Omit<Api.BackupSourceResponse, "bucket_id" | "bucket_kind" | "kind">,
  { one_shot?: boolean; since_ms?: number | null; state: BackupSourceState }
>;

/** `BucketKind` (contract §1.2). */
export type BackupBucketKind =
  | "camera"
  | "screenshots"
  | "screen_recordings"
  | "messaging"
  | "downloads"
  | "apps"
  | "other";

/**
 * `BackupSuggestionResponse` as the desktop reads it. `kind` omits the backend's Android-only `media_store`;
 * `is_new` marks a bucket first seen after the last `ackSuggestions()`.
 */
export type BackupSuggestion = Narrow<
  Pick<
    Api.BackupSuggestionResponse,
    "bucket_kind" | "is_new" | "kind" | "label" | "path" | "recommended" | "size_bytes"
  >,
  {
    bucket_kind?: BackupBucketKind | null;
    is_new?: boolean;
    kind: "pictures" | "documents" | "desktop" | "downloads";
    recommended?: boolean;
    size_bytes?: number | null;
  }
>;

/** `BackupPolicyResponse`; `camera_auto` auto-enables future camera buckets. */
export type BackupPolicy = Loose<Api.BackupPolicyResponse, "camera_auto" | "include_videos">;

export function listBackupSources(client: ApiClient = apiClient): Promise<{ items: BackupSource[] }> {
  return client.request<{ items: BackupSource[] }>("/backup/sources");
}

export function addBackupSource(
  path: string,
  label?: string,
  client: ApiClient = apiClient,
  options: Pick<Api.BackupSourceCreateRequest, "one_shot" | "since_ms"> = {},
): Promise<BackupSource> {
  const body: Api.BackupSourceCreateRequest = { path };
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
  const body: Api.BackupImportOnceRequest = { path };
  return client.request<BackupSource>("/backup/import-once", { body, method: "POST" });
}

export function updateBackupSource(
  id: string,
  patch: Api.BackupSourcePatchRequest,
  client: ApiClient = apiClient,
): Promise<BackupSource> {
  return client.request<BackupSource>(`/backup/sources/${encodeURIComponent(id)}`, { body: patch, method: "PATCH" });
}

export function removeBackupSource(id: string, client: ApiClient = apiClient): Promise<Api.BackupRemovedResponse> {
  return client.request<Api.BackupRemovedResponse>(`/backup/sources/${encodeURIComponent(id)}`, { method: "DELETE" });
}

export function scanBackupSource(id: string, client: ApiClient = apiClient): Promise<BackupSource> {
  return client.request<BackupSource>(`/backup/sources/${encodeURIComponent(id)}/scan`, { method: "POST" });
}

export function listBackupSuggestions(client: ApiClient = apiClient): Promise<{ items: BackupSuggestion[] }> {
  return client.request<{ items: BackupSuggestion[] }>("/backup/suggestions");
}

/** `POST /backup/suggestions/ack`: marks every current suggestion as seen (clears `is_new`). */
export function ackSuggestions(client: ApiClient = apiClient): Promise<Api.BackupSuggestionsAckResponse> {
  return client.request<Api.BackupSuggestionsAckResponse>("/backup/suggestions/ack", { method: "POST" });
}

export function getBackupPolicy(client: ApiClient = apiClient): Promise<BackupPolicy> {
  return client.request<BackupPolicy>("/backup/policy");
}

export function updateBackupPolicy(
  patch: Api.BackupPolicyPatchRequest,
  client: ApiClient = apiClient,
): Promise<BackupPolicy> {
  return client.request<BackupPolicy>("/backup/policy", { body: patch, method: "PATCH" });
}
