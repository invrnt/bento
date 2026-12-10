import { useEffect, useRef } from "react";
import type { Asset } from "../../../api/photos";
import { assetPreviewUrl } from "../../../api/photos";

/** Previews warmed at once. */
export const preloadConcurrency = 2;
/** Warmed images kept referenced (finished ones are evicted oldest first). */
export const preloadMemory = 8;
/** Start anyway when the current item never reports ready (videos, slow or failed previews). */
export const preloadFallbackDelayMs = 500;

type Warmed = { done: boolean; image: HTMLImageElement };

/** What to warm for an asset: the preview for a photo, the poster preview (never the stream) for a video. */
export function preloadUrl(asset: Pick<Asset, "id" | "preview_url">): string {
  return assetPreviewUrl(asset);
}

/** The items around `index` worth warming, nearest first: next, previous, next + 1, previous - 1. */
export function neighborsToPreload<A>(assets: readonly A[], index: number): A[] {
  if (index < 0) {
    return [];
  }
  return [index + 1, index - 1, index + 2, index - 2]
    .filter((at) => at >= 0 && at < assets.length)
    .map((at) => assets[at]);
}

function warm(url: string, onDone: () => void): Warmed {
  const image = new Image();
  const entry: Warmed = { done: false, image };
  let settled = false;
  const finish = () => {
    if (!settled) {
      settled = true;
      entry.done = true;
      onDone();
    }
  };
  image.decoding = "async";
  image.onload = () => {
    if (typeof image.decode === "function") {
      image.decode().then(finish, finish);
    } else {
      finish();
    }
  };
  image.onerror = finish;
  image.src = url;
  return entry;
}

function evict(cache: Map<string, Warmed>, keep: Set<string>) {
  for (const [url, entry] of cache) {
    if (cache.size <= preloadMemory) {
      return;
    }
    if (entry.done && !keep.has(url)) {
      cache.delete(url);
    }
  }
}

type Preloader = {
  cache: Map<string, Warmed>;
  inFlight: number;
  /** URLs the current list wants; never evicted. */
  keep: Set<string>;
  /** The current list's scheduler; finished loads call it to start the next one. */
  pump: () => void;
};

const idle = () => undefined;

/**
 * Warms the neighbours' previews (highest priority first) into the browser cache so paging is instant.
 * Starts once `ready` (the current preview loaded) or after a short delay, at most two at a time; a changed
 * list stops starting new loads, while loads in flight finish and stay referenced.
 */
export function usePreloadNeighbors(assets: readonly Asset[], ready: boolean): void {
  const preloaderRef = useRef<Preloader>({ cache: new Map(), inFlight: 0, keep: new Set(), pump: idle });
  const key = Array.from(new Set(assets.map(preloadUrl))).join("\n");

  useEffect(() => {
    if (!key) {
      return;
    }
    const preloader = preloaderRef.current;
    const { cache } = preloader;
    const keep = new Set(key.split("\n"));
    const queue = [...keep];
    preloader.keep = keep;
    let timer: ReturnType<typeof setTimeout> | undefined;

    function pump() {
      while (preloader.inFlight < preloadConcurrency && queue.length > 0) {
        const url = queue.shift() as string;
        const existing = cache.get(url);
        if (existing) {
          // Refresh its recency so it outlives older entries.
          cache.delete(url);
          cache.set(url, existing);
          continue;
        }
        preloader.inFlight += 1;
        cache.set(
          url,
          warm(url, () => {
            preloader.inFlight -= 1;
            evict(cache, preloader.keep);
            preloader.pump();
          }),
        );
      }
    }

    if (ready) {
      preloader.pump = pump;
      pump();
    } else {
      timer = setTimeout(() => {
        preloader.pump = pump;
        pump();
      }, preloadFallbackDelayMs);
    }

    return () => {
      if (timer !== undefined) {
        clearTimeout(timer);
      }
      if (preloader.pump === pump) {
        preloader.pump = idle;
      }
    };
  }, [key, ready]);
}
