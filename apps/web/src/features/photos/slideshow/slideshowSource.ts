import { useEffect, useState } from "react";
import type { PhotoAsset, PhotoMemory, PhotosApi, TimelineFilter } from "../../../api/photos";

/** What a slideshow plays: a list already loaded (the viewer's), a whole timeline view, or one memory's day. */
export type SlideshowSource =
  | { assets: readonly PhotoAsset[]; kind: "assets"; startId?: string | null }
  | { filter: TimelineFilter; kind: "timeline" }
  | { kind: "memory"; memory: PhotoMemory };

export type SlideshowSourceApi = Pick<PhotosApi, "getTimeline">;

/** Photos fetched per timeline page (the engine's maximum). */
export const slideshowPageSize = 200;
/** A slideshow stops gathering photos past this many; nobody watches more in one sitting. */
export const slideshowMaxItems = 2000;

/**
 * The photos a slideshow shows: videos are left out (a slideshow is stills; the viewer plays videos), and so is
 * anything without an id twice.
 */
export function slideshowPhotos(assets: readonly PhotoAsset[]): PhotoAsset[] {
  const seen = new Set<string>();
  return assets.filter((asset) => {
    if (asset.kind === "video" || seen.has(asset.id)) {
      return false;
    }
    seen.add(asset.id);
    return true;
  });
}

/**
 * Pages through the timeline from `cursor` and collects photos, newest first, until the view ends, `stopAt` says a
 * group is past what is wanted, or `slideshowMaxItems` is reached.
 */
async function collectTimeline(
  api: SlideshowSourceApi,
  filter: TimelineFilter,
  cursor: string | null,
  stopAt: (date: string) => boolean,
  signal?: AbortSignal,
): Promise<PhotoAsset[]> {
  const collected: PhotoAsset[] = [];
  const gathered = () => slideshowPhotos(collected).slice(0, slideshowMaxItems);
  let next = cursor;
  do {
    const page = await api.getTimeline({ cursor: next, filter, limit: slideshowPageSize });
    if (signal?.aborted) {
      return gathered();
    }
    for (const group of page.groups) {
      if (stopAt(group.date)) {
        return gathered();
      }
      collected.push(...group.assets);
    }
    next = page.next_cursor ?? null;
  } while (next && gathered().length < slideshowMaxItems);
  return gathered();
}

/** Where a list starts: `startId`, or the first photo after it when it is a video (videos are not shown). */
export function slideshowStart(assets: readonly PhotoAsset[], startId: string | null | undefined): string | null {
  if (!startId) {
    return null;
  }
  const from = assets.findIndex((asset) => asset.id === startId);
  if (from < 0) {
    return null;
  }
  return assets.slice(from).find((asset) => asset.kind !== "video")?.id ?? null;
}

/** Resolves a source to the photos to play and the one to start at. */
export async function loadSlideshow(
  api: SlideshowSourceApi,
  source: SlideshowSource,
  signal?: AbortSignal,
): Promise<{ assets: PhotoAsset[]; startId: string | null }> {
  switch (source.kind) {
    case "assets":
      return { assets: slideshowPhotos(source.assets), startId: slideshowStart(source.assets, source.startId) };
    case "timeline":
      return { assets: await collectTimeline(api, source.filter, null, () => false, signal), startId: null };
    case "memory": {
      const { cursor, day } = source.memory;
      // The memory's cursor opens the timeline at that day; the day ends at the first group of another date.
      const assets = await collectTimeline(api, "all", cursor, (date) => date !== day, signal);
      return { assets, startId: null };
    }
  }
}

export type SlideshowSourceState =
  | { status: "loading" }
  | { status: "error" }
  | { assets: PhotoAsset[]; startId: string | null; status: "ready" };

export function useSlideshowSource(api: SlideshowSourceApi, source: SlideshowSource): SlideshowSourceState {
  const [state, setState] = useState<SlideshowSourceState>(() =>
    source.kind === "assets"
      ? {
          assets: slideshowPhotos(source.assets),
          startId: slideshowStart(source.assets, source.startId),
          status: "ready",
        }
      : { status: "loading" },
  );

  useEffect(() => {
    if (source.kind === "assets") {
      return;
    }
    const controller = new AbortController();
    setState({ status: "loading" });
    loadSlideshow(api, source, controller.signal).then(
      (loaded) => {
        if (!controller.signal.aborted) setState({ ...loaded, status: "ready" });
      },
      () => {
        if (!controller.signal.aborted) setState({ status: "error" });
      },
    );
    return () => controller.abort();
  }, [api, source]);

  return state;
}
