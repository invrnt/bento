import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type { Narrow } from "./derive";
import type * as Api from "./generated/schema";

/** `standard`: the preview, at most 1600 px. `original`: the file as backed up, when a browser can show it. */
export type PublicLinkQuality = "standard" | "original";

export type PublicLinkKind = "photo" | "video" | "album";

export type PublicLink = Narrow<Api.PublicLinkResponse, { kind: PublicLinkKind; quality: PublicLinkQuality }>;

export type PublicLinks = { available: boolean; items: PublicLink[] };

/** Types a browser shows, so the original can go as is (the rest goes in standard size). */
export const SHOWABLE_PHOTO_TYPES = ["image/jpeg", "image/png", "image/webp", "image/gif", "image/avif"];

/** An album link holds at most this many photos and videos (the engine's `MAX_ALBUM_ITEMS`). */
export const MAX_ALBUM_LINK_ITEMS = 50;

/**
 * Live links this device created, newest first; `assetId` narrows them to one photo's or video's own links,
 * `albumId` to an album's.
 */
export function listPublicLinks(
  assetId?: string,
  client: ApiClient = apiClient,
  albumId?: string,
): Promise<PublicLinks> {
  const query: Record<string, string> = {};
  if (assetId) query.asset_id = assetId;
  if (albumId) query.album_id = albumId;
  return client.request<PublicLinks>("/public-links", { query });
}

/** One link for an album or a selection: photos in standard size, videos in 720p. */
export function createAlbumPublicLink(
  options: { albumId?: string | null; assetIds: string[]; lang: "es" | "en"; title?: string | null; ttlDays: 1 | 7 },
  client: ApiClient = apiClient,
): Promise<PublicLink> {
  const body: Api.CreateAlbumLinkRequest = {
    album_id: options.albumId ?? null,
    asset_ids: options.assetIds,
    lang: options.lang,
    title: options.title ?? null,
    ttl_days: options.ttlDays,
  };
  return client.request<PublicLink>("/public-links", { body, method: "POST" });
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
