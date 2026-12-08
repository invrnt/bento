import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type { Override } from "./derive";
import type * as Api from "./generated/schema";
import type { ApiErrorBody } from "./qr";

/** `SyncState` (backend `StrEnum`, serialized as `str`). */
export type SyncState = "disabled" | "idle" | "syncing" | "bootstrapping" | "offline" | "paused" | "waiting" | "error";

/** `SyncStatusResponse` without `waiting` (per-reason counts the UI does not show yet); shared `error` envelope. */
export type SyncStatus = Override<
  Omit<Api.SyncStatusResponse, "waiting">,
  { error: ApiErrorBody | null; state: SyncState }
>;

export function getSyncStatus(client: ApiClient = apiClient): Promise<SyncStatus> {
  return client.request<SyncStatus>("/sync/status");
}

export function requestSyncNow(client: ApiClient = apiClient): Promise<Api.SyncNowResponse> {
  return client.request<Api.SyncNowResponse>("/sync/now", { method: "POST" });
}
