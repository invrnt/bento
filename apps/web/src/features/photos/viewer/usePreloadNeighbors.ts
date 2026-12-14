import { useEffect, useRef } from "react";
import type { Asset } from "../../../api/photos";
import { assetPreviewUrl, videoSourceFor } from "../../../api/photos";

/** Previews warmed at once. */
export const preloadConcurrency = 2;
/** Warmed images kept referenced (finished ones are evicted oldest first). */
export const preloadMemory = 8;
/** Start anyway when the current item never reports ready (videos, slow or failed previews). */
export const preloadFallbackDelayMs = 500;
/** How much of a neighbour video's playback copy is requested ahead: its first 1 MiB. */
export const playbackWarmBytes = 1024 * 1024;
export const playbackWarmRange = `bytes=0-${playbackWarmBytes - 1}`;

type Warmed = { done: boolean; image: HTMLImageElement };

/**
 * What to warm as an image: the preview for a photo, the poster preview for a video (its stream is never loaded whole;
 * see `playbackWarmUrl` for the first bytes of a playback copy).
 */
export function preloadUrl(asset: Pick<Asset, "id" | "preview_url">): string {
  return assetPreviewUrl(asset);
}

/** Offsets from the current item in `neighborsToPreload` order. */
const neighborOffsets = [1, -1, 2, -2] as const;

function presentOffsets(index: number, total: number): number[] {
  return index < 0 ? [] : neighborOffsets.filter((offset) => index + offset >= 0 && index + offset < total);
}

/** The items around `index` worth warming, nearest first: next, previous, next + 1, previous - 1. */
export function neighborsToPreload<A>(assets: readonly A[], index: number): A[] {
  return presentOffsets(index, assets.length).map((offset) => assets[index + offset]);
}

/**
 * The next and previous items of a `neighborsToPreload(assets, index)` list, given the `index` and `assets.length` it
 * was built with. Without a position nothing is known to be adjacent.
 */
export function adjacentNeighbors<A>(preload: readonly A[], position?: { index: number; total: number }): A[] {
  if (!position) {
    return [];
  }
  const offsets = presentOffsets(position.index, position.total);
  return preload.filter((_, at) => Math.abs(offsets[at] ?? 0) === 1);
}

/** The playback copy of a video that will stream from it (not local, has a copy), else null. */
export function playbackWarmUrl(
  asset: Pick<Asset, "id" | "kind" | "locally_available" | "playback_url">,
): string | null {
  if (asset.kind !== "video") {
    return null;
  }
  const source = videoSourceFor(asset);
  return source.fallbackSrc ? source.src : null;
}

/** The distinct playback copies worth starting for these (adjacent) neighbours, in order. */
export function playbackWarmUrls(assets: readonly Asset[]): string[] {
  const urls = assets.map(playbackWarmUrl).filter((url): url is string => url !== null);
  return Array.from(new Set(urls));
}

/**
 * Requests the first `playbackWarmBytes` of a playback copy at low priority, so the engine has fetched its first chunks
 * (the response is `no-store`, so the warm-up lives in the engine's stream chunk cache, not the browser's). Reads the
 * partial body to the end; a full (non-206) response is cancelled. Never throws.
 */
export async function warmPlaybackStart(
  url: string,
  signal: AbortSignal,
  fetcher: typeof fetch = fetch,
): Promise<void> {
  try {
    const response = await fetcher(url, { headers: { Range: playbackWarmRange }, priority: "low", signal });
    if (response.status === 206) {
      await response.arrayBuffer();
    } else {
      await response.body?.cancel();
    }
  } catch {
    // Aborted, offline or no copy after all: the player loads it on its own.
  }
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

/** Finished warm-ups remembered so paging back and forth does not request them again. */
const warmedMemory = 16;

type WarmRun = { controller: AbortController; key: string; started: Set<string> };

function remember(warmed: Set<string>, url: string) {
  warmed.delete(url);
  warmed.add(url);
  for (const old of warmed) {
    if (warmed.size <= warmedMemory) {
      return;
    }
    warmed.delete(old);
  }
}

/**
 * Starts the first megabyte of the adjacent (±1) neighbours' playback copies, alongside the poster previews, so
 * arrowing onto a video that streams from its copy starts at once. Same gate as `usePreloadNeighbors` (the current
 * item ready, or a short delay); requests still running are aborted when the neighbours change or on unmount.
 */
export function usePlaybackWarmup(adjacent: readonly Asset[], ready: boolean): void {
  const warmedRef = useRef<Set<string>>(new Set());
  const runRef = useRef<WarmRun | null>(null);
  const key = playbackWarmUrls(adjacent).join("\n");

  useEffect(() => {
    if (!key) {
      return;
    }
    const run: WarmRun = { controller: new AbortController(), key, started: new Set() };
    runRef.current = run;
    return () => {
      run.controller.abort();
      if (runRef.current === run) {
        runRef.current = null;
      }
    };
  }, [key]);

  useEffect(() => {
    const run = runRef.current;
    if (!run || run.key !== key) {
      return;
    }
    const warmed = warmedRef.current;
    let timer: ReturnType<typeof setTimeout> | undefined;

    function start() {
      if (!run) {
        return;
      }
      for (const url of key.split("\n")) {
        if (run.started.has(url) || warmed.has(url)) {
          continue;
        }
        run.started.add(url);
        void warmPlaybackStart(url, run.controller.signal).then(() => {
          if (!run.controller.signal.aborted) {
            remember(warmed, url);
          }
        });
      }
    }

    if (ready) {
      start();
    } else {
      timer = setTimeout(start, preloadFallbackDelayMs);
    }
    return () => {
      if (timer !== undefined) {
        clearTimeout(timer);
      }
    };
  }, [key, ready]);
}
