import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type * as Api from "./generated/schema";

/** `TrashItemResponse` with its `type` narrowed; `space_id` is optional for fixtures. */
export type TrashItem = Omit<Api.TrashItemResponse, "space_id" | "type"> & {
  space_id?: Api.TrashItemResponse["space_id"];
  type: "asset" | "folder";
};

/**
 * `kept`: items left alone because only whoever added them, or the organizer, may delete them forever (absent outside
 * shared spaces). `deferred`: gone here, their copies in Telegram are deleted later.
 */
export type TrashPurgeResult = { deferred?: string[]; kept?: number; purged: number };

type TrashList = Omit<Api.TrashListResponse, "items"> & { items: TrashItem[] };

export function listTrash(
  params: { cursor?: string | null; limit?: number; space?: string } = {},
  client: ApiClient = apiClient,
): Promise<TrashList> {
  return client.request<TrashList>("/trash", { query: params });
}

export function restoreTrash(ids: string[], client: ApiClient = apiClient): Promise<{ restored: number }> {
  const body: Api.TrashIdsRequest = { ids };
  return client.request<{ restored: number }>("/trash/restore", { body, method: "POST" });
}

export function purgeTrash(ids: string[], client: ApiClient = apiClient): Promise<TrashPurgeResult> {
  const body: Api.TrashIdsRequest = { ids };
  return client.request<TrashPurgeResult>("/trash/purge", { body, method: "POST" });
}

/** Without `space`, the personal space's trash. */
export function emptyTrash(client: ApiClient = apiClient, space?: string): Promise<TrashPurgeResult> {
  return client.request<TrashPurgeResult>("/trash/empty", { method: "POST", ...(space ? { query: { space } } : {}) });
}
