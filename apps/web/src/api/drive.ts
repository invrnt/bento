import { absoluteApiPath, apiClient, clientForSpace } from "./client";
import type { Flat, Loose, Override } from "./derive";
import type * as Api from "./generated/schema";

/**
 * `AssetResponse` fields the drive reads; `duplicate`, `preview_url` and `thumbnail_url` are optional for fixtures, and
 * so are the grid details (`remote_state`, the local states) that older listings and fixtures leave out.
 */
export type DriveAsset = Loose<
  Pick<
    Api.AssetResponse,
    | "added_by"
    | "created_at"
    | "duplicate"
    | "favorite"
    | "filename"
    | "folder_id"
    | "height"
    | "id"
    | "kind"
    | "locally_available"
    | "mime_type"
    | "mode"
    | "offline_pinned"
    | "preview_url"
    | "processing_state"
    | "remote_state"
    | "sha256"
    | "size_bytes"
    | "space_id"
    | "taken_at"
    | "thumbnail_url"
    | "updated_at"
    | "width"
  >,
  | "duplicate"
  | "height"
  | "locally_available"
  | "offline_pinned"
  | "preview_url"
  | "remote_state"
  | "space_id"
  | "taken_at"
  | "thumbnail_url"
  | "width"
>;

/** `pin_position`: pinned in "Fijadas" when set (ascending); per device until pins sync. */
export type DriveFolder = Loose<Api.FolderResponse, "added_by" | "deleted_at" | "pin_position" | "space_id">;

type DriveItemBase = Loose<Pick<Api.DriveItemResponse, "id" | "name" | "updated_at">, "id" | "name" | "updated_at">;

/**
 * `DriveItemResponse` as a discriminated union: the backend sends `type: str` with nullable `folder`/`asset`, but
 * always fills the one that matches `type`.
 */
export type DriveItem =
  | Flat<
      DriveItemBase & {
        folder: DriveFolder;
        /** Live direct children (subfolders and files). */
        item_count?: Api.DriveItemResponse["item_count"];
        type: "folder";
      }
    >
  | Flat<DriveItemBase & { asset: DriveAsset; type: "asset" }>;

export type DriveBreadcrumb = Api.DriveBreadcrumbResponse;

export type DriveItemsResponse = Override<
  Api.DriveItemsResponse,
  // `items` is the narrowed union above; `breadcrumbs` is optional for fixtures.
  { breadcrumbs?: DriveBreadcrumb[]; items: DriveItem[] }
>;

export type DriveSort = Api.DriveSort;
export type SortOrder = Api.SortOrder;

/** A pinned folder in "Fijadas", ordered by `folder.pin_position`. */
export type DrivePinnedFolder = Override<Api.QuickAccessFolderResponse, { folder: DriveFolder }>;

/** `GET /drive/quick-access`: the navigation pane and the root view's "Acceso rápido". */
export type DriveQuickAccess = Override<
  Api.QuickAccessResponse,
  // Fixtures build these from `DriveAsset`/`DriveFolder`, which leave some fields optional.
  { pinned: DrivePinnedFolder[]; recent: DriveAsset[]; starred: DriveAsset[] }
>;

/** `GET /drive/resolve?path=`: what a typed path points at. Hand-written: the route has no response model. */
export type DriveResolved = {
  asset?: DriveAsset | null;
  breadcrumbs?: { id: string; name: string }[];
  folder?: DriveFolder | null;
  /** `folder` or `asset`; the root resolves as a folder-like node with `folder` null. */
  kind: string;
  path: string;
};

export type DriveSearchItem = Pick<
  Api.SearchItemResponse,
  "asset_id" | "id" | "processing_state" | "reason" | "score" | "subtitle" | "thumbnail_url" | "title" | "type"
> &
  /** The folder holding the result (null is Root) and what the listing shows; absent in fixtures that predate them. */
  Partial<
    Pick<
      Api.SearchItemResponse,
      "folder_id" | "folder_name" | "match_reasons" | "mime_type" | "size_bytes" | "space_id" | "updated_at"
    >
  >;

export type DriveSearchResponse = Flat<
  Pick<Api.SearchResponse, "facets" | "next_cursor"> & { items: DriveSearchItem[] }
>;

/** What a folder upload leaves out: developer folders and `.gitignore`d paths, decided by the engine. */
export type DriveUploadPlan = Api.UploadPlanResponse;
export type DriveUploadSkipped = Api.UploadPlanSkipped;

export type DriveApi = {
  createFolder: (input: { name: string; parentId: string | null }) => Promise<DriveFolder>;
  deleteAsset: (assetId: string) => Promise<DriveAsset>;
  deleteFolder: (folderId: string) => Promise<DriveFolder>;
  downloadUrl: (assetId: string) => string;
  listItems: (input: {
    cursor?: string | null;
    folderId: string | null;
    limit?: number;
    order?: SortOrder;
    sort?: DriveSort;
  }) => Promise<DriveItemsResponse>;
  moveAsset: (input: { assetId: string; folderId: string | null }) => Promise<DriveAsset>;
  moveFolder: (input: { folderId: string; parentId: string | null }) => Promise<DriveFolder>;
  /** Pins (or re-positions) a folder; without `position` it goes last. */
  pinFolder: (input: { folderId: string; position?: number }) => Promise<DriveFolder>;
  /** Which picked files (POSIX paths relative to the pick) to upload, given the picked `.gitignore` contents. */
  planUpload: (input: { gitignores: Record<string, string>; paths: string[] }) => Promise<DriveUploadPlan>;
  quickAccess: (input?: { recentLimit?: number; starredLimit?: number }) => Promise<DriveQuickAccess>;
  previewUrl: (assetId: string) => string;
  renameAsset: (input: { assetId: string; name: string }) => Promise<DriveAsset>;
  renameFolder: (input: { folderId: string; name: string }) => Promise<DriveFolder>;
  /** A typed path such as `/Universidad/Contaduría Pública`; rejects with `not_found` when nothing is there. */
  resolvePath: (path: string) => Promise<DriveResolved>;
  search: (input: {
    cursor?: string | null;
    folderId: string | null;
    limit?: number;
    query: string;
    /** Another space than the one these routes are for, or `all`. */
    space?: string;
  }) => Promise<DriveSearchResponse>;
  thumbnailUrl: (assetId: string) => string;
  unpinFolder: (folderId: string) => Promise<DriveFolder>;
  uploadFiles: (input: { files: File[]; folderId: string | null }) => Promise<DriveAsset[]>;
  /** Desktop: the engine reads a local file by its path (for files the web view can't read). */
  uploadLocalFile?: (input: { folderId: string | null; path: string }) => Promise<DriveAsset>;
};

/** The drive routes of one space; without `spaceId` they send none: the engine takes the folder's own, or the personal one. */
export function createDriveApi(spaceId?: string): DriveApi {
  const client = spaceId ? clientForSpace(spaceId) : apiClient;
  const spaceBody = spaceId ? { space_id: spaceId } : {};
  return {
    createFolder({ name, parentId }) {
      return client.request<DriveFolder>("/drive/folders", {
        body: { name, parent_id: parentId, ...spaceBody },
        method: "POST",
      });
    },
    deleteAsset(assetId) {
      return client.request<DriveAsset>(`/assets/${encodeURIComponent(assetId)}`, { method: "DELETE" });
    },
    deleteFolder(folderId) {
      return client.request<DriveFolder>(`/drive/folders/${encodeURIComponent(folderId)}`, { method: "DELETE" });
    },
    downloadUrl(assetId) {
      return absoluteApiPath(`/assets/${encodeURIComponent(assetId)}/download`);
    },
    listItems({ cursor, folderId, limit = 100, order, sort }) {
      const params = new URLSearchParams({ limit: String(limit) });
      if (sort) {
        params.set("sort", sort);
      }
      if (order) {
        params.set("order", order);
      }
      if (folderId) {
        params.set("folder_id", folderId);
      }
      if (cursor) {
        params.set("cursor", cursor);
      }
      if (spaceId) {
        params.set("space", spaceId);
      }

      return client.request<DriveItemsResponse>(`/drive/items?${params.toString()}`);
    },
    moveAsset({ assetId, folderId }) {
      return client.request<DriveAsset>(`/drive/items/${encodeURIComponent(assetId)}/move`, {
        body: { folder_id: folderId },
        method: "POST",
      });
    },
    moveFolder({ folderId, parentId }) {
      return client.request<DriveFolder>(`/drive/folders/${encodeURIComponent(folderId)}`, {
        body: { parent_id: parentId },
        method: "PATCH",
      });
    },
    pinFolder({ folderId, position }) {
      return client.request<DriveFolder>(`/drive/folders/${encodeURIComponent(folderId)}/pin`, {
        body: position === undefined ? {} : { position },
        method: "PUT",
      });
    },
    planUpload({ gitignores, paths }) {
      return client.request<DriveUploadPlan>("/drive/upload-plan", { body: { gitignores, paths }, method: "POST" });
    },
    previewUrl(assetId) {
      return absoluteApiPath(`/assets/${encodeURIComponent(assetId)}/preview`);
    },
    quickAccess({ recentLimit = 8, starredLimit = 8 } = {}) {
      const params = new URLSearchParams({ recent_limit: String(recentLimit), starred_limit: String(starredLimit) });
      if (spaceId) {
        params.set("space", spaceId);
      }
      return client.request<DriveQuickAccess>(`/drive/quick-access?${params.toString()}`);
    },
    renameAsset({ assetId, name }) {
      return client.request<DriveAsset>(`/drive/items/${encodeURIComponent(assetId)}`, {
        body: { name },
        method: "PATCH",
      });
    },
    renameFolder({ folderId, name }) {
      return client.request<DriveFolder>(`/drive/folders/${encodeURIComponent(folderId)}`, {
        body: { name },
        method: "PATCH",
      });
    },
    resolvePath(path) {
      return client.request<DriveResolved>(
        `/drive/resolve?${new URLSearchParams(spaceId ? { path, space: spaceId } : { path }).toString()}`,
      );
    },
    search({ cursor, folderId, limit = 100, query, space = spaceId }) {
      const params = new URLSearchParams({ limit: String(limit), q: query });
      if (folderId) {
        params.set("folder_id", folderId);
      }
      if (cursor) {
        params.set("cursor", cursor);
      }
      if (space) {
        params.set("space", space);
      }

      return client.request<DriveSearchResponse>(`/search?${params.toString()}`);
    },
    thumbnailUrl(assetId) {
      return absoluteApiPath(`/assets/${encodeURIComponent(assetId)}/thumbnail`);
    },
    unpinFolder(folderId) {
      return client.request<DriveFolder>(`/drive/folders/${encodeURIComponent(folderId)}/pin`, { method: "DELETE" });
    },
    async uploadFiles({ files, folderId }) {
      const uploads = files.map((file) => {
        const body = new FormData();
        body.set("file", file);
        body.set("mode", "drive");
        if (folderId) {
          body.set("folder_id", folderId);
        }
        if (spaceId) {
          body.set("space_id", spaceId);
        }

        return client.request<DriveAsset>("/assets/upload", {
          body,
          method: "POST",
        });
      });

      return Promise.all(uploads);
    },
    uploadLocalFile({ folderId, path }) {
      return client.request<DriveAsset>("/assets/upload-local", {
        body: { folder_id: folderId, mode: "drive", path, ...spaceBody },
        method: "POST",
      });
    },
  };
}

export const driveApi: DriveApi = createDriveApi();

export { absoluteApiPath };
