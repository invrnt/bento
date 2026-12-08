import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type { Narrow } from "./derive";
import type * as Api from "./generated/schema";

/** The backend serializes the add-on state as `str`. */
export type AddonState = "not_installed" | "downloading" | "verifying" | "ready" | "error";

export type AddonStatus = Narrow<Api.AddonStatusResponse, { state: AddonState }>;

export type AddonListResponse = Narrow<Api.AddonListResponse, { items: AddonStatus[] }>;

export function listAddons(client: ApiClient = apiClient): Promise<AddonListResponse> {
  return client.request<AddonListResponse>("/addons");
}

export function installAddon(addonId: string, client: ApiClient = apiClient): Promise<AddonStatus> {
  return client.request<AddonStatus>(`/addons/${encodeURIComponent(addonId)}/install`, { method: "POST" });
}

export function removeAddon(addonId: string, client: ApiClient = apiClient): Promise<AddonStatus> {
  return client.request<AddonStatus>(`/addons/${encodeURIComponent(addonId)}`, { method: "DELETE" });
}
