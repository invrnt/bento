import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PhotoAsset } from "../../api/photos";
import type { ImageLoader } from "../../features/photos/slideshow/useSlideshow";
import { slideUrl, useSlideshow } from "../../features/photos/slideshow/useSlideshow";
import { makePhotoAsset } from "./fixtures";

function photo(id: string): PhotoAsset {
  return makePhotoAsset({ filename: `${id}.jpg`, id, preview_url: `/assets/${id}/preview` });
}

const photos = ["a", "b", "c", "d"].map(photo);

/** A loader whose loads settle only when the test says so. */
function manualLoader() {
  const pending = new Map<string, { reject: () => void; resolve: () => void }>();
  const load = vi.fn<ImageLoader>(
    (url) =>
      new Promise<void>((resolve, reject) => {
        pending.set(url, { reject: () => reject(new Error("broken")), resolve });
      }),
  );
  return {
    load,
    async fail(id: string) {
      await act(async () => pending.get(slideUrl(photo(id)))?.reject());
    },
    async finish(id: string) {
      await act(async () => pending.get(slideUrl(photo(id)))?.resolve());
    },
    requested: () => load.mock.calls.map(([url]) => url),
  };
}

/** A loader that loads everything at once except the given photos. */
function instantLoader(...broken: string[]): ImageLoader {
  const brokenUrls = new Set(broken.map((id) => slideUrl(photo(id))));
  return (url) => (brokenUrls.has(url) ? Promise.reject(new Error("broken")) : Promise.resolve());
}

async function flush() {
  await act(async () => undefined);
}

async function advance(ms: number) {
  await act(async () => {
    vi.advanceTimersByTime(ms);
  });
  await flush();
}

describe("useSlideshow", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("shows a photo only once its preview loaded, then preloads the next one", async () => {
    const loader = manualLoader();
    const { result } = renderHook(() => useSlideshow({ assets: photos, loadImage: loader.load }));
    expect(result.current.shown).toBeNull();
    expect(loader.requested()).toEqual([slideUrl(photos[0])]);

    await loader.finish("a");
    expect(result.current.shown?.id).toBe("a");
    expect(loader.requested()).toEqual([slideUrl(photos[0]), slideUrl(photos[1])]);
  });

  it("advances every interval while playing, and keeps the old photo up until the next one loads", async () => {
    const loader = manualLoader();
    const { result } = renderHook(() => useSlideshow({ assets: photos, loadImage: loader.load }));
    await loader.finish("a");

    await advance(4999);
    expect(result.current.position.index).toBe(0);
    await advance(1);
    expect(result.current.position.index).toBe(1);
    // b is still loading: a stays on screen and the timer waits.
    expect(result.current.shown?.id).toBe("a");
    await advance(20_000);
    expect(result.current.position.index).toBe(1);

    await loader.finish("b");
    expect(result.current.shown?.id).toBe("b");
    expect(result.current.outgoing?.id).toBe("a");
  });

  it("pauses and resumes the timer, and restarts it after a manual move", async () => {
    const { result } = renderHook(() => useSlideshow({ assets: photos, loadImage: instantLoader() }));
    await flush();
    act(() => result.current.togglePlay());
    await advance(30_000);
    expect(result.current.shown?.id).toBe("a");

    act(() => result.current.togglePlay());
    await advance(3000);
    act(() => result.current.next());
    await flush();
    expect(result.current.shown?.id).toBe("b");
    // A full interval from the manual move, not what was left of the previous one.
    await advance(4000);
    expect(result.current.shown?.id).toBe("b");
    await advance(1000);
    expect(result.current.shown?.id).toBe("c");
  });

  it("uses the chosen interval", async () => {
    const { result } = renderHook(() => useSlideshow({ assets: photos, loadImage: instantLoader() }));
    await flush();
    act(() => result.current.setIntervalMs(3000));
    await advance(3000);
    expect(result.current.shown?.id).toBe("b");
  });

  it("skips photos whose preview fails, whether current or preloaded", async () => {
    const { result } = renderHook(() =>
      useSlideshow({ assets: photos, loadImage: instantLoader("a", "c"), startId: "a" }),
    );
    await flush();
    await flush();
    expect(result.current.shown?.id).toBe("b");
    expect(result.current.position).toEqual({ index: 0, total: 2 });

    await advance(5000);
    expect(result.current.shown?.id).toBe("d");
    act(() => result.current.previous());
    await flush();
    expect(result.current.shown?.id).toBe("b");
  });

  it("reports when nothing can be shown", async () => {
    const { result } = renderHook(() =>
      useSlideshow({ assets: photos.slice(0, 2), loadImage: instantLoader("a", "b") }),
    );
    await flush();
    await flush();
    expect(result.current.exhausted).toBe(true);
  });

  it("starts at the given photo and wraps around at the end", async () => {
    const { result } = renderHook(() => useSlideshow({ assets: photos, loadImage: instantLoader(), startId: "d" }));
    await flush();
    expect(result.current.shown?.id).toBe("d");
    await advance(5000);
    expect(result.current.shown?.id).toBe("a");
  });

  it("shuffles from the current photo", async () => {
    const { result } = renderHook(() =>
      useSlideshow({ assets: photos, loadImage: instantLoader(), random: () => 0, startId: "b" }),
    );
    await flush();
    act(() => result.current.toggleShuffle());
    expect(result.current.state.shuffle).toBe(true);
    expect(result.current.state.order[0]).toBe("b");
    expect(result.current.position.index).toBe(0);
  });
});
