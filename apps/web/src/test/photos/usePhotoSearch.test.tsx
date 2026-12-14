import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { PhotoAsset, PhotosApi, SearchPhotoResult } from "../../api/photos";
import { groupByDay, usePhotoSearch } from "../../features/photos/usePhotoSearch";
import { makePhotoAsset } from "./fixtures";

const hit = { asset_id: "asset_1", id: "hit_1", reason: "playa", title: "playa.jpg" } as SearchPhotoResult;
const beach = makePhotoAsset({ id: "asset_1" });

function api(searchPhotos: ReturnType<typeof vi.fn<PhotosApi["searchPhotos"]>>, photos: PhotoAsset[] = [beach]) {
  return {
    getPhoto: vi.fn(async (id: string) => {
      const photo = photos.find((candidate) => candidate.id === id);
      if (!photo) throw new Error("not_found");
      return photo;
    }),
    searchPhotos,
  };
}

describe("usePhotoSearch", () => {
  it("is an empty, ready timeline for a blank query", () => {
    const searchPhotos = vi.fn<PhotosApi["searchPhotos"]>();
    const client = api(searchPhotos);
    const { result } = renderHook(() => usePhotoSearch(client, "   "));

    expect(result.current).toMatchObject({ days: [], hasMore: false, status: "ready" });
    expect(searchPhotos).not.toHaveBeenCalled();
  });

  it("searches the trimmed query and loads the found photos as day groups", async () => {
    const searchPhotos = vi
      .fn<PhotosApi["searchPhotos"]>()
      .mockResolvedValue({ items: [hit, { ...hit, id: "hit_1_text" }], next_cursor: null });
    const client = api(searchPhotos);
    const { result } = renderHook(() => usePhotoSearch(client, " playa "));

    expect(result.current.status).toBe("loading");
    await waitFor(() => expect(result.current.status).toBe("ready"));
    expect(searchPhotos).toHaveBeenCalledWith("playa", { limit: 100 });
    // Two hits of one photo (its name and its text) are one tile.
    expect(client.getPhoto).toHaveBeenCalledTimes(1);
    expect(result.current.days).toEqual([{ assets: [beach], date: "2026-06-20" }]);
  });

  it("leaves out a found photo that can no longer be loaded", async () => {
    const gone = { ...hit, asset_id: "asset_gone", id: "hit_gone" };
    const searchPhotos = vi
      .fn<PhotosApi["searchPhotos"]>()
      .mockResolvedValue({ items: [gone, hit], next_cursor: null });
    const client = api(searchPhotos);
    const { result } = renderHook(() => usePhotoSearch(client, "playa"));

    await waitFor(() => expect(result.current.status).toBe("ready"));
    expect(result.current.days.flatMap((day) => day.assets)).toEqual([beach]);
  });

  it("reports errors without results", async () => {
    const searchPhotos = vi.fn<PhotosApi["searchPhotos"]>().mockRejectedValue(new Error("down"));
    const client = api(searchPhotos);
    const { result } = renderHook(() => usePhotoSearch(client, "playa"));

    await waitFor(() => expect(result.current.status).toBe("error"));
    expect(result.current.days).toEqual([]);
  });

  it("drops a stale response when the query changes", async () => {
    let resolveFirst: (value: { items: SearchPhotoResult[]; next_cursor: null }) => void = () => undefined;
    const searchPhotos = vi
      .fn()
      .mockImplementationOnce(() => new Promise((resolve) => (resolveFirst = resolve)))
      .mockResolvedValueOnce({ items: [], next_cursor: null });
    const client = api(searchPhotos);
    const { rerender, result } = renderHook(({ query }) => usePhotoSearch(client, query), {
      initialProps: { query: "pla" },
    });

    rerender({ query: "playa" });
    await waitFor(() => expect(result.current.status).toBe("ready"));
    await act(async () => {
      resolveFirst({ items: [hit], next_cursor: null });
    });

    expect(result.current.days).toEqual([]);
  });

  it("patches, removes and refreshes its photos like a timeline", async () => {
    const searchPhotos = vi.fn<PhotosApi["searchPhotos"]>().mockResolvedValue({ items: [hit], next_cursor: null });
    const client = api(searchPhotos);
    const { result } = renderHook(() => usePhotoSearch(client, "playa"));
    await waitFor(() => expect(result.current.days).toHaveLength(1));

    act(() => result.current.patchAsset({ ...beach, favorite: true }));
    expect(result.current.days[0].assets[0].favorite).toBe(true);

    await act(async () => {
      await result.current.refresh();
    });
    await waitFor(() => expect(searchPhotos).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(result.current.days[0].assets[0].favorite).toBe(false));
    // The results stay on screen while they refresh.
    expect(result.current.status).toBe("ready");

    act(() => result.current.removeAssets(["asset_1"]));
    expect(result.current.days).toEqual([]);
  });

  it("goes back to the empty timeline when the query is cleared", async () => {
    const searchPhotos = vi.fn<PhotosApi["searchPhotos"]>().mockResolvedValue({ items: [hit], next_cursor: null });
    const client = api(searchPhotos);
    const { rerender, result } = renderHook(({ query }) => usePhotoSearch(client, query), {
      initialProps: { query: "playa" },
    });
    await waitFor(() => expect(result.current.days).toHaveLength(1));

    rerender({ query: "" });

    expect(result.current).toMatchObject({ days: [], status: "ready" });
  });
});

describe("groupByDay", () => {
  it("orders days and the photos inside them newest first", () => {
    const morning = makePhotoAsset({ id: "a", taken_local: "2026-06-20T08:00:00.000000" });
    const evening = makePhotoAsset({ id: "b", taken_local: "2026-06-20T20:00:00.000000" });
    const older = makePhotoAsset({ id: "c", taken_local: "2026-05-01T09:00:00.000000" });

    expect(groupByDay([older, morning, evening])).toEqual([
      { assets: [evening, morning], date: "2026-06-20" },
      { assets: [older], date: "2026-05-01" },
    ]);
  });
});
