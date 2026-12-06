import { groupDaysByMonth } from "../dateGrouping";
import type { DayGroup, TimelineAsset } from "./types";

export type TimelineRow =
  | { height: number; key: string; kind: "newer" }
  | { height: number; key: string; kind: "month"; month: string }
  | { count: number; date: string; height: number; key: string; kind: "day"; start: number }
  | { count: number; date: string; height: number; key: string; kind: "tiles"; start: number }
  | { height: number; key: string; kind: "loader" };

export type TimelineLayout = {
  assets: TimelineAsset[];
  /** Index of the tiles row holding each flat asset index. */
  rowOfAsset: number[];
  offsets: number[];
  rows: TimelineRow[];
  totalHeight: number;
};

export const rowHeights = { day: 44, loader: 72, month: 60, newer: 52 } as const;

export function columnsFor(width: number, gap: number, minTile = 150): number {
  return Math.min(8, Math.max(3, Math.floor((width + gap) / (minTile + gap))));
}

export function tileSizeFor(width: number, columns: number, gap: number): number {
  return Math.max(48, Math.floor((width - gap * (columns - 1)) / columns));
}

export function buildLayout(
  days: DayGroup[],
  options: { columns: number; gap: number; hasMore: boolean; showNewer: boolean; tileSize: number },
): TimelineLayout {
  const { columns, gap, hasMore, showNewer, tileSize } = options;
  const rows: TimelineRow[] = [];
  const assets: TimelineAsset[] = [];
  const rowOfAsset: number[] = [];

  if (showNewer) {
    rows.push({ height: rowHeights.newer, key: "newer", kind: "newer" });
  }

  for (const section of groupDaysByMonth(days)) {
    rows.push({ height: rowHeights.month, key: `m:${section.month}`, kind: "month", month: section.month });
    for (const day of section.days) {
      const start = assets.length;
      rows.push({
        count: day.assets.length,
        date: day.date,
        height: rowHeights.day,
        key: `d:${day.date}`,
        kind: "day",
        start,
      });
      for (let offset = 0; offset < day.assets.length; offset += columns) {
        const count = Math.min(columns, day.assets.length - offset);
        const rowIndex = rows.length;
        rows.push({
          count,
          date: day.date,
          height: tileSize + gap,
          key: `t:${day.date}:${offset}`,
          kind: "tiles",
          start: start + offset,
        });
        for (let index = 0; index < count; index += 1) {
          rowOfAsset.push(rowIndex);
        }
      }
      assets.push(...day.assets);
    }
  }

  if (hasMore) {
    rows.push({ height: rowHeights.loader, key: "loader", kind: "loader" });
  }

  const offsets: number[] = new Array(rows.length);
  let total = 0;
  for (let index = 0; index < rows.length; index += 1) {
    offsets[index] = total;
    total += rows[index].height;
  }

  return { assets, offsets, rowOfAsset, rows, totalHeight: total };
}

/** Last row whose top is at or above `offset` (binary search). */
export function rowAtOffset(offsets: number[], offset: number): number {
  let low = 0;
  let high = offsets.length - 1;
  let found = 0;
  while (low <= high) {
    const middle = (low + high) >> 1;
    if (offsets[middle] <= offset) {
      found = middle;
      low = middle + 1;
    } else {
      high = middle - 1;
    }
  }
  return found;
}

export function visibleRowRange(
  layout: TimelineLayout,
  scrollTop: number,
  viewport: number,
  overscan = 3,
): [number, number] {
  if (layout.rows.length === 0) {
    return [0, -1];
  }
  const first = rowAtOffset(layout.offsets, scrollTop);
  const last = rowAtOffset(layout.offsets, scrollTop + viewport);
  return [Math.max(0, first - overscan), Math.min(layout.rows.length - 1, last + overscan)];
}

/** Month shown in the sticky header for a scroll position. */
export function monthAtOffset(layout: TimelineLayout, scrollTop: number): string | null {
  for (let index = rowAtOffset(layout.offsets, scrollTop); index >= 0; index -= 1) {
    const row = layout.rows[index];
    if (row.kind === "month") {
      return row.month;
    }
  }
  const firstMonth = layout.rows.find((row) => row.kind === "month");
  return firstMonth && firstMonth.kind === "month" ? firstMonth.month : null;
}

/**
 * Keyboard movement over the flat asset list: left/right step by one, up/down
 * move to the same column of the previous/next tile row (across day headers).
 */
export function moveFocus(
  layout: TimelineLayout,
  index: number,
  key: "ArrowDown" | "ArrowLeft" | "ArrowRight" | "ArrowUp" | "End" | "Home",
): number {
  const lastIndex = layout.assets.length - 1;
  if (lastIndex < 0) {
    return -1;
  }
  if (key === "Home") return 0;
  if (key === "End") return lastIndex;
  if (key === "ArrowLeft") return Math.max(0, index - 1);
  if (key === "ArrowRight") return Math.min(lastIndex, index + 1);

  const rowIndex = layout.rowOfAsset[index];
  const row = layout.rows[rowIndex];
  if (!row || row.kind !== "tiles") {
    return index;
  }
  const column = index - row.start;
  const step = key === "ArrowDown" ? 1 : -1;
  for (let next = rowIndex + step; next >= 0 && next < layout.rows.length; next += step) {
    const candidate = layout.rows[next];
    if (candidate.kind === "tiles") {
      return candidate.start + Math.min(column, candidate.count - 1);
    }
  }
  return index;
}
