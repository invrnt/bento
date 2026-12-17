import type { TakeoutImport, TakeoutPreview } from "../../api/takeout";
import { createTakeoutApi } from "../../api/takeout";
import type { TakeoutPickers } from "../../features/takeout/useTakeoutImport";
import { fakeApi } from "../core/testkit";

export const zips = ["/home/ana/takeout-001.zip", "/home/ana/takeout-002.zip"];

export const preview: TakeoutPreview = {
  albums: [
    { items: 214, key: "Vacaciones en Cartagena", title: "Vacaciones en Cartagena" },
    { items: 12, key: "Cumpleaños", title: "Cumpleaños" },
    { items: 3, key: "Cumpleaños(1)", title: "Cumpleaños" },
  ],
  edited_copies: 88,
  favorites: 312,
  photos: 8412,
  skipped_trash: 40,
  sources: zips.map((path) => ({ entries: 18234, kind: "zip" as const, path })),
  total_bytes: 52_311_223_344,
  videos: 1203,
  with_location: 6120,
  without_sidecar: 14,
};

export function takeoutImport(overrides: Partial<TakeoutImport> = {}): TakeoutImport {
  return {
    albums: 24,
    created_at: "2026-12-17T01:00:00Z",
    current: "Photos from 2019/IMG_20190704_101112.jpg",
    duplicates: 1200,
    errors: [],
    failed: 3,
    finished_at: null,
    id: "tki_1",
    imported: 4012,
    reason: null,
    skipped: 40,
    sources: zips.map((path) => ({ available: true, kind: "zip" as const, path })),
    status: "importing",
    total: 9615,
    updated_at: "2026-12-17T01:20:00Z",
    ...overrides,
  };
}

/** A Takeout API over the shared fake fetcher, plus the pickers the desktop bridge would provide. */
export function takeoutFakes(routes: Parameters<typeof fakeApi>[0] = {}, picked: string[] = zips) {
  const api = fakeApi({ "GET /imports/takeout": { imports: [] }, ...routes });
  const pickers: TakeoutPickers = {
    available: () => true,
    pickFolder: async () => "/media/usb/Takeout",
    pickZips: async () => picked,
  };
  return { api, pickers, takeout: createTakeoutApi(api.client) };
}
