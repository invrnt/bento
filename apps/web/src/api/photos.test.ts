import { describe, expect, it, vi } from "vitest";
import type { PhotoTimelineGroup } from "./photos";
import { assetPlaybackUrl, createPhotosApi, mergeTimelineGroups, motionVideoUrl, videoSourceFor } from "./photos";

type Call = { options?: { body?: unknown; method?: string }; path: string };

function fakeRequest(response: unknown) {
  const calls: Call[] = [];
  const request = vi.fn(
    async (path: string, options?: { body?: BodyInit | Record<string, unknown>; method?: string }) => {
      calls.push({ options, path });
      return response;
    },
  );
  return { calls, request: request as unknown as Parameters<typeof createPhotosApi>[0] };
}

const rawAsset = {
  created_at: "2026-06-20T10:00:00+00:00",
  date_estimated: true,
  favorite: false,
  filename: "IMG_20260620_100000.jpg",
  height: 3000,
  id: "ast_1",
  kind: "image",
  media_subtype: "motion_photo",
  mime_type: "image/jpeg",
  motion: true,
  placement: "manual",
  processing_state: "indexed",
  rotation: 90,
  size_bytes: 1234,
  sources: [
    {
      added_at: "2026-06-20T10:00:00+00:00",
      device_id: "dev_1",
      device_name: "Pixel",
      kind: "phone_folder",
      label: "Cámara",
    },
  ],
  taken_local: "2026-06-20T05:00:00.000000",
  taken_offset_min: -300,
  taken_source: "filename",
  thumbhash: "P/ADBwA=",
  updated_at: "2026-06-20T10:00:00+00:00",
  width: 4000,
};

describe("photos api", () => {
  it("requests the timeline with cursor, limit and a non-default filter", async () => {
    const { calls, request } = fakeRequest({
      groups: [{ assets: [rawAsset], date: "2026-06-20" }],
      next_cursor: "k.abc",
    });
    const api = createPhotosApi(request);

    const page = await api.getTimeline({ cursor: "k.prev", filter: "album:alb_1", limit: 120 });

    expect(calls[0].path).toBe("/photos/timeline?limit=120&cursor=k.prev&filter=album%3Aalb_1");
    expect(page.next_cursor).toBe("k.abc");
    expect(page.groups[0].assets[0]).toMatchObject({
      date_estimated: true,
      media_subtype: "motion_photo",
      motion: true,
      placement: "manual",
      rotation: 90,
      taken_local: "2026-06-20T05:00:00.000000",
      taken_offset_min: -300,
      taken_source: "filename",
      thumbhash: "P/ADBwA=",
      width: 4000,
    });
    expect(page.groups[0].assets[0].sources[0]).toEqual(rawAsset.sources[0]);
  });

  it("omits the filter for 'all' and fills defaults for missing new fields", async () => {
    const { calls, request } = fakeRequest({
      groups: [{ assets: [{ id: "ast_2", kind: "image" }], date: "2026-06-19" }],
      next_cursor: null,
    });
    const page = await createPhotosApi(request).getTimeline({ filter: "all" });

    expect(calls[0].path).toBe("/photos/timeline?limit=60");
    expect(page.groups[0].assets[0]).toMatchObject({
      date_estimated: false,
      duration_ms: null,
      locally_available: false,
      motion: false,
      placement: "auto",
      playback_url: null,
      previous_version_id: null,
      replaced_by: null,
      rotation: 0,
      sources: [],
      taken_local: null,
      thumbhash: null,
    });
  });

  it("loads the month index for a filter", async () => {
    const { calls, request } = fakeRequest({ months: [{ count: 12, first_cursor: "k.m", month: "2026-06" }] });
    const index = await createPhotosApi(request).getTimelineIndex("favorites");

    expect(calls[0].path).toBe("/photos/timeline/index?filter=favorites");
    expect(index.months).toEqual([{ count: 12, first_cursor: "k.m", month: "2026-06" }]);
  });

  it("creates selections and runs bulk actions", async () => {
    const selection = fakeRequest({ count: 40, selection_id: "sel_1" });
    await expect(
      createPhotosApi(selection.request).createSelection({ from_local: "2026-06", to_local: "2026-05" }),
    ).resolves.toEqual({ count: 40, selection_id: "sel_1" });
    expect(selection.calls[0]).toEqual({
      options: { body: { asset_ids: [], filter: "all", from_local: "2026-06", to_local: "2026-05" }, method: "POST" },
      path: "/photos/selection",
    });

    const bulk = fakeRequest({ count: 40 });
    await expect(
      createPhotosApi(bulk.request).bulkAction({ action: "shift_date", delta_minutes: 60, selection_id: "sel_1" }),
    ).resolves.toEqual({ count: 40 });
    expect(bulk.calls[0]).toEqual({
      options: { body: { action: "shift_date", delta_minutes: 60, selection_id: "sel_1" }, method: "POST" },
      path: "/photos/bulk",
    });
  });

  it("edits the date and rotates a photo", async () => {
    const edit = fakeRequest(rawAsset);
    await createPhotosApi(edit.request).editDate("ast 1", { offset_min: -300, taken_local: "2026-06-20T05:00:00" });
    expect(edit.calls[0]).toEqual({
      options: { body: { offset_min: -300, taken_local: "2026-06-20T05:00:00" }, method: "PATCH" },
      path: "/photos/ast%201/date",
    });

    const rotate = fakeRequest(rawAsset);
    const rotated = await createPhotosApi(rotate.request).rotatePhoto("ast_1", -90);
    expect(rotate.calls[0]).toEqual({
      options: { body: { degrees: -90 }, method: "POST" },
      path: "/photos/ast_1/rotate",
    });
    expect(rotated.rotation).toBe(90);
  });

  it("loads memories for a day", async () => {
    const item = { count: 5, cover_asset_id: "ast_1", cursor: "k.x", day: "2025-11-29", years_ago: 1 };
    const { calls, request } = fakeRequest({ items: [item] });

    await expect(createPhotosApi(request).getMemories("2026-11-29")).resolves.toEqual([item]);
    expect(calls[0].path).toBe("/photos/memories?today=2026-11-29");
  });

  it("keeps the playback copy URL and whether the original is on this device", async () => {
    const { request } = fakeRequest({
      ...rawAsset,
      kind: "video",
      locally_available: true,
      playback_url: "/api/assets/ast_1/playback",
    });

    await expect(createPhotosApi(request).getPhoto("ast_1")).resolves.toMatchObject({
      locally_available: true,
      playback_url: "/api/assets/ast_1/playback",
    });
  });

  it("plays the local original, else the playback copy with the original as fallback, else the original", () => {
    const original = "/api/assets/ast_1/content";
    const playback = "/api/assets/ast_1/playback";

    expect(videoSourceFor({ id: "ast_1", locally_available: true, playback_url: playback })).toEqual({
      fallbackSrc: null,
      src: original,
    });
    expect(videoSourceFor({ id: "ast_1", locally_available: false, playback_url: playback })).toEqual({
      fallbackSrc: original,
      src: playback,
    });
    expect(videoSourceFor({ id: "ast_1", locally_available: false, playback_url: null })).toEqual({
      fallbackSrc: null,
      src: original,
    });
    expect(videoSourceFor({ id: "ast_1" })).toEqual({ fallbackSrc: null, src: original });
    expect(assetPlaybackUrl({ playback_url: null })).toBeNull();
  });

  it("builds the motion video URL", () => {
    expect(motionVideoUrl("ast/1")).toMatch(/\/assets\/ast%2F1\/motion$/);
  });

  it("merges the boundary day of consecutive pages", () => {
    const a = { id: "a" } as PhotoTimelineGroup["assets"][number];
    const b = { id: "b" } as PhotoTimelineGroup["assets"][number];
    const c = { id: "c" } as PhotoTimelineGroup["assets"][number];
    const first: PhotoTimelineGroup[] = [{ assets: [a], date: "2026-06-20" }];
    const merged = mergeTimelineGroups(first, [
      { assets: [b], date: "2026-06-20" },
      { assets: [c], date: "2026-06-19" },
    ]);

    expect(merged.map((group) => [group.date, group.assets.map((asset) => asset.id)])).toEqual([
      ["2026-06-20", ["a", "b"]],
      ["2026-06-19", ["c"]],
    ]);
    expect(first[0].assets).toHaveLength(1);
  });
});
