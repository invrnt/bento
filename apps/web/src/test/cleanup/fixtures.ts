import { vi } from "vitest";
import type { CleanupApi, CleanupGroup, CleanupKind, CleanupReview } from "../../api/cleanup";
import type { PhotoAsset } from "../../api/photos";
import { makePhotoAsset } from "../photos/fixtures";

export function photo(id: string, overrides: Partial<PhotoAsset> = {}): PhotoAsset {
  return makePhotoAsset({ filename: `${id}.jpg`, id, size_bytes: 1_000_000, ...overrides });
}

export function group(key: string, assets: PhotoAsset[], overrides: Partial<CleanupGroup> = {}): CleanupGroup {
  return {
    assets,
    keep_asset_id: null,
    key,
    selected_asset_ids: [],
    selected_bytes: 0,
    total_bytes: assets.reduce((sum, asset) => sum + (asset.size_bytes ?? 0), 0),
    ...overrides,
  };
}

export function review(
  kind: CleanupKind,
  groups: CleanupGroup[],
  overrides: Partial<CleanupReview> = {},
): CleanupReview {
  return { groups, kind, pending: 0, selected_bytes: 0, truncated: false, ...overrides };
}

/** A burst: `a` kept, `b` and `c` suggested, `fav` a favorite. */
export function burstReview(): CleanupReview {
  return review("similar", [
    group("a", [photo("a"), photo("b"), photo("c", { size_bytes: 3_000_000 }), photo("fav", { favorite: true })], {
      keep_asset_id: "a",
      selected_asset_ids: ["b", "c"],
    }),
  ]);
}

export function makeCleanupApi(overrides: Partial<CleanupApi> = {}): CleanupApi {
  return {
    getReview: vi.fn().mockImplementation(async (kind: CleanupKind) => review(kind, [])),
    moveToTrash: vi.fn().mockImplementation(async (ids: string[]) => ids.length),
    ...overrides,
  };
}
