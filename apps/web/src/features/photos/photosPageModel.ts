import type { MessageKey } from "../../i18n/dictionary";
import type { TimelineFilter } from "./timeline/types";

/** The album an `album:<id>` filter shows, or `null` for every other view. */
export function albumIdOf(filter: TimelineFilter): string | null {
  return filter.startsWith("album:") ? filter.slice("album:".length) : null;
}

export type ViewerNeighbors<A> = {
  /** Position of the open asset in the loaded list, `-1` when it is not there (e.g. a search hit). */
  index: number;
  next: A | null;
  previous: A | null;
};

/** Where the lightbox's ← → lead from the open asset within the loaded timeline. */
export function viewerNeighbors<A extends { id: string }>(
  assets: readonly A[],
  selectedId: string | null,
): ViewerNeighbors<A> {
  const index = selectedId === null ? -1 : assets.findIndex((asset) => asset.id === selectedId);
  return {
    index,
    next: index >= 0 && index < assets.length - 1 ? assets[index + 1] : null,
    previous: index > 0 ? assets[index - 1] : null,
  };
}

/** Empty-timeline copy: Favoritos, an album, the whole library or a filter chip with no matches. */
export function timelineEmptyCopy(
  filter: TimelineFilter,
  isFavorites: boolean,
): { body: MessageKey; title: MessageKey } {
  if (isFavorites) return { body: "favorites.emptyBody", title: "favorites.emptyTitle" };
  if (albumIdOf(filter)) return { body: "albums.timelineEmptyBody", title: "albums.timelineEmptyTitle" };
  if (filter === "all") return { body: "photos.emptyBody", title: "photos.emptyTitle" };
  return { body: "photos.filter.emptyBody", title: "photos.filter.emptyTitle" };
}
