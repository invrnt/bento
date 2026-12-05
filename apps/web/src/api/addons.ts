import type { ApiClient } from "./client";
import { apiClient } from "./client";

export type AddonState = "not_installed" | "downloading" | "verifying" | "ready" | "error";

export type AddonStatus = {
  id: string;
  installed: boolean;
  state: AddonState;
  source: string;
  bytes_done: number;
  bytes_total: number;
  error: string | null;
};

export type AddonListResponse = {
  items: AddonStatus[];
};

export function listAddons(client: ApiClient = apiClient): Promise<AddonListResponse> {
  return client.request<AddonListResponse>("/addons");
}

export function installAddon(addonId: string, client: ApiClient = apiClient): Promise<AddonStatus> {
  return client.request<AddonStatus>(`/addons/${encodeURIComponent(addonId)}/install`, { method: "POST" });
}

export function removeAddon(addonId: string, client: ApiClient = apiClient): Promise<AddonStatus> {
  return client.request<AddonStatus>(`/addons/${encodeURIComponent(addonId)}`, { method: "DELETE" });
}
