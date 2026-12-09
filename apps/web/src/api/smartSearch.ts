import type { ApiClient } from "./client";
import { absoluteApiPath, apiClient } from "./client";
import type { Loose, Narrow, Override } from "./derive";
import type * as Api from "./generated/schema";

// `docs/api/smart-search-contract.md` (Stage 23) is the source of truth for these shapes.

export type SmartSearchState =
  | "off"
  | "downloading"
  | "paused"
  | "verifying"
  | "starting"
  | "indexing"
  | "ready"
  | "error";
export type SmartSearchErrorCode = "download" | "checksum" | "space" | "runtime";
export type SmartSearchImagesState = "off" | "downloading" | "verifying" | "ready" | "error";

export type SmartSearchImagesStatus = {
  bytes_done: number;
  bytes_total: number;
  download_host: string;
  error_code: Exclude<SmartSearchErrorCode, "runtime"> | null;
  size_bytes: number;
  state: SmartSearchImagesState;
};

/** `SmartSearchModelResponse`; `license_url` is the API-relative path of the shipped license text (`text/plain`). */
export type SmartSearchModelOffer = Api.SmartSearchModelResponse;

/**
 * A model update downloads while the status stays `ready` (the state machine has no update state).
 * `state` is the install row's own state, passed through as the backend reports it.
 */
export type SmartSearchUpdateProgress = Api.SmartSearchUpdateProgressResponse;

/** `progress` is set while the newer revision downloads; see `smartSearchUpdateProgress()`. */
export type SmartSearchUpdateOffer = Loose<Api.SmartSearchUpdateResponse, "progress">;

/**
 * `SmartSearchStatusResponse`. `can_use_now`: a re-embed into a new space is running and `POST /smart-search/use-now`
 * may flip search to it early. `locked`: an environment override controls the feature (the switch is read-only).
 * `suggest_in_onboarding`: `off`, not Android, and at least 4 cores and 8 GiB of RAM (D8); the API decides.
 * `waiting_network` is only ever `true` during `downloading`.
 */
export type SmartSearchStatus = Override<
  Api.SmartSearchStatusResponse,
  {
    error_code: SmartSearchErrorCode | null;
    failed_step: SmartSearchState | null;
    // Wider than the backend (non-null there): the UI tolerates a missing value.
    free_bytes: number | null;
    images?: SmartSearchImagesStatus | null;
    model: SmartSearchModelOffer | null;
    state: SmartSearchState;
    /**
     * Client-only: the backend has no `update` field and reports progress as `update_available.progress`; kept so
     * `smartSearchUpdateProgress()` reads either (see the API types report in `api-integration.md`).
     */
    update?: { progress?: SmartSearchUpdateProgress | null } | null;
    update_available: SmartSearchUpdateOffer | null;
  }
>;

/** `SmartSearchActivateRequest`; both fields default to the manifest's recommendation. */
export type SmartSearchActivation = Narrow<Api.SmartSearchActivateRequest, { dims?: number; model_id?: string }>;

/** `409 smart_search_no_space` details. */
export type SmartSearchNoSpaceDetails = { free_bytes: number; required_bytes: number };

export const smartSearchErrorCodes = {
  invalidModelSpec: "invalid_model_spec",
  locked: "settings_source_locked",
  noSpace: "smart_search_no_space",
  stateConflict: "smart_search_state_conflict",
} as const;

export function getSmartSearchStatus(client: ApiClient = apiClient): Promise<SmartSearchStatus> {
  return client.request<SmartSearchStatus>("/smart-search");
}

/** `off → downloading`; both fields default to the manifest's recommendation. */
export function activateSmartSearch(
  activation: SmartSearchActivation = {},
  client: ApiClient = apiClient,
): Promise<SmartSearchStatus> {
  return client.request<SmartSearchStatus>("/smart-search/activate", { body: activation, method: "POST" });
}

export function pauseSmartSearch(client: ApiClient = apiClient): Promise<SmartSearchStatus> {
  return client.request<SmartSearchStatus>("/smart-search/pause", { method: "POST" });
}

export function resumeSmartSearch(client: ApiClient = apiClient): Promise<SmartSearchStatus> {
  return client.request<SmartSearchStatus>("/smart-search/resume", { method: "POST" });
}

/** `error → failed step`; after a checksum error the download restarts from zero. */
export function retrySmartSearch(client: ApiClient = apiClient): Promise<SmartSearchStatus> {
  return client.request<SmartSearchStatus>("/smart-search/retry", { method: "POST" });
}

/** Stops the work, deletes partial files and returns to `off`. */
export function cancelSmartSearch(client: ApiClient = apiClient): Promise<SmartSearchStatus> {
  return client.request<SmartSearchStatus>("/smart-search/cancel", { method: "POST" });
}

/** Downloads the manifest's newer revision; the installed one keeps serving search until the flip. */
export function updateSmartSearchModel(client: ApiClient = apiClient): Promise<SmartSearchStatus> {
  return client.request<SmartSearchStatus>("/smart-search/update", { method: "POST" });
}

/** During a re-embed, switches search to the new space now, with only the files indexed so far. */
export function switchSmartSearchNow(client: ApiClient = apiClient): Promise<SmartSearchStatus> {
  return client.request<SmartSearchStatus>("/smart-search/use-now", { method: "POST" });
}

/** Stops the runtime, deletes the model files and this space's vectors, returns to `off`. */
export function removeSmartSearchModel(client: ApiClient = apiClient): Promise<SmartSearchStatus> {
  return client.request<SmartSearchStatus>("/smart-search/model", { method: "DELETE" });
}

/** Downloads the active model's optional visual projector (`mmproj`) and queues visual image indexing. */
export function activateSmartSearchImages(client: ApiClient = apiClient): Promise<SmartSearchStatus> {
  return client.request<SmartSearchStatus>("/smart-search/images/activate", { method: "POST" });
}

/** Removes the optional visual projector (`mmproj`) or cancels an in-flight visual download. */
export function removeSmartSearchImages(client: ApiClient = apiClient): Promise<SmartSearchStatus> {
  return client.request<SmartSearchStatus>("/smart-search/images", { method: "DELETE" });
}

/**
 * The running update download, if any. The backend exposes it as `update.progress`; reading
 * `update_available.progress` too keeps the UI working whichever object the body nests it in.
 */
export function smartSearchUpdateProgress(
  status: Pick<SmartSearchStatus, "update" | "update_available">,
): SmartSearchUpdateProgress | null {
  return status.update?.progress ?? status.update_available?.progress ?? null;
}

/** Absolute URL of the shipped license text, for a link that opens outside the app. */
export function smartSearchLicenseHref(
  model: Pick<SmartSearchModelOffer, "license_url">,
  client: Pick<ApiClient, "baseUrl"> = apiClient,
): string {
  return absoluteApiPath(model.license_url, client);
}

// EmbeddingGemma's model card asks deployments to follow Google's use policy (decision D2).
const usePolicies: Array<{ prefix: string; url: string }> = [
  { prefix: "embeddinggemma", url: "https://ai.google.dev/gemma/prohibited_use_policy" },
];

/** The publisher's use policy for a model, when its card names one. */
export function smartSearchUsePolicyUrl(modelId: string): string | null {
  return usePolicies.find((policy) => modelId.startsWith(policy.prefix))?.url ?? null;
}
