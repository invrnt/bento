import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type * as Api from "./generated/schema";

/** `TrashItemResponse` with its `type` narrowed; `space_id` is optional for fixtures. */
export type TrashItem = Omit<Api.TrashItemResponse, "space_id" | "type"> & {
  space_id?: Api.TrashItemResponse["space_id"];
  type: "asset" | "folder";
};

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

export function purgeTrash(ids: string[], client: ApiClient = apiClient): Promise<{ purged: number }> {
  const body: Api.TrashIdsRequest = { ids };
  return client.request<{ purged: number }>("/trash/purge", { body, method: "POST" });
}

/** Without `space`, the personal space's trash. */
export function emptyTrash(client: ApiClient = apiClient, space?: string): Promise<{ purged: number }> {
  return client.request<{ purged: number }>("/trash/empty", { method: "POST", ...(space ? { query: { space } } : {}) });
}
