import { apiClient } from "./client";
import type { Override } from "./derive";
import type * as Api from "./generated/schema";
import type { PhotoAsset } from "./photos";
import { normalizePhotoAsset } from "./photos";

/** The three reviews of the guided cleanup (`GET /photos/cleanup`, docs/design/photo-backup.md). */
export type CleanupKind = Api.PhotoCleanupResponse["kind"];

export type CleanupGroup = Override<Api.PhotoCleanupGroupResponse, { assets: PhotoAsset[] }>;

export type CleanupReview = Override<Api.PhotoCleanupResponse, { groups: CleanupGroup[] }>;

export type CleanupApi = {
  getReview(kind: CleanupKind, limit?: number): Promise<CleanupReview>;
  /** Moves the assets to the Bento trash (recoverable) with the bulk photo action; returns how many moved. */
  moveToTrash(assetIds: string[]): Promise<number>;
};

type ApiRequest = <TResponse>(
  path: string,
  options?: { body?: BodyInit | Record<string, unknown>; method?: string },
) => Promise<TResponse>;

const kinds: readonly CleanupKind[] = ["similar", "screenshots", "large_videos"];

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function numberOf(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) ? value : 0;
}

function stringsOf(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
}

function normalizeGroup(raw: Record<string, unknown>): CleanupGroup {
  return {
    assets: Array.isArray(raw.assets) ? raw.assets.map(normalizePhotoAsset) : [],
    keep_asset_id: typeof raw.keep_asset_id === "string" ? raw.keep_asset_id : null,
    key: typeof raw.key === "string" ? raw.key : "",
    selected_asset_ids: stringsOf(raw.selected_asset_ids),
    selected_bytes: numberOf(raw.selected_bytes),
    total_bytes: numberOf(raw.total_bytes),
  };
}

export function normalizeCleanupReview(raw: unknown, kind: CleanupKind): CleanupReview {
  const record = isRecord(raw) ? raw : {};
  const groups = Array.isArray(record.groups) ? record.groups.filter(isRecord).map(normalizeGroup) : [];
  return {
    groups,
    kind: kinds.includes(record.kind as CleanupKind) ? (record.kind as CleanupKind) : kind,
    pending: numberOf(record.pending),
    selected_bytes: numberOf(record.selected_bytes),
    truncated: record.truncated === true,
  };
}

/** The cleanup routes of one space; without `spaceId` they send none, which means the personal one. */
export function createCleanupApi(request: ApiRequest = apiClient.request, spaceId?: string): CleanupApi {
  return {
    async getReview(kind, limit) {
      const params = new URLSearchParams({ kind });
      if (limit) params.set("limit", String(limit));
      if (spaceId) params.set("space", spaceId);
      return normalizeCleanupReview(await request<unknown>(`/photos/cleanup?${params.toString()}`), kind);
    },

    async moveToTrash(assetIds) {
      const raw = await request<unknown>("/photos/bulk", {
        body: { action: "trash", asset_ids: assetIds },
        method: "POST",
      });
      return isRecord(raw) ? numberOf(raw.count) : 0;
    },
  };
}

export const cleanupApi = createCleanupApi();
