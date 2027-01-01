import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type { Narrow } from "./derive";
import type * as Api from "./generated/schema";

/** `standard`: the preview, at most 1600 px. `original`: the file as backed up, when a browser can show it. */
export type PublicLinkQuality = "standard" | "original";

export type PublicLink = Narrow<Api.PublicLinkResponse, { quality: PublicLinkQuality }>;

export type PublicLinks = { available: boolean; items: PublicLink[] };

/** Types a browser shows, so the original can go as is (the rest goes in standard size). */
export const SHOWABLE_PHOTO_TYPES = ["image/jpeg", "image/png", "image/webp", "image/gif", "image/avif"];

/** Live links this device created, newest first; `assetId` narrows them to one photo. */
export function listPublicLinks(assetId?: string, client: ApiClient = apiClient): Promise<PublicLinks> {
  return client.request<PublicLinks>("/public-links", { query: assetId ? { asset_id: assetId } : {} });
}

export function createPublicLink(
  assetId: string,
  options: { lang: "es" | "en"; quality: PublicLinkQuality; ttlDays: 1 | 7 },
  client: ApiClient = apiClient,
): Promise<PublicLink> {
  const body: Api.CreatePublicLinkRequest = {
    lang: options.lang,
    quality: options.quality,
    ttl_days: options.ttlDays,
  };
  return client.request<PublicLink>(`/assets/${encodeURIComponent(assetId)}/public-links`, { body, method: "POST" });
}

export function deletePublicLink(linkId: string, client: ApiClient = apiClient): Promise<unknown> {
  return client.request<unknown>(`/public-links/${encodeURIComponent(linkId)}`, { method: "DELETE" });
}
