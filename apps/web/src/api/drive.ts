import { absoluteApiPath, apiClient } from "./client";
import type { Flat, Loose, Override } from "./derive";
import type * as Api from "./generated/schema";

/** `AssetResponse` fields the drive reads; `duplicate`, `preview_url` and `thumbnail_url` are optional for fixtures. */
export type DriveAsset = Loose<
  Pick<
    Api.AssetResponse,
    | "created_at"
    | "duplicate"
    | "favorite"
    | "filename"
    | "folder_id"
    | "id"
    | "kind"
    | "mime_type"
    | "mode"
    | "preview_url"
    | "processing_state"
    | "sha256"
    | "size_bytes"
    | "thumbnail_url"
    | "updated_at"
  >,
  "duplicate" | "preview_url" | "thumbnail_url"
>;

export type DriveFolder = Loose<Api.FolderResponse, "deleted_at" | "space_id">;

type DriveItemBase = Loose<Pick<Api.DriveItemResponse, "id" | "name" | "updated_at">, "id" | "name" | "updated_at">;

/**
 * `DriveItemResponse` as a discriminated union: the backend sends `type: str` with nullable `folder`/`asset`, but
 * always fills the one that matches `type`.
 */
export type DriveItem =
  | Flat<DriveItemBase & { folder: DriveFolder; type: "folder" }>
  | Flat<DriveItemBase & { asset: DriveAsset; type: "asset" }>;

export type DriveBreadcrumb = Api.DriveBreadcrumbResponse;

export type DriveItemsResponse = Override<
  Api.DriveItemsResponse,
  // `items` is the narrowed union above; `breadcrumbs` is optional for fixtures.
  { breadcrumbs?: DriveBreadcrumb[]; items: DriveItem[] }
>;

export type DriveSearchItem = Pick<
  Api.SearchItemResponse,
  "asset_id" | "id" | "processing_state" | "reason" | "score" | "subtitle" | "thumbnail_url" | "title" | "type"
>;

export type DriveSearchResponse = Flat<
  Pick<Api.SearchResponse, "facets" | "next_cursor"> & { items: DriveSearchItem[] }
>;

export type DriveApi = {
  createFolder: (input: { name: string; parentId: string | null }) => Promise<DriveFolder>;
  deleteAsset: (assetId: string) => Promise<DriveAsset>;
  deleteFolder: (folderId: string) => Promise<DriveFolder>;
  downloadUrl: (assetId: string) => string;
  listItems: (input: {
    cursor?: string | null;
    folderId: string | null;
    limit?: number;
  }) => Promise<DriveItemsResponse>;
  moveAsset: (input: { assetId: string; folderId: string | null }) => Promise<DriveAsset>;
  moveFolder: (input: { folderId: string; parentId: string | null }) => Promise<DriveFolder>;
  previewUrl: (assetId: string) => string;
  renameAsset: (input: { assetId: string; name: string }) => Promise<DriveAsset>;
  renameFolder: (input: { folderId: string; name: string }) => Promise<DriveFolder>;
  search: (input: {
    cursor?: string | null;
    folderId: string | null;
    limit?: number;
    query: string;
  }) => Promise<DriveSearchResponse>;
  thumbnailUrl: (assetId: string) => string;
  uploadFiles: (input: { files: File[]; folderId: string | null }) => Promise<DriveAsset[]>;
};

export const driveApi: DriveApi = {
  createFolder({ name, parentId }) {
    return apiClient.request<DriveFolder>("/drive/folders", {
      body: { name, parent_id: parentId },
      method: "POST",
    });
  },
  deleteAsset(assetId) {
    return apiClient.request<DriveAsset>(`/assets/${encodeURIComponent(assetId)}`, { method: "DELETE" });
  },
  deleteFolder(folderId) {
    return apiClient.request<DriveFolder>(`/drive/folders/${encodeURIComponent(folderId)}`, { method: "DELETE" });
  },
  downloadUrl(assetId) {
    return absoluteApiPath(`/assets/${encodeURIComponent(assetId)}/download`);
  },
  listItems({ cursor, folderId, limit = 100 }) {
    const params = new URLSearchParams({ limit: String(limit) });
    if (folderId) {
      params.set("folder_id", folderId);
    }
    if (cursor) {
      params.set("cursor", cursor);
    }

    return apiClient.request<DriveItemsResponse>(`/drive/items?${params.toString()}`);
  },
  moveAsset({ assetId, folderId }) {
    return apiClient.request<DriveAsset>(`/drive/items/${encodeURIComponent(assetId)}/move`, {
      body: { folder_id: folderId },
      method: "POST",
    });
  },
  moveFolder({ folderId, parentId }) {
    return apiClient.request<DriveFolder>(`/drive/folders/${encodeURIComponent(folderId)}`, {
      body: { parent_id: parentId },
      method: "PATCH",
    });
  },
  previewUrl(assetId) {
    return absoluteApiPath(`/assets/${encodeURIComponent(assetId)}/preview`);
  },
  renameAsset({ assetId, name }) {
    return apiClient.request<DriveAsset>(`/drive/items/${encodeURIComponent(assetId)}`, {
      body: { name },
      method: "PATCH",
    });
  },
  renameFolder({ folderId, name }) {
    return apiClient.request<DriveFolder>(`/drive/folders/${encodeURIComponent(folderId)}`, {
      body: { name },
      method: "PATCH",
    });
  },
  search({ cursor, folderId, limit = 50, query }) {
    const params = new URLSearchParams({ limit: String(limit), q: query });
    if (folderId) {
      params.set("folder_id", folderId);
    }
    if (cursor) {
      params.set("cursor", cursor);
    }

    return apiClient.request<DriveSearchResponse>(`/search?${params.toString()}`);
  },
  thumbnailUrl(assetId) {
    return absoluteApiPath(`/assets/${encodeURIComponent(assetId)}/thumbnail`);
  },
  async uploadFiles({ files, folderId }) {
    const uploads = files.map((file) => {
      const body = new FormData();
      body.set("file", file);
      body.set("mode", "drive");
      if (folderId) {
        body.set("folder_id", folderId);
      }

      return apiClient.request<DriveAsset>("/assets/upload", {
        body,
        method: "POST",
      });
    });

    return Promise.all(uploads);
  },
};

export { absoluteApiPath };
