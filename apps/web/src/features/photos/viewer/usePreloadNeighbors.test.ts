import { act, renderHook } from "@testing-library/react";
import type { Mock } from "vitest";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Asset } from "../../../api/photos";
import { makePhotoAsset } from "../../../test/photos/fixtures";
import {
  adjacentNeighbors,
  neighborsToPreload,
  playbackWarmRange,
  playbackWarmUrl,
  playbackWarmUrls,
  preloadFallbackDelayMs,
  preloadUrl,
  usePlaybackWarmup,
  usePreloadNeighbors,
  warmPlaybackStart,
} from "./usePreloadNeighbors";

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

describe("adjacentNeighbors", () => {
  it("keeps only the next and previous entries of a neighborsToPreload list", () => {
    const items = ["a", "b", "c", "d", "e"];
    expect(adjacentNeighbors(neighborsToPreload(items, 2), { index: 2, total: 5 })).toEqual(["d", "b"]);
    expect(adjacentNeighbors(neighborsToPreload(items, 0), { index: 0, total: 5 })).toEqual(["b"]);
    expect(adjacentNeighbors(neighborsToPreload(items, 4), { index: 4, total: 5 })).toEqual(["d"]);
    expect(adjacentNeighbors(neighborsToPreload(items, 1), { index: 1, total: 5 })).toEqual(["c", "a"]);
    expect(adjacentNeighbors(["b", "c"], undefined)).toEqual([]);
  });
});

function streamingVideo(id: string, overrides: Partial<Asset> = {}): Asset {
  return makePhotoAsset({
    id,
    kind: "video",
    locally_available: false,
    playback_url: `/api/assets/${id}/playback`,
    preview_url: `/api/assets/${id}/preview`,
    ...overrides,
  });
}

describe("playbackWarmUrl", () => {
  it("warms only videos that will stream from their playback copy", () => {
    expect(playbackWarmUrl(streamingVideo("v"))).toBe("/api/assets/v/playback");
    expect(playbackWarmUrl(streamingVideo("v", { locally_available: true }))).toBeNull();
    expect(playbackWarmUrl(streamingVideo("v", { playback_url: null }))).toBeNull();
    expect(playbackWarmUrl(streamingVideo("v", { kind: "image" }))).toBeNull();
    expect(playbackWarmUrls([streamingVideo("a"), photo("p"), streamingVideo("a"), streamingVideo("b")])).toEqual([
      "/api/assets/a/playback",
      "/api/assets/b/playback",
    ]);
  });
});

function partialResponse(status = 206) {
  const cancel = vi.fn(async () => undefined);
  const arrayBuffer = vi.fn(async () => new ArrayBuffer(8));
  return { arrayBuffer, body: { cancel }, cancel, status };
}

describe("warmPlaybackStart", () => {
  it("requests the first MiB at low priority and reads it", async () => {
    const response = partialResponse();
    const fetcher = vi.fn(async () => response as unknown as Response);
    const controller = new AbortController();

    await warmPlaybackStart("/api/assets/v/playback", controller.signal, fetcher);

    expect(playbackWarmRange).toBe("bytes=0-1048575");
    expect(fetcher).toHaveBeenCalledWith("/api/assets/v/playback", {
      headers: { Range: "bytes=0-1048575" },
      priority: "low",
      signal: controller.signal,
    });
    expect(response.arrayBuffer).toHaveBeenCalledTimes(1);
    expect(response.cancel).not.toHaveBeenCalled();
  });

  it("cancels a whole-file response and ignores errors", async () => {
    const whole = partialResponse(200);
    await warmPlaybackStart(
      "/x",
      new AbortController().signal,
      vi.fn(async () => whole as unknown as Response),
    );
    expect(whole.arrayBuffer).not.toHaveBeenCalled();
    expect(whole.cancel).toHaveBeenCalledTimes(1);

    const failing = vi.fn(async () => {
      throw new TypeError("offline");
    });
    await expect(warmPlaybackStart("/x", new AbortController().signal, failing)).resolves.toBeUndefined();
  });
});

describe("usePlaybackWarmup", () => {
  let fetchMock: Mock<(url: string, init?: RequestInit) => Promise<unknown>>;

  beforeEach(() => {
    fetchMock = vi.fn<(url: string, init?: RequestInit) => Promise<unknown>>(async () => partialResponse());
    vi.stubGlobal("fetch", fetchMock);
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  function requested(): string[] {
    return fetchMock.mock.calls.map(([url]) => url);
  }

  /** Lets the warm-up requests finish (several promise hops). */
  async function settle() {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  }

  it("starts the adjacent videos' playback copies once ready, one request each", async () => {
    const neighbours = [streamingVideo("n"), streamingVideo("p")];
    const { rerender } = renderHook(({ ready }) => usePlaybackWarmup(neighbours, ready), {
      initialProps: { ready: true },
    });

    expect(requested()).toEqual(["/api/assets/n/playback", "/api/assets/p/playback"]);
    expect(fetchMock.mock.calls[0][1]).toMatchObject({ headers: { Range: playbackWarmRange }, priority: "low" });

    rerender({ ready: false });
    rerender({ ready: true });
    await settle();
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("skips photos, local originals and videos without a copy", () => {
    renderHook(() =>
      usePlaybackWarmup(
        [photo("a"), streamingVideo("b", { locally_available: true }), streamingVideo("c", { playback_url: null })],
        true,
      ),
    );
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("waits for the current item or a short delay", () => {
    vi.useFakeTimers();
    renderHook(() => usePlaybackWarmup([streamingVideo("n")], false));

    expect(fetchMock).not.toHaveBeenCalled();
    act(() => {
      vi.advanceTimersByTime(preloadFallbackDelayMs);
    });
    expect(requested()).toEqual(["/api/assets/n/playback"]);
  });

  it("aborts requests in flight when the neighbours change or on unmount", () => {
    const signals: AbortSignal[] = [];
    fetchMock.mockImplementation((_url, init) => {
      signals.push(init?.signal as AbortSignal);
      return new Promise(() => undefined);
    });
    const { rerender, unmount } = renderHook(({ assets }) => usePlaybackWarmup(assets, true), {
      initialProps: { assets: [streamingVideo("a")] },
    });

    rerender({ assets: [streamingVideo("b")] });
    expect(requested()).toEqual(["/api/assets/a/playback", "/api/assets/b/playback"]);
    expect(signals[0].aborted).toBe(true);
    expect(signals[1].aborted).toBe(false);

    unmount();
    expect(signals[1].aborted).toBe(true);
  });

  it("does not request a finished warm-up again when paging back", async () => {
    const { rerender } = renderHook(({ assets }) => usePlaybackWarmup(assets, true), {
      initialProps: { assets: [streamingVideo("a")] },
    });
    await settle();

    rerender({ assets: [streamingVideo("b")] });
    await settle();
    rerender({ assets: [streamingVideo("a")] });

    expect(requested()).toEqual(["/api/assets/a/playback", "/api/assets/b/playback"]);
  });
});
