import { absoluteApiPath, apiClient } from "./client";
import type { Flat, Narrow, Override } from "./derive";
import type * as Api from "./generated/schema";
import { assetContentPath } from "./telegram";

export type PhotoAssetKind = "image" | "video";

export type PhotoProcessingState =
  | "created"
  | "blob_stored"
  | "metadata_extracted"
  | "thumbnail_pending"
  | "thumbnail_ready"
  | "ocr_pending"
  | "ocr_ready"
  | "embedding_pending"
  | "embedding_ready"
  | "indexed"
  | "failed_partial"
  | "failed";

export type PhotoMediaSubtype =
  | "photo"
  | "video"
  | "motion_photo"
  | "screenshot"
  | "screen_recording"
  | "panorama"
  | "burst";

export type PhotoCaptureSource =
  | "user"
  | "exif_offset"
  | "exif_mediastore"
  | "exif_gps"
  | "exif_zone"
  | "video_tag"
  | "sidecar"
  | "mediastore"
  | "filename"
  | "file_mtime"
  | "upload";

export type PhotoPlacement = "auto" | "manual";

export type AssetSourceKind = "phone_folder" | "folder_backup" | "upload" | "share" | "telegram" | "takeout";

/** `AssetSourceResponse`: where an asset came from ("Añadido desde <device>"). */
export type PhotoAssetSource = Narrow<Api.AssetSourceResponse, { kind: AssetSourceKind }>;

/** `ExifSummaryResponse`: camera facts for the info panel (detail only). */
export type ExifSummary = Api.ExifSummaryResponse;

/**
 * `AssetResponse` as the photo routes return it (contract §3.4), with the backend's `str` enums narrowed.
 * Detail only: `exif`, `previous_version_id` (the trashed original this edited version replaced) and `sources`.
 * `rotation` is display-only (0, 90, 180 or 270); `taken_local` is naive local wall time "YYYY-MM-DDTHH:MM:SS.ffffff",
 * the timeline sort key; `thumbhash` is a Base64 ThumbHash (decode with `lib/thumbhash`); `thumbnail_etag` is non-null
 * once a resolvable thumbnail (local, remote, or packed) exists. `locally_available` says the original is on this
 * device; `playback_url` is the video's lighter playback copy, when one exists (see `videoSourceFor`). Optional keys
 * are optional for fixtures.
 */
export type PhotoAsset = Narrow<
  Pick<
    Api.AssetResponse,
    | "added_by"
    | "created_at"
    | "date_estimated"
    | "duration_ms"
    | "exif"
    | "favorite"
    | "filename"
    | "height"
    | "id"
    | "kind"
    | "locally_available"
    | "media_subtype"
    | "mime_type"
    | "motion"
    | "placement"
    | "playback_url"
    | "previous_version_id"
    | "processing_state"
    | "preview_url"
    | "replaced_by"
    | "rotation"
    | "size_bytes"
    | "sources"
    | "space_id"
    | "taken_at"
    | "taken_local"
    | "taken_offset_min"
    | "taken_source"
    | "thumbhash"
    | "thumbnail_etag"
    | "thumbnail_url"
    | "updated_at"
    | "width"
  >,
  {
    exif?: ExifSummary | null;
    kind: PhotoAssetKind;
    locally_available?: boolean;
    media_subtype: PhotoMediaSubtype | null;
    placement: PhotoPlacement;
    playback_url?: string | null;
    preview_url?: string | null;
    processing_state: PhotoProcessingState;
    sources: PhotoAssetSource[];
    space_id?: string;
    taken_at?: string | null;
    taken_source: PhotoCaptureSource | null;
    thumbnail_etag?: string | null;
    thumbnail_url?: string | null;
  }
>;

export type Asset = PhotoAsset;

export type TimelineFilter =
  | "all"
  | "favorites"
  | "videos"
  | "screenshots"
  | "motion"
  | `album:${string}`
  | `device:${string}`
  | `person:${string}`;

/**
 * `PhotoTimelineGroupResponse` with the client's `PhotoAsset` (a subset of `AssetResponse`, hence `Override`).
 * `date` is local "YYYY-MM-DD"; consecutive pages may repeat a day (see `mergeTimelineGroups`).
 */
export type PhotoTimelineGroup = Override<Api.PhotoTimelineGroupResponse, { assets: PhotoAsset[] }>;

export type PhotoTimelineResponse = Override<Api.PhotoTimelineResponse, { groups: PhotoTimelineGroup[] }>;

export type PhotoTimelinePage = PhotoTimelineResponse;

/** `month` is local "YYYY-MM". */
export type TimelineMonth = Api.PhotoTimelineMonthResponse;

export type PhotoTimelineIndex = Api.PhotoTimelineIndexResponse;

/**
 * `PhotoSelectionRequest` with `filter` narrowed to the timeline filters. `from_local` is the inclusive newest bound
 * (a `taken_local` string or a "YYYY-MM" / "YYYY-MM-DD" prefix); `to_local` the exclusive oldest bound.
 */
export type PhotoSelectionRequest = Narrow<Api.PhotoSelectionRequest, { filter?: TimelineFilter }>;

export type PhotoSelection = Api.PhotoSelectionResponse;

export type PhotoBulkAction = Api.PhotoBulkRequest["action"];

export type PhotoBulkRequest = Api.PhotoBulkRequest;

export type PhotoBulkResponse = Api.PhotoBulkResponse;

/** `PhotoDateRequest`; the client always sends `offset_min` (null = no offset). */
export type PhotoDateEdit = Narrow<Api.PhotoDateRequest, { offset_min: number | null }>;

export type PhotoRotation = Api.PhotoRotateRequest["degrees"];

export type PhotoMemory = Api.PhotoMemoryResponse;

export type TimelineOptions = { cursor?: string | null; filter?: TimelineFilter; limit?: number };

/** `SearchItemResponse` for `type=photo`; `processing_state` is the asset's state. */
export type SearchPhotoResult = Narrow<
  Pick<
    Api.SearchItemResponse,
    "asset_id" | "id" | "processing_state" | "reason" | "subtitle" | "thumbnail_url" | "title" | "type"
  >,
  { processing_state: PhotoProcessingState | null }
>;

export type SearchPhotosResponse = Flat<Pick<Api.SearchResponse, "next_cursor"> & { items: SearchPhotoResult[] }>;

export type PhotosApi = {
  bulkAction(request: PhotoBulkRequest): Promise<PhotoBulkResponse>;
  createSelection(request: PhotoSelectionRequest): Promise<PhotoSelection>;
  editDate(assetId: string, edit: PhotoDateEdit): Promise<PhotoAsset>;
  getMemories(today: string): Promise<PhotoMemory[]>;
  getPhoto(assetId: string): Promise<PhotoAsset>;
  getTimeline(options?: TimelineOptions): Promise<PhotoTimelineResponse>;
  getTimelineIndex(filter?: TimelineFilter): Promise<PhotoTimelineIndex>;
  rotatePhoto(assetId: string, degrees: PhotoRotation): Promise<PhotoAsset>;
  /** The photo editor's output, saved as a new photo next to `assetId` with its capture time; the original stays. */
  saveEditedCopy(assetId: string, image: Blob, filename: string): Promise<PhotoAsset>;
  searchPhotos(query: string, options?: { cursor?: string | null; limit?: number }): Promise<SearchPhotosResponse>;
  toggleFavorite(assetId: string, favorite: boolean): Promise<PhotoAsset>;
  uploadPhoto(file: File): Promise<PhotoAsset>;
};

type ApiRequest = <TResponse>(
  path: string,
  options?: { body?: BodyInit | Record<string, unknown>; method?: string },
) => Promise<TResponse>;

const assetKinds = new Set(["image", "video"]);
const fallbackDate = "1970-01-01";

/** The photo routes of one space; without `spaceId` they send none, which means the personal one. */
export function createPhotosApi(request: ApiRequest = apiClient.request, spaceId?: string): PhotosApi {
  return {
    async bulkAction(body) {
      const raw = await request<unknown>("/photos/bulk", { body: { ...body }, method: "POST" });
      return { count: isRecord(raw) ? numberValue(raw.count) : 0 };
    },

    async createSelection(body) {
      const raw = await request<unknown>("/photos/selection", {
        body: { asset_ids: [], filter: "all", ...body, ...(spaceId ? { space_id: spaceId } : {}) },
        method: "POST",
      });
      if (!isRecord(raw) || typeof raw.selection_id !== "string") {
        throw new TypeError("Invalid photo selection response");
      }
      return { count: numberValue(raw.count), selection_id: raw.selection_id };
    },

    async editDate(assetId, edit) {
      const raw = await request<unknown>(`/photos/${encodeURIComponent(assetId)}/date`, {
        body: { offset_min: edit.offset_min, taken_local: edit.taken_local },
        method: "PATCH",
      });
      return normalizePhotoAsset(raw);
    },

    async getMemories(today) {
      const params = new URLSearchParams({ today });
      if (spaceId) params.set("space", spaceId);
      const raw = await request<unknown>(`/photos/memories?${params.toString()}`);
      const items = isRecord(raw) && Array.isArray(raw.items) ? raw.items : [];
      return items.filter(isRecord).map(normalizeMemory);
    },

    async getPhoto(assetId) {
      const raw = await request<unknown>(`/photos/${encodeURIComponent(assetId)}`);
      return normalizePhotoAsset(raw);
    },

    async getTimeline(options = {}) {
      const params = new URLSearchParams();
      params.set("limit", String(options.limit ?? 60));
      if (options.cursor) {
        params.set("cursor", options.cursor);
      }
      if (options.filter && options.filter !== "all") {
        params.set("filter", options.filter);
      }
      if (spaceId) params.set("space", spaceId);

      const raw = await request<unknown>(`/photos/timeline?${params.toString()}`);
      return normalizeTimelineResponse(raw);
    },

    async getTimelineIndex(filter = "all") {
      const params = new URLSearchParams();
      if (filter !== "all") {
        params.set("filter", filter);
      }
      if (spaceId) params.set("space", spaceId);
      const query = params.toString();
      const raw = await request<unknown>(`/photos/timeline/index${query ? `?${query}` : ""}`);
      const months = isRecord(raw) && Array.isArray(raw.months) ? raw.months : [];
      return { months: months.filter(isRecord).map(normalizeMonth) };
    },

    async rotatePhoto(assetId, degrees) {
      const raw = await request<unknown>(`/photos/${encodeURIComponent(assetId)}/rotate`, {
        body: { degrees },
        method: "POST",
      });
      return normalizePhotoAsset(raw);
    },

    async saveEditedCopy(assetId, image, filename) {
      const formData = new FormData();
      formData.set("file", image, filename);
      const raw = await request<unknown>(`/photos/${encodeURIComponent(assetId)}/edited-copy`, {
        body: formData,
        method: "POST",
      });
      return normalizePhotoAsset(raw);
    },

    async searchPhotos(query, options = {}) {
      const params = new URLSearchParams();
      params.set("q", query);
      params.set("type", "photo");
      params.set("limit", String(options.limit ?? 30));
      if (options.cursor) {
        params.set("cursor", options.cursor);
      }
      if (spaceId) params.set("space", spaceId);

      return request<SearchPhotosResponse>(`/search?${params.toString()}`);
    },

    async toggleFavorite(assetId, favorite) {
      const raw = await request<unknown>(`/photos/${encodeURIComponent(assetId)}/favorite`, {
        body: { favorite },
        method: "POST",
      });
      return normalizePhotoAsset(raw);
    },

    async uploadPhoto(file) {
      const formData = new FormData();
      formData.set("file", file);
      formData.set("mode", "photos");
      if (spaceId) formData.set("space_id", spaceId);
      if (Number.isFinite(file.lastModified) && file.lastModified > 0) {
        formData.set("file_mtime_ms", String(file.lastModified));
      }

      const raw = await request<unknown>("/assets/upload", {
        body: formData,
        method: "POST",
      });
      return normalizePhotoAsset(raw);
    },
  };
}

export const photosApi = createPhotosApi();

export function assetThumbnailUrl(
  asset: Pick<PhotoAsset, "id" | "thumbnail_etag" | "thumbnail_url">,
  size: 256 | 512 | 1024 = 256,
): string {
  const base = asset.thumbnail_url
    ? absoluteApiPath(asset.thumbnail_url)
    : `${apiClient.baseUrl}/assets/${encodeURIComponent(asset.id)}/thumbnail`;
  const [path, rawQuery = ""] = base.split("?", 2);
  const params = new URLSearchParams(rawQuery);
  if (!params.has("size")) {
    params.set("size", String(size));
  }
  if (asset.thumbnail_etag && !params.has("etag")) {
    params.set("etag", asset.thumbnail_etag);
  }
  const query = params.toString();
  return query ? `${path}?${query}` : path;
}

export function assetPreviewUrl(asset: Pick<PhotoAsset, "id" | "preview_url">): string {
  return asset.preview_url
    ? absoluteApiPath(asset.preview_url)
    : `${apiClient.baseUrl}/assets/${encodeURIComponent(asset.id)}/preview`;
}

export function assetDownloadUrl(asset: Pick<PhotoAsset, "id">): string {
  return `${apiClient.baseUrl}/assets/${encodeURIComponent(asset.id)}/download`;
}

/** The video's playback copy (`GET /assets/{id}/playback`, Range supported), or null when it has none. */
export function assetPlaybackUrl(asset: Pick<PhotoAsset, "playback_url">): string | null {
  return asset.playback_url ? absoluteApiPath(asset.playback_url) : null;
}

/** What the viewer plays: `src`, and the original to switch to once if `src` (the playback copy) fails to load. */
export type VideoSource = { fallbackSrc: string | null; src: string };

/**
 * The streamed original when it is on this device, else the lighter playback copy when one exists (with the original
 * as its fallback), else the original. There is no quality choice; downloads always use the original.
 */
export function videoSourceFor(asset: Pick<PhotoAsset, "id" | "locally_available" | "playback_url">): VideoSource {
  const original = absoluteApiPath(assetContentPath(asset.id));
  const playback = asset.locally_available === true ? null : assetPlaybackUrl(asset);
  return playback ? { fallbackSrc: original, src: playback } : { fallbackSrc: null, src: original };
}

/** The Motion Photo's embedded MP4 (`GET /assets/{id}/motion`, Range supported; 404 when not a Motion Photo). */
export function motionVideoUrl(assetId: string): string {
  return `${apiClient.baseUrl}/assets/${encodeURIComponent(assetId)}/motion`;
}

/** Appends a page's groups, merging the boundary day when consecutive pages share it. */
export function mergeTimelineGroups(current: PhotoTimelineGroup[], next: PhotoTimelineGroup[]): PhotoTimelineGroup[] {
  const merged = current.slice();
  for (const group of next) {
    const last = merged[merged.length - 1];
    if (last && last.date === group.date) {
      merged[merged.length - 1] = { assets: [...last.assets, ...group.assets], date: last.date };
    } else {
      merged.push(group);
    }
  }
  return merged;
}

function normalizeTimelineResponse(raw: unknown): PhotoTimelineResponse {
  if (!isRecord(raw)) {
    return { groups: [], next_cursor: null };
  }

  if (Array.isArray(raw.groups)) {
    return {
      groups: raw.groups.map(normalizeTimelineGroup).filter((group) => group.assets.length > 0),
      next_cursor: typeof raw.next_cursor === "string" ? raw.next_cursor : null,
    };
  }

  if (Array.isArray(raw.items)) {
    return {
      groups: groupAssetsByDate(raw.items.map(normalizePhotoAsset)),
      next_cursor: typeof raw.next_cursor === "string" ? raw.next_cursor : null,
    };
  }

  return { groups: [], next_cursor: null };
}

function normalizeTimelineGroup(raw: unknown): PhotoTimelineGroup {
  if (!isRecord(raw)) {
    return { assets: [], date: fallbackDate };
  }

  const rawAssets = Array.isArray(raw.assets) ? raw.assets : [];
  return {
    assets: rawAssets.map(normalizePhotoAsset),
    date: typeof raw.date === "string" ? raw.date : typeof raw.day === "string" ? raw.day : fallbackDate,
  };
}

function groupAssetsByDate(assets: PhotoAsset[]): PhotoTimelineGroup[] {
  const groups: PhotoTimelineGroup[] = [];

  for (const asset of assets) {
    const date = (asset.taken_local ?? asset.taken_at ?? asset.created_at).slice(0, 10) || fallbackDate;
    const last = groups[groups.length - 1];
    if (last && last.date === date) {
      last.assets.push(asset);
    } else {
      groups.push({ assets: [asset], date });
    }
  }

  return groups;
}

const mediaSubtypes = new Set<string>([
  "photo",
  "video",
  "motion_photo",
  "screenshot",
  "screen_recording",
  "panorama",
  "burst",
]);
const sourceKinds = new Set<string>(["phone_folder", "folder_backup", "upload", "share", "telegram", "takeout"]);

export function normalizePhotoAsset(raw: unknown): PhotoAsset {
  if (!isRecord(raw)) {
    throw new TypeError("Invalid photo asset response");
  }

  const id = stringValue(raw.id, "asset");
  const kind = assetKinds.has(stringValue(raw.kind, "image"))
    ? (stringValue(raw.kind, "image") as PhotoAssetKind)
    : "image";
  const subtype = optionalString(raw.media_subtype);
  const rotation = numberValue(raw.rotation);

  return {
    created_at: stringValue(raw.created_at, new Date(0).toISOString()),
    date_estimated: raw.date_estimated === true,
    duration_ms: optionalNumber(raw.duration_ms),
    exif: isRecord(raw.exif) ? normalizeExif(raw.exif) : null,
    favorite: Boolean(raw.favorite),
    filename: stringValue(raw.filename, stringValue(raw.title, id)),
    height: optionalNumber(raw.height),
    id,
    kind,
    locally_available: raw.locally_available === true,
    media_subtype: subtype && mediaSubtypes.has(subtype) ? (subtype as PhotoMediaSubtype) : null,
    mime_type: stringValue(raw.mime_type, kind === "video" ? "video/mp4" : "image/jpeg"),
    motion: raw.motion === true,
    placement: raw.placement === "manual" ? "manual" : "auto",
    playback_url: optionalString(raw.playback_url),
    preview_url: optionalString(raw.preview_url),
    previous_version_id: optionalString(raw.previous_version_id),
    processing_state: stringValue(raw.processing_state, "created") as PhotoProcessingState,
    replaced_by: optionalString(raw.replaced_by),
    rotation: [0, 90, 180, 270].includes(rotation) ? rotation : 0,
    size_bytes: numberValue(raw.size_bytes),
    sources: Array.isArray(raw.sources) ? raw.sources.filter(isRecord).map(normalizeSource) : [],
    taken_at: optionalString(raw.taken_at),
    taken_local: optionalString(raw.taken_local),
    taken_offset_min: optionalNumber(raw.taken_offset_min),
    taken_source: optionalString(raw.taken_source) as PhotoCaptureSource | null,
    thumbhash: optionalString(raw.thumbhash),
    thumbnail_etag: "thumbnail_etag" in raw ? optionalString(raw.thumbnail_etag) : undefined,
    thumbnail_url: optionalString(raw.thumbnail_url),
    updated_at: stringValue(raw.updated_at, stringValue(raw.created_at, new Date(0).toISOString())),
    width: optionalNumber(raw.width),
    // Only shared spaces say who added something, and only once it is known.
    ...(isRecord(raw.added_by) && typeof raw.added_by.user_id === "number"
      ? { added_by: { name: optionalString(raw.added_by.name), user_id: raw.added_by.user_id } }
      : {}),
    ...(typeof raw.space_id === "string" ? { space_id: raw.space_id } : {}),
  };
}

function normalizeExif(raw: Record<string, unknown>): ExifSummary {
  return {
    camera_make: optionalString(raw.camera_make),
    camera_model: optionalString(raw.camera_model),
    exposure_display: optionalString(raw.exposure_display),
    exposure_time_s: optionalNumber(raw.exposure_time_s),
    f_number: optionalNumber(raw.f_number),
    focal_length_mm: optionalNumber(raw.focal_length_mm),
    iso: optionalNumber(raw.iso),
    latitude: optionalNumber(raw.latitude),
    lens_model: optionalString(raw.lens_model),
    longitude: optionalNumber(raw.longitude),
  };
}

function normalizeSource(raw: Record<string, unknown>): PhotoAssetSource {
  const kind = stringValue(raw.kind, "upload");
  return {
    added_at: stringValue(raw.added_at, new Date(0).toISOString()),
    device_id: stringValue(raw.device_id, ""),
    device_name: optionalString(raw.device_name),
    kind: sourceKinds.has(kind) ? (kind as AssetSourceKind) : "upload",
    label: optionalString(raw.label),
  };
}

function normalizeMonth(raw: Record<string, unknown>): TimelineMonth {
  return {
    count: numberValue(raw.count),
    first_cursor: stringValue(raw.first_cursor, ""),
    month: stringValue(raw.month, fallbackDate.slice(0, 7)),
  };
}

function normalizeMemory(raw: Record<string, unknown>): PhotoMemory {
  return {
    count: numberValue(raw.count),
    cover_asset_id: stringValue(raw.cover_asset_id, ""),
    cursor: stringValue(raw.cursor, ""),
    day: stringValue(raw.day, fallbackDate),
    years_ago: numberValue(raw.years_ago),
  };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function stringValue(value: unknown, fallback: string): string {
  return typeof value === "string" && value.trim() ? value : fallback;
}

function optionalString(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value : null;
}

function numberValue(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) ? value : 0;
}

function optionalNumber(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}
