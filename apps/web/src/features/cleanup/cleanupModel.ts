import type { CleanupGroup, CleanupKind, CleanupReview } from "../../api/cleanup";
import type { PhotoAsset } from "../../api/photos";

/** The asset ids the person has chosen for the trash. */
export type CleanupSelection = ReadonlySet<string>;

/** What the review suggests, minus any favorite (the engine never suggests one; this keeps it so). */
export function suggestedSelection(review: CleanupReview): Set<string> {
  const favorites = new Set(review.groups.flatMap((group) => group.assets.filter((a) => a.favorite).map((a) => a.id)));
  return new Set(review.groups.flatMap((group) => group.selected_asset_ids).filter((id) => !favorites.has(id)));
}

/**
 * The selection after a new copy of the review arrived (each analysis batch may add groups): what the person chose
 * stays, and only groups not seen before (by key) bring their suggestions.
 */
export function mergeSuggestions(
  selection: CleanupSelection,
  review: CleanupReview,
  seenKeys: ReadonlySet<string>,
): Set<string> {
  const fresh = { ...review, groups: review.groups.filter((group) => !seenKeys.has(group.key)) };
  return new Set([...selection, ...suggestedSelection(fresh)]);
}

export function toggleAsset(selection: CleanupSelection, assetId: string): Set<string> {
  const next = new Set(selection);
  if (next.has(assetId)) next.delete(assetId);
  else next.add(assetId);
  return next;
}

/** The assets of a group "Seleccionar todo" picks: all but the suggested keeper and the favorites. */
export function selectableIds(group: CleanupGroup): string[] {
  return group.assets.filter((asset) => asset.id !== group.keep_asset_id && !asset.favorite).map((asset) => asset.id);
}

export type GroupSelectionState = "all" | "some" | "none";

export function groupSelectionState(group: CleanupGroup, selection: CleanupSelection): GroupSelectionState {
  const ids = selectableIds(group);
  const chosen = ids.filter((id) => selection.has(id)).length;
  if (chosen === 0) return "none";
  return chosen === ids.length ? "all" : "some";
}

/** Selects every selectable asset of the group, or clears the group when all of them already are. */
export function toggleGroup(selection: CleanupSelection, group: CleanupGroup): Set<string> {
  const next = new Set(selection);
  const clear = groupSelectionState(group, selection) === "all";
  for (const asset of group.assets) {
    if (clear) next.delete(asset.id);
    else if (selectableIds(group).includes(asset.id)) next.add(asset.id);
  }
  return next;
}

function assetsById(review: CleanupReview): Map<string, PhotoAsset> {
  return new Map(review.groups.flatMap((group) => group.assets.map((asset) => [asset.id, asset] as const)));
}

export type SelectionSummary = { bytes: number; count: number; ids: string[] };

/** The chosen assets that are still in the review, and the space they would free. */
export function summarizeSelection(review: CleanupReview | null, selection: CleanupSelection): SelectionSummary {
  if (!review) return { bytes: 0, count: 0, ids: [] };
  const byId = assetsById(review);
  const ids = [...selection].filter((id) => byId.has(id));
  const bytes = ids.reduce((sum, id) => sum + Math.max(0, byId.get(id)?.size_bytes ?? 0), 0);
  return { bytes, count: ids.length, ids };
}

/** The review without the assets that went to the trash; a similar group left with one photo is nothing to review. */
export function withoutAssets(review: CleanupReview, removed: ReadonlySet<string>): CleanupReview {
  const minimum = review.kind === "similar" ? 2 : 1;
  const groups = review.groups
    .map((group) => {
      const assets = group.assets.filter((asset) => !removed.has(asset.id));
      const selected = group.selected_asset_ids.filter((id) => !removed.has(id));
      return {
        ...group,
        assets,
        selected_asset_ids: selected,
        total_bytes: assets.reduce((sum, asset) => sum + Math.max(0, asset.size_bytes ?? 0), 0),
      };
    })
    .filter((group) => group.assets.length >= minimum);
  return { ...review, groups };
}

/** `YYYY-MM` as "marzo de 2026" in `locale`; anything else (the `unknown` group) is `null`. */
export function monthLabel(key: string, locale: string): string | null {
  const match = /^(\d{4})-(\d{2})$/.exec(key);
  if (!match) return null;
  const date = new Date(Date.UTC(Number(match[1]), Number(match[2]) - 1, 1));
  return new Intl.DateTimeFormat(locale, { month: "long", timeZone: "UTC", year: "numeric" }).format(date);
}

/**
 * While thumbnails are still being analysed (`pending`), ask again: each request analyses one more batch. Stops when
 * nothing is left or a request made no progress (thumbnails that cannot be read now).
 */
export function shouldAnalyseMore(kind: CleanupKind, pending: number, previousPending: number | null): boolean {
  if (kind !== "similar" || pending <= 0) return false;
  return previousPending === null || pending < previousPending;
}
