import { absoluteApiPath, apiClient } from "./client";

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
  | "mediastore"
  | "filename"
  | "file_mtime"
  | "upload";

export type PhotoPlacement = "auto" | "manual";

export type AssetSourceKind = "phone_folder" | "folder_backup" | "upload" | "share" | "telegram";

/** `AssetSourceResponse`: where an asset came from ("Añadido desde <device>"). */
export type PhotoAssetSource = {
  added_at: string;
  device_id: string;
  device_name: string | null;
  kind: AssetSourceKind;
  label: string | null;
};

/** `ExifSummaryResponse`: camera facts for the info panel (detail only). */
export type ExifSummary = {
  camera_make: string | null;
  camera_model: string | null;
  exposure_display: string | null;
  exposure_time_s: number | null;
  f_number: number | null;
  focal_length_mm: number | null;
  iso: number | null;
  latitude: number | null;
  lens_model: string | null;
  longitude: number | null;
};

/** `AssetResponse` as the photo routes return it (contract §3.4). */
export type PhotoAsset = {
  created_at: string;
  date_estimated: boolean;
  duration_ms: number | null;
  /** Detail only. */
  exif?: ExifSummary | null;
  favorite: boolean;
  filename: string;
  height: number | null;
  id: string;
  kind: PhotoAssetKind;
  media_subtype: PhotoMediaSubtype | null;
  mime_type: string;
  motion: boolean;
  placement: PhotoPlacement;
  /** Detail only: id of the trashed original this edited version replaced. */
  previous_version_id: string | null;
  processing_state: PhotoProcessingState;
  preview_url?: string | null;
  replaced_by: string | null;
  /** Display-only user rotation in degrees: 0, 90, 180 or 270. */
  rotation: number;
  size_bytes: number;
  /** Detail only. */
  sources: PhotoAssetSource[];
  taken_at?: string | null;
  /** Naive local wall time "YYYY-MM-DDTHH:MM:SS.ffffff" — the timeline sort key. */
  taken_local: string | null;
  taken_offset_min: number | null;
  taken_source: PhotoCaptureSource | null;
  /** Base64 ThumbHash of the thumbnail (decode with `lib/thumbhash`). */
  thumbhash: string | null;
  /** Non-null once a resolvable thumbnail (local, remote, or packed) exists. */
  thumbnail_etag?: string | null;
  thumbnail_url?: string | null;
  updated_at: string;
  width: number | null;
};

export type Asset = PhotoAsset;

export type TimelineFilter =
  | "all"
  | "favorites"
  | "videos"
  | "screenshots"
  | "motion"
  | `album:${string}`
  | `device:${string}`;

export type PhotoTimelineGroup = {
  assets: PhotoAsset[];
  /** Local date "YYYY-MM-DD"; consecutive pages may repeat a day (see `mergeTimelineGroups`). */
  date: string;
};

export type PhotoTimelineResponse = {
  groups: PhotoTimelineGroup[];
  next_cursor: string | null;
};

export type PhotoTimelinePage = PhotoTimelineResponse;

export type TimelineMonth = {
  count: number;
  first_cursor: string;
  /** Local month "YYYY-MM". */
  month: string;
};

export type PhotoTimelineIndex = { months: TimelineMonth[] };

export type PhotoSelectionRequest = {
  asset_ids?: string[];
  filter?: TimelineFilter;
  /** Inclusive newest bound: a `taken_local` string or a "YYYY-MM" / "YYYY-MM-DD" prefix. */
  from_local?: string | null;
  /** Exclusive oldest bound, same format as `from_local`. */
  to_local?: string | null;
};

export type PhotoSelection = { count: number; selection_id: string };

export type PhotoBulkAction = "favorite" | "unfavorite" | "trash" | "add_to_album" | "move" | "shift_date" | "set_date";

export type PhotoBulkRequest = {
  action: PhotoBulkAction;
  album_id?: string;
  asset_ids?: string[];
  delta_minutes?: number;
  folder_id?: string;
  offset_min?: number | null;
  selection_id?: string | null;
  taken_local?: string;
};

export type PhotoBulkResponse = { count: number };

export type PhotoDateEdit = { offset_min: number | null; taken_local: string };

export type PhotoRotation = 90 | -90 | 180;

export type PhotoMemory = {
  count: number;
  cover_asset_id: string;
  cursor: string;
  day: string;
  years_ago: number;
};

export type TimelineOptions = { cursor?: string | null; filter?: TimelineFilter; limit?: number };

export type SearchPhotoResult = {
  asset_id: string | null;
  id: string;
  processing_state: PhotoProcessingState | null;
  reason: string;
  subtitle: string | null;
  thumbnail_url: string | null;
  title: string;
  type: string;
};

export type SearchPhotosResponse = {
  items: SearchPhotoResult[];
  next_cursor: string | null;
};

export type PhotosApi = {
  bulkAction(request: PhotoBulkRequest): Promise<PhotoBulkResponse>;
  createSelection(request: PhotoSelectionRequest): Promise<PhotoSelection>;
  editDate(assetId: string, edit: PhotoDateEdit): Promise<PhotoAsset>;
  getMemories(today: string): Promise<PhotoMemory[]>;
  getPhoto(assetId: string): Promise<PhotoAsset>;
  getTimeline(options?: TimelineOptions): Promise<PhotoTimelineResponse>;
  getTimelineIndex(filter?: TimelineFilter): Promise<PhotoTimelineIndex>;
  rotatePhoto(assetId: string, degrees: PhotoRotation): Promise<PhotoAsset>;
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

export function createPhotosApi(request: ApiRequest = apiClient.request): PhotosApi {
  return {
    async bulkAction(body) {
      const raw = await request<unknown>("/photos/bulk", { body: { ...body }, method: "POST" });
      return { count: isRecord(raw) ? numberValue(raw.count) : 0 };
    },

    async createSelection(body) {
      const raw = await request<unknown>("/photos/selection", {
        body: { asset_ids: [], filter: "all", ...body },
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

      const raw = await request<unknown>(`/photos/timeline?${params.toString()}`);
      return normalizeTimelineResponse(raw);
    },

    async getTimelineIndex(filter = "all") {
      const params = new URLSearchParams();
      if (filter !== "all") {
        params.set("filter", filter);
      }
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

    async searchPhotos(query, options = {}) {
      const params = new URLSearchParams();
      params.set("q", query);
      params.set("type", "photo");
      params.set("limit", String(options.limit ?? 30));
      if (options.cursor) {
        params.set("cursor", options.cursor);
      }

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
const sourceKinds = new Set<string>(["phone_folder", "folder_backup", "upload", "share", "telegram"]);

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
    media_subtype: subtype && mediaSubtypes.has(subtype) ? (subtype as PhotoMediaSubtype) : null,
    mime_type: stringValue(raw.mime_type, kind === "video" ? "video/mp4" : "image/jpeg"),
    motion: raw.motion === true,
    placement: raw.placement === "manual" ? "manual" : "auto",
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
