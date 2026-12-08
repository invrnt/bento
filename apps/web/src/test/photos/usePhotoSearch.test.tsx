import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { SearchPhotoResult } from "../../api/photos";
import { usePhotoSearch } from "../../features/photos/usePhotoSearch";

const hit = { asset_id: "asset_1", id: "hit_1", reason: "playa", title: "playa.jpg" } as SearchPhotoResult;

describe("usePhotoSearch", () => {
  it("stays idle for a blank query", () => {
    const searchPhotos = vi.fn();
    const { result } = renderHook(() => usePhotoSearch({ searchPhotos }, "   "));

    expect(result.current).toEqual({ results: [], state: "idle" });
    expect(searchPhotos).not.toHaveBeenCalled();
  });

  it("searches the trimmed query and exposes the results", async () => {
    const searchPhotos = vi.fn().mockResolvedValue({ items: [hit], next_cursor: null });
    const { result } = renderHook(() => usePhotoSearch({ searchPhotos }, " playa "));

    expect(result.current.state).toBe("loading");
    await waitFor(() => expect(result.current.state).toBe("ready"));
    expect(searchPhotos).toHaveBeenCalledWith("playa");
    expect(result.current.results).toEqual([hit]);
  });

  it("reports errors without results", async () => {
    const searchPhotos = vi.fn().mockRejectedValue(new Error("down"));
    const { result } = renderHook(() => usePhotoSearch({ searchPhotos }, "playa"));

    await waitFor(() => expect(result.current.state).toBe("error"));
    expect(result.current.results).toEqual([]);
  });

  it("drops a stale response when the query changes", async () => {
    let resolveFirst: (value: { items: SearchPhotoResult[]; next_cursor: null }) => void = () => undefined;
    const searchPhotos = vi
      .fn()
      .mockImplementationOnce(() => new Promise((resolve) => (resolveFirst = resolve)))
      .mockResolvedValueOnce({ items: [], next_cursor: null });
    const { rerender, result } = renderHook(({ query }) => usePhotoSearch({ searchPhotos }, query), {
      initialProps: { query: "pla" },
    });

    rerender({ query: "playa" });
    await waitFor(() => expect(result.current.state).toBe("ready"));
    await act(async () => {
      resolveFirst({ items: [hit], next_cursor: null });
    });

    expect(result.current.results).toEqual([]);
  });

  it("goes back to idle when the query is cleared", async () => {
    const searchPhotos = vi.fn().mockResolvedValue({ items: [hit], next_cursor: null });
    const { rerender, result } = renderHook(({ query }) => usePhotoSearch({ searchPhotos }, query), {
      initialProps: { query: "playa" },
    });
    await waitFor(() => expect(result.current.state).toBe("ready"));

    rerender({ query: "" });

    expect(result.current).toEqual({ results: [], state: "idle" });
  });
});
