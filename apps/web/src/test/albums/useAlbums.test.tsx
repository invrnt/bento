import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { Album } from "../../api/albums";
import { applyRename, prependAlbum, useAlbum, useAlbums, withoutAssets } from "../../features/albums/useAlbums";
import { makePhotoAsset } from "../photos/fixtures";

function album(overrides: Partial<Album> = {}): Album {
  return {
    asset_ids: ["asset_1"],
    created_at: "2026-06-20T10:00:00.000Z",
    id: "album_1",
    title: "Viaje",
    updated_at: "2026-06-20T10:00:00.000Z",
    ...overrides,
  };
}

describe("album list helpers", () => {
  it("keeps the shown cover when a renamed album comes back without one", () => {
    const cover = makePhotoAsset();
    const renamed = applyRename([album({ cover_asset: cover }), album({ id: "album_2" })], album({ title: "Playa" }));

    expect(renamed[0]).toMatchObject({ cover_asset: cover, title: "Playa" });
    expect(renamed[1].title).toBe("Viaje");
  });

  it("puts a new album first without duplicating it", () => {
    const list = prependAlbum([album({ id: "album_2" }), album()], album({ title: "Nuevo" }));
    expect(list.map((item) => [item.id, item.title])).toEqual([
      ["album_1", "Nuevo"],
      ["album_2", "Viaje"],
    ]);
  });

  it("drops removed photos from an album", () => {
    expect(withoutAssets(album({ asset_ids: ["a", "b", "c"] }), ["b"]).asset_ids).toEqual(["a", "c"]);
  });
});

describe("useAlbums", () => {
  it("loads albums, creates one and ignores blank titles", async () => {
    const created = album({ id: "album_2", title: "Playa" });
    const api = {
      createAlbum: vi.fn().mockResolvedValue(created),
      listAlbums: vi.fn().mockResolvedValue({ albums: [album()], next_cursor: null }),
    };
    const { result } = renderHook(() => useAlbums(api));

    await waitFor(() => expect(result.current.loadState).toBe("ready"));
    expect(result.current.albums).toHaveLength(1);

    await act(async () => {
      expect(await result.current.create("   ")).toBe(false);
    });
    expect(api.createAlbum).not.toHaveBeenCalled();

    await act(async () => {
      expect(await result.current.create(" Playa ")).toBe(true);
    });
    expect(api.createAlbum).toHaveBeenCalledWith("Playa");
    expect(result.current.albums.map((item) => item.id)).toEqual(["album_2", "album_1"]);

    act(() => result.current.removeAlbum(created));
    expect(result.current.albums.map((item) => item.id)).toEqual(["album_1"]);
  });

  it("shows the error message and loads again on retry", async () => {
    const listAlbums = vi
      .fn()
      .mockRejectedValueOnce(new Error("Sin conexión"))
      .mockResolvedValueOnce({ albums: [], next_cursor: null });
    const { result } = renderHook(() => useAlbums({ createAlbum: vi.fn(), listAlbums }));

    await waitFor(() => expect(result.current.loadState).toBe("error"));
    expect(result.current.error).toBe("Sin conexión");

    act(() => result.current.retry());

    await waitFor(() => expect(result.current.loadState).toBe("ready"));
    expect(result.current.error).toBeNull();
    expect(listAlbums).toHaveBeenCalledTimes(2);
  });
});

describe("useAlbum", () => {
  it("loads one album and applies renames and removals locally", async () => {
    const getAlbum = vi.fn().mockResolvedValue(album({ asset_ids: ["a", "b"] }));
    const { result } = renderHook(() => useAlbum({ getAlbum }, "album_1"));

    await waitFor(() => expect(result.current.loadState).toBe("ready"));
    expect(getAlbum).toHaveBeenCalledWith("album_1");

    act(() => result.current.renameAlbum(album({ title: "Playa", updated_at: "2026-07-01T00:00:00.000Z" })));
    act(() => result.current.removeAssets(["a"]));

    expect(result.current.album).toMatchObject({ asset_ids: ["b"], title: "Playa" });
  });
});
