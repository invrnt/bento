import { vi } from "vitest";

import type { PhotoAsset, PhotosApi } from "../../api/photos";

/** A complete `PhotoAsset` (contract §3.4) for UI tests; override only what the test cares about. */
export function makePhotoAsset(overrides: Partial<PhotoAsset> = {}): PhotoAsset {
  return {
    created_at: "2026-06-20T10:00:00.000Z",
    date_estimated: false,
    duration_ms: null,
    exif: null,
    favorite: false,
    filename: "playa.jpg",
    height: 1080,
    id: "asset_1",
    kind: "image",
    media_subtype: null,
    mime_type: "image/jpeg",
    motion: false,
    placement: "auto",
    preview_url: "/preview.jpg",
    previous_version_id: null,
    processing_state: "indexed",
    replaced_by: null,
    rotation: 0,
    size_bytes: 120,
    sources: [],
    taken_at: "2026-06-20T10:00:00.000Z",
    taken_local: "2026-06-20T10:00:00.000000",
    taken_offset_min: 0,
    taken_source: "exif_offset",
    thumbhash: null,
    thumbnail_url: "/thumb.jpg",
    updated_at: "2026-06-20T10:00:00.000Z",
    width: 1920,
    ...overrides,
  };
}

/** `PhotosApi` with empty, successful defaults for every method. */
export function makePhotosApi(overrides: Partial<PhotosApi> = {}): PhotosApi {
  return {
    bulkAction: vi.fn().mockResolvedValue({ count: 0 }),
    createSelection: vi.fn().mockResolvedValue({ count: 0, selection_id: "selection_1" }),
    editDate: vi.fn().mockResolvedValue(makePhotoAsset()),
    getMemories: vi.fn().mockResolvedValue([]),
    getPhoto: vi.fn().mockResolvedValue(makePhotoAsset()),
    getTimeline: vi.fn().mockResolvedValue({ groups: [], next_cursor: null }),
    getTimelineIndex: vi.fn().mockResolvedValue({ months: [] }),
    rotatePhoto: vi.fn().mockResolvedValue(makePhotoAsset()),
    saveEditedCopy: vi.fn().mockResolvedValue(makePhotoAsset({ id: "ast_copy" })),
    searchPhotos: vi.fn().mockResolvedValue({ items: [], next_cursor: null }),
    toggleFavorite: vi.fn().mockResolvedValue(makePhotoAsset()),
    uploadPhoto: vi.fn().mockResolvedValue(makePhotoAsset()),
    ...overrides,
  };
}
