import { useCallback, useEffect, useMemo, useReducer, useRef, useState } from "react";
import type { PhotoAsset } from "../../../api/photos";
import { assetPreviewUrl } from "../../../api/photos";
import type { SlideshowInterval, SlideshowState } from "./slideshowModel";
import { currentSlideId, initialSlideshowState, slideshowReducer, upcomingSlideId } from "./slideshowModel";

/** Resolves once the image at `url` is loaded and decoded; rejects when it cannot be loaded. */
export type ImageLoader = (url: string) => Promise<void>;

/** Loads (and decodes, where supported) an image off screen, so it can be shown without a blank frame. */
export const loadImage: ImageLoader = (url) =>
  new Promise((resolve, reject) => {
    const image = new Image();
    image.decoding = "async";
    image.onload = () => {
      if (typeof image.decode === "function") {
        image.decode().then(resolve, () => resolve());
      } else {
        resolve();
      }
    };
    image.onerror = () => reject(new Error(`Could not load ${url}`));
    image.src = url;
  });

/** Loads kept around (settled or not), so a photo shown again or preloaded earlier is not requested twice. */
const loadMemory = 8;

/** The slideshow always shows previews, never originals. */
export function slideUrl(asset: Pick<PhotoAsset, "id" | "preview_url">): string {
  return assetPreviewUrl(asset);
}

export type SlideshowOptions = {
  assets: readonly PhotoAsset[];
  loadImage?: ImageLoader;
  /** Source of randomness for shuffle; tests pass a fixed sequence. */
  random?: () => number;
  startId?: string | null;
};

export type Slideshow = {
  /** The photo on screen (its preview has loaded), or `null` before the first one is ready. */
  shown: PhotoAsset | null;
  /** The photo `shown` replaced, kept underneath while the new one fades in. */
  outgoing: PhotoAsset | null;
  /** Nothing can be shown: no photos, or every one failed to load. */
  exhausted: boolean;
  /** 0-based place of the current photo in play order, and how many photos play. */
  position: { index: number; total: number };
  state: SlideshowState;
  next: () => void;
  previous: () => void;
  togglePlay: () => void;
  toggleShuffle: () => void;
  setIntervalMs: (intervalMs: SlideshowInterval) => void;
};

/**
 * The slideshow's behaviour without its UI: play order, shuffle, the auto-advance timer and skipping photos whose
 * preview fails to load. A move only changes what is on screen once the next preview has loaded (the previous photo
 * stays until then), and the next photo in play order is preloaded while the current one shows. The timer runs only
 * while playing and only once the current photo is on screen, so slow loads never cut a photo's time short.
 */
export function useSlideshow({
  assets,
  loadImage: load = loadImage,
  random = Math.random,
  startId,
}: SlideshowOptions): Slideshow {
  const byId = useMemo(() => new Map(assets.map((asset) => [asset.id, asset])), [assets]);
  const [state, dispatch] = useReducer(slideshowReducer, undefined, () =>
    initialSlideshowState(
      assets.map((asset) => asset.id),
      startId,
    ),
  );
  const [screen, setScreen] = useState<{ outgoing: string | null; shown: string | null }>({
    outgoing: null,
    shown: null,
  });
  const loads = useRef(new Map<string, Promise<void>>());

  const cachedLoad = useCallback(
    (url: string) => {
      const cache = loads.current;
      let pending = cache.get(url);
      if (pending) {
        cache.delete(url);
      } else {
        pending = load(url);
      }
      cache.set(url, pending);
      for (const old of cache.keys()) {
        if (cache.size <= loadMemory) break;
        cache.delete(old);
      }
      return pending;
    },
    [load],
  );

  const currentId = currentSlideId(state);
  const upcomingId = upcomingSlideId(state);

  useEffect(() => {
    const asset = currentId ? byId.get(currentId) : undefined;
    if (!asset) {
      return;
    }
    let live = true;
    cachedLoad(slideUrl(asset)).then(
      () => {
        if (live) {
          setScreen((screen) => (screen.shown === asset.id ? screen : { outgoing: screen.shown, shown: asset.id }));
        }
      },
      () => {
        if (live) dispatch({ id: asset.id, type: "failed" });
      },
    );
    return () => {
      live = false;
    };
  }, [byId, cachedLoad, currentId]);

  const settled = currentId !== null && screen.shown === currentId;

  useEffect(() => {
    const asset = settled && upcomingId ? byId.get(upcomingId) : undefined;
    if (!asset) {
      return;
    }
    let live = true;
    // A preview that fails here is skipped before its turn, without a pause on screen.
    cachedLoad(slideUrl(asset)).catch(() => {
      if (live) dispatch({ id: asset.id, type: "failed" });
    });
    return () => {
      live = false;
    };
  }, [byId, cachedLoad, settled, upcomingId]);

  const { intervalMs, playing, step } = state;
  // biome-ignore lint/correctness/useExhaustiveDependencies: step restarts the timer after every move, even onto the same photo
  useEffect(() => {
    if (!playing || !settled) {
      return;
    }
    const timer = setTimeout(() => dispatch({ type: "next" }), intervalMs);
    return () => clearTimeout(timer);
  }, [intervalMs, playing, settled, step]);

  const live = state.order.filter((id) => !state.failed.has(id));
  const index = currentId === null ? 0 : live.indexOf(currentId);

  return {
    exhausted: currentId === null,
    next: useCallback(() => dispatch({ type: "next" }), []),
    outgoing: screen.outgoing ? (byId.get(screen.outgoing) ?? null) : null,
    position: { index: Math.max(0, index), total: live.length },
    previous: useCallback(() => dispatch({ type: "previous" }), []),
    setIntervalMs: useCallback((value: SlideshowInterval) => dispatch({ intervalMs: value, type: "set-interval" }), []),
    shown: screen.shown ? (byId.get(screen.shown) ?? null) : null,
    state,
    togglePlay: useCallback(() => dispatch({ type: "toggle-play" }), []),
    toggleShuffle: useCallback(() => dispatch({ random, type: "toggle-shuffle" }), [random]),
  };
}
