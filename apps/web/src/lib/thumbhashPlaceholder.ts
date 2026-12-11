import { safeThumbHashToDataURL } from "./thumbhash";

const cacheLimit = 2000;
const cache = new Map<string, string | null>();

/** Decoded ThumbHash placeholder (PNG data URL), memoised across the grid and the viewer. */
export function thumbhashPlaceholder(hash: string | null | undefined): string | null {
  if (!hash) {
    return null;
  }
  if (!cache.has(hash)) {
    if (cache.size > cacheLimit) {
      cache.clear();
    }
    cache.set(hash, safeThumbHashToDataURL(hash));
  }
  return cache.get(hash) ?? null;
}
