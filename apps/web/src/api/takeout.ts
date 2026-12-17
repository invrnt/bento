import type { ApiClient } from "./client";
import { apiClient } from "./client";

/**
 * Google Takeout (Google Photos) import, `docs/api/takeout-import-contract.md`. Hand-written types that follow the
 * contract; the generated schema may lag behind while the engine routes land.
 */

export type TakeoutSourceKind = "zip" | "folder";

export type TakeoutPreview = {
  albums: { items: number; title: string }[];
  edited_copies: number;
  favorites: number;
  photos: number;
  skipped_trash: number;
  sources: { entries: number; kind: TakeoutSourceKind; path: string }[];
  total_bytes: number;
  videos: number;
  with_location: number;
  without_sidecar: number;
};

export type TakeoutImportStatus =
  | "planning"
  | "importing"
  | "paused"
  | "source_missing"
  | "done"
  | "cancelled"
  | "failed";

export type TakeoutImport = {
  albums: number;
  created_at: string;
  current: string | null;
  duplicates: number;
  errors: { error: string; path: string }[];
  failed: number;
  finished_at: string | null;
  id: string;
  imported: number;
  skipped: number;
  sources: { available: boolean; kind: TakeoutSourceKind; path: string }[];
  status: TakeoutImportStatus;
  total: number;
  updated_at: string;
};

/** `details.reason` of a `422 validation_failed` from preview or start. */
export type TakeoutPreviewErrorReason =
  | "not_absolute"
  | "not_found"
  | "not_a_takeout"
  | "unreadable_zip"
  | "inside_data_dir"
  | "too_many_entries";

export type TakeoutAction = "pause" | "resume" | "cancel";

export type TakeoutApi = {
  act: (id: string, action: TakeoutAction) => Promise<TakeoutImport>;
  get: (id: string) => Promise<TakeoutImport>;
  list: () => Promise<{ imports: TakeoutImport[] }>;
  preview: (paths: string[]) => Promise<TakeoutPreview>;
  start: (paths: string[]) => Promise<TakeoutImport>;
};

/** Statuses that still need the person (running, paused or waiting for the sources). */
export function isUnfinishedTakeout(status: TakeoutImportStatus): boolean {
  return status === "planning" || status === "importing" || status === "paused" || status === "source_missing";
}

export function previewTakeout(paths: string[], client: ApiClient = apiClient): Promise<TakeoutPreview> {
  return client.request<TakeoutPreview>("/imports/takeout/preview", { body: { paths }, method: "POST" });
}

export function startTakeoutImport(paths: string[], client: ApiClient = apiClient): Promise<TakeoutImport> {
  return client.request<TakeoutImport>("/imports/takeout", { body: { paths }, method: "POST" });
}

export function listTakeoutImports(client: ApiClient = apiClient): Promise<{ imports: TakeoutImport[] }> {
  return client.request<{ imports: TakeoutImport[] }>("/imports/takeout");
}

export function getTakeoutImport(id: string, client: ApiClient = apiClient): Promise<TakeoutImport> {
  return client.request<TakeoutImport>(`/imports/takeout/${encodeURIComponent(id)}`);
}

export function actOnTakeoutImport(
  id: string,
  action: TakeoutAction,
  client: ApiClient = apiClient,
): Promise<TakeoutImport> {
  return client.request<TakeoutImport>(`/imports/takeout/${encodeURIComponent(id)}/${action}`, { method: "POST" });
}

export function createTakeoutApi(client: ApiClient = apiClient): TakeoutApi {
  return {
    act: (id, action) => actOnTakeoutImport(id, action, client),
    get: (id) => getTakeoutImport(id, client),
    list: () => listTakeoutImports(client),
    preview: (paths) => previewTakeout(paths, client),
    start: (paths) => startTakeoutImport(paths, client),
  };
}

export const takeoutApi = createTakeoutApi();
