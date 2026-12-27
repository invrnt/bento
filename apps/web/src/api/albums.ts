import { apiClient } from "./client";
import type { Flat } from "./derive";
import type * as Api from "./generated/schema";
import type { PhotoAsset } from "./photos";

/**
 * `AlbumResponse` as `normalizeAlbum` returns it. `cover_asset` is client-only: the backend sends `cover_asset_id`
 * and never an embedded asset, so it is always null today. Show covers with `albumCoverId`.
 */
export type Album = Flat<
  Pick<Api.AlbumResponse, "asset_ids" | "created_at" | "id" | "title" | "updated_at"> & {
    cover_asset?: PhotoAsset | null;
    /** The chosen cover; null or absent when nobody chose one. */
    cover_asset_id?: string | null;
    /** The space it is in; absent with an engine without spaces. */
    space_id?: string;
  }
>;

/** Normalized list page: the backend's `items` (`AlbumsResponse`) is exposed as `albums`. */
export type AlbumsResponse = Flat<{ albums: Album[] } & Pick<Api.AlbumsResponse, "next_cursor">>;

export type AlbumsApi = {
  addAlbumItem(albumId: string, assetId: string): Promise<Album>;
  createAlbum(title: string): Promise<Album>;
  /** Deletes the album only; its photos stay in the library. */
  deleteAlbum(albumId: string): Promise<void>;
  getAlbum(albumId: string): Promise<Album>;
  listAlbums(options?: { cursor?: string | null; limit?: number }): Promise<AlbumsResponse>;
  removeAlbumItem(albumId: string, assetId: string): Promise<Album>;
  renameAlbum(albumId: string, title: string): Promise<Album>;
};

type ApiRequest = <TResponse>(
  path: string,
  options?: { body?: BodyInit | Record<string, unknown>; method?: string },
) => Promise<TResponse>;

/** The album routes of one space; without `spaceId` they send none, which means the personal one. */
export function createAlbumsApi(request: ApiRequest = apiClient.request, spaceId?: string): AlbumsApi {
  return {
    async addAlbumItem(albumId, assetId) {
      const raw = await request<unknown>(`/photos/albums/${encodeURIComponent(albumId)}/items`, {
        body: { asset_id: assetId },
        method: "POST",
      });
      return normalizeAlbum(raw);
    },

    async createAlbum(title) {
      const raw = await request<unknown>("/photos/albums", {
        body: { title, ...(spaceId ? { space_id: spaceId } : {}) },
        method: "POST",
      });
      return normalizeAlbum(raw);
    },

    async deleteAlbum(albumId) {
      await request<unknown>(`/photos/albums/${encodeURIComponent(albumId)}`, { method: "DELETE" });
    },

    async getAlbum(albumId) {
      const raw = await request<unknown>(`/photos/albums/${encodeURIComponent(albumId)}`);
      return normalizeAlbum(raw);
    },

    async listAlbums(options = {}) {
      const params = new URLSearchParams();
      params.set("limit", String(options.limit ?? 50));
      if (options.cursor) {
        params.set("cursor", options.cursor);
      }
      if (spaceId) params.set("space", spaceId);

      const raw = await request<unknown>(`/photos/albums?${params.toString()}`);
      return normalizeAlbumsResponse(raw);
    },

    async removeAlbumItem(albumId, assetId) {
      const raw = await request<unknown>(
        `/photos/albums/${encodeURIComponent(albumId)}/items/${encodeURIComponent(assetId)}`,
        { method: "DELETE" },
      );
      return normalizeAlbum(raw);
    },

    async renameAlbum(albumId, title) {
      const raw = await request<unknown>(`/photos/albums/${encodeURIComponent(albumId)}`, {
        body: { title },
        method: "PATCH",
      });
      return normalizeAlbum(raw);
    },
  };
}

export const albumsApi = createAlbumsApi();

function normalizeAlbumsResponse(raw: unknown): AlbumsResponse {
  if (!isRecord(raw)) {
    return { albums: [], next_cursor: null };
  }

  const rawAlbums = Array.isArray(raw.albums) ? raw.albums : Array.isArray(raw.items) ? raw.items : [];

  return {
    albums: rawAlbums.map(normalizeAlbum),
    next_cursor: typeof raw.next_cursor === "string" ? raw.next_cursor : null,
  };
}

function normalizeAlbum(raw: unknown): Album {
  if (!isRecord(raw)) {
    throw new TypeError("Invalid album response");
  }

  const id = stringValue(raw.id, "album");
  const rawAssetIds = Array.isArray(raw.asset_ids) ? raw.asset_ids : [];

  return {
    asset_ids: rawAssetIds.filter((assetId): assetId is string => typeof assetId === "string"),
    cover_asset: isRecord(raw.cover_asset) ? (raw.cover_asset as PhotoAsset) : null,
    cover_asset_id: typeof raw.cover_asset_id === "string" && raw.cover_asset_id ? raw.cover_asset_id : null,
    created_at: stringValue(raw.created_at, new Date(0).toISOString()),
    id,
    ...(typeof raw.space_id === "string" ? { space_id: raw.space_id } : {}),
    title: stringValue(raw.title, id),
    updated_at: stringValue(raw.updated_at, stringValue(raw.created_at, new Date(0).toISOString())),
  };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function stringValue(value: unknown, fallback: string): string {
  return typeof value === "string" && value.trim() ? value : fallback;
}

/** The photo that stands for an album: the chosen cover, else its first photo (brand.md §12), else none. */
export function albumCoverId(album: Pick<Album, "asset_ids" | "cover_asset" | "cover_asset_id">): string | null {
  return album.cover_asset?.id ?? album.cover_asset_id ?? album.asset_ids[0] ?? null;
}
