import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Asset } from "../../../api/photos";
import { makePhotoAsset } from "../../../test/photos/fixtures";
import { neighborsToPreload, preloadFallbackDelayMs, preloadUrl, usePreloadNeighbors } from "./usePreloadNeighbors";

class FakeImage {
  static created: FakeImage[] = [];
  decoding = "";
  onerror: (() => void) | null = null;
  onload: (() => void) | null = null;
  src = "";

  constructor() {
    FakeImage.created.push(this);
  }

  decode() {
    return Promise.resolve();
  }
}

function photo(id: string): Asset {
  return makePhotoAsset({ id, preview_url: `/api/assets/${id}/preview` });
}

function sources() {
  return FakeImage.created.map((image) => image.src);
}

describe("usePreloadNeighbors", () => {
  beforeEach(() => {
    FakeImage.created = [];
    vi.stubGlobal("Image", FakeImage);
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("warms previews in priority order, two at a time", async () => {
    const assets = [photo("a"), photo("b"), photo("c")];
    renderHook(() => usePreloadNeighbors(assets, true));

    expect(sources()).toEqual([preloadUrl(assets[0]), preloadUrl(assets[1])]);

    await act(async () => {
      FakeImage.created[0].onload?.();
    });
    expect(sources()).toEqual(assets.map(preloadUrl));
  });

  it("waits for the current item or a short delay", () => {
    vi.useFakeTimers();
    const assets = [photo("a")];
    renderHook(() => usePreloadNeighbors(assets, false));

    expect(FakeImage.created).toHaveLength(0);
    act(() => {
      vi.advanceTimersByTime(preloadFallbackDelayMs);
    });
    expect(sources()).toEqual([preloadUrl(assets[0])]);
  });

  it("warms only a video's poster preview, never its stream", () => {
    const video = makePhotoAsset({ id: "v", kind: "video", preview_url: "/api/assets/v/preview" });
    renderHook(() => usePreloadNeighbors([video], true));

    expect(sources()).toEqual(["/api/assets/v/preview"]);
  });

  it("does not warm the same preview twice when the list changes", async () => {
    const first = [photo("a"), photo("b")];
    const { rerender } = renderHook(({ assets }) => usePreloadNeighbors(assets, true), {
      initialProps: { assets: first },
    });
    expect(FakeImage.created).toHaveLength(2);

    rerender({ assets: [photo("b"), photo("c")] });
    // Both slots are still busy with a and b.
    expect(FakeImage.created).toHaveLength(2);

    await act(async () => {
      FakeImage.created[0].onload?.();
    });
    expect(sources()).toEqual([preloadUrl(first[0]), preloadUrl(first[1]), preloadUrl(photo("c"))]);
  });
});

describe("neighborsToPreload", () => {
  it("orders next, previous, next + 1, previous - 1 and skips missing ends", () => {
    const items = ["a", "b", "c", "d", "e"];
    expect(neighborsToPreload(items, 2)).toEqual(["d", "b", "e", "a"]);
    expect(neighborsToPreload(items, 0)).toEqual(["b", "c"]);
    expect(neighborsToPreload(items, 4)).toEqual(["d", "c"]);
    expect(neighborsToPreload(items, -1)).toEqual([]);
  });
});
