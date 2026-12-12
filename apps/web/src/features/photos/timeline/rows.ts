import { groupDaysByMonth } from "../dateGrouping";
import type { DayGroup, TimelineAsset } from "./types";

export type TimelineTile = {
  /** Flat index into `TimelineLayout.assets`. */
  index: number;
  /** Position inside the row's tile band, CSS px. */
  left: number;
  width: number;
  height: number;
};

export type DaySegment = {
  date: string;
  /** Flat index of the day's first asset and the day's TOTAL asset count (for the select-day checkbox). */
  dayStart: number;
  dayCount: number;
  /** Horizontal extent of this day's tiles in this row. */
  left: number;
  width: number;
  /** The day begins in this row: render its header (checkbox, label, count) above its tiles. */
  startsHere: boolean;
};

export type TimelineRow =
  | { height: number; key: string; kind: "newer" }
  | { height: number; key: string; kind: "month"; month: string }
  | {
      /** headerHeight + tileHeight + gap. */
      height: number;
      key: string;
      kind: "tiles";
      /** Flat index of the first tile and number of tiles in this row (contiguous). */
      start: number;
      count: number;
      /** 0 when no segment starts in this row, else rowHeights.dayHeader. */
      headerHeight: number;
      tileHeight: number;
      tiles: TimelineTile[];
      segments: DaySegment[];
    }
  | { height: number; key: string; kind: "loader" };

export type TilesRow = Extract<TimelineRow, { kind: "tiles" }>;

export type TimelineLayout = {
  assets: TimelineAsset[];
  /** Index of the tiles row holding each flat asset index. */
  rowOfAsset: number[];
  offsets: number[];
  rows: TimelineRow[];
  totalHeight: number;
};

export const rowHeights = { dayHeader: 40, loader: 72, month: 60, newer: 52 } as const;

export type LayoutOptions = {
  /** Content width available for tiles. */
  width: number;
  /** Between tiles of the same day. */
  gap: number;
  /** Between two days sharing a row (replaces `gap` at the boundary). */
  dayGap: number;
  targetRowHeight: number;
  hasMore: boolean;
  showNewer: boolean;
};

const fallbackWidth = 320;
const minAspect = 0.5;
const maxAspect = 2.5;
/** A full row may shrink to 0.75x or stretch to 1.5x the target height. */
const minShrink = 0.75;
const maxStretch = 1.5;
/** The last row of a month is only justified when it is nearly full; otherwise it stays left-aligned. */
const lastRowMaxStretch = 1.2;
const epsilon = 0.5;

/** Target tile height for a content width: about a sixth of it, kept within the 256 px thumbnail size. */
export function targetRowHeightFor(width: number): number {
  const usable = width >= 1 ? width : fallbackWidth;
  return Math.round(Math.min(200, Math.max(140, usable / 6)));
}

/** Display aspect ratio (width / height): rotation 90/270 swaps; missing dims -> 1; clamped to [0.5, 2.5]. */
export function displayAspect(asset: Pick<TimelineAsset, "height" | "rotation" | "width">): number {
  const width = asset.width ?? 0;
  const height = asset.height ?? 0;
  if (!(width > 0 && height > 0 && Number.isFinite(width) && Number.isFinite(height))) {
    return 1;
  }
  const turn = (((asset.rotation ?? 0) % 360) + 360) % 360;
  const ratio = turn === 90 || turn === 270 ? height / width : width / height;
  return Math.min(maxAspect, Math.max(minAspect, ratio));
}

type DayInfo = { count: number; date: string; start: number };

/**
 * Justified layout: per month, tiles keep their aspect and fill rows greedily; small days share a row, separated by
 * `dayGap`. Rows have fixed heights and offsets so the grid can be virtualised. O(n) over assets.
 */
export function buildLayout(days: DayGroup[], options: LayoutOptions): TimelineLayout {
  const width = options.width >= 1 ? Math.floor(options.width) : fallbackWidth;
  const gap = Math.max(0, options.gap || 0);
  const dayGap = Math.max(0, options.dayGap || 0);
  const target = options.targetRowHeight > 0 ? options.targetRowHeight : targetRowHeightFor(width);
  const rows: TimelineRow[] = [];
  const assets: TimelineAsset[] = [];
  const rowOfAsset: number[] = [];

  // Pending row: aspects of its tiles, and per segment its day and first position in the row.
  let aspects: number[] = [];
  let aspectSum = 0;
  let segmentDays: DayInfo[] = [];
  let segmentFirst: number[] = [];
  let rowStart = 0;

  const overhead = (tiles: number, segments: number) =>
    tiles === 0 ? 0 : gap * (tiles - segments) + dayGap * (segments - 1);
  const naturalWidth = () => aspectSum * target + overhead(aspects.length, segmentDays.length);
  const fillHeight = () => (width - overhead(aspects.length, segmentDays.length)) / aspectSum;

  const emit = (height: number, justified: boolean) => {
    const count = aspects.length;
    const tileHeight = Math.max(1, Math.round(height));
    const tiles: TimelineTile[] = new Array(count);
    const segments: DaySegment[] = [];
    const rowIndex = rows.length;
    let x = 0;
    let startsAny = false;
    for (let segment = 0; segment < segmentDays.length; segment += 1) {
      const day = segmentDays[segment];
      const from = segmentFirst[segment];
      const to = segment + 1 < segmentDays.length ? segmentFirst[segment + 1] : count;
      if (segment > 0) {
        x += dayGap;
      }
      const segmentLeft = Math.round(x);
      let right = segmentLeft;
      for (let position = from; position < to; position += 1) {
        if (position > from) {
          x += gap;
        }
        const left = Math.round(x);
        x += aspects[position] * height;
        right = justified && position === count - 1 ? width : Math.round(x);
        tiles[position] = { height: tileHeight, index: rowStart + position, left, width: Math.max(1, right - left) };
        rowOfAsset.push(rowIndex);
      }
      const startsHere = day.start === rowStart + from;
      if (startsHere) {
        startsAny = true;
      }
      segments.push({
        date: day.date,
        dayCount: day.count,
        dayStart: day.start,
        left: segmentLeft,
        startsHere,
        width: Math.max(1, right - segmentLeft),
      });
    }
    const headerHeight = startsAny ? rowHeights.dayHeader : 0;
    const first = segmentDays[0];
    rows.push({
      count,
      headerHeight,
      height: headerHeight + tileHeight + gap,
      key: `t:${first.date}:${rowStart - first.start}`,
      kind: "tiles",
      segments,
      start: rowStart,
      tileHeight,
      tiles,
    });
    aspects = [];
    aspectSum = 0;
    segmentDays = [];
    segmentFirst = [];
    rowStart += count;
  };

  /** Closes a row that does not reach the width: stretch it up to `limit`, else keep the target and left-align. */
  const closeShort = (limit: number) => {
    const height = fillHeight();
    if (height <= limit * target) {
      emit(height, true);
    } else {
      emit(target, false);
    }
  };

  const append = (aspect: number, day: DayInfo, newSegment: boolean) => {
    if (newSegment) {
      segmentDays.push(day);
      segmentFirst.push(aspects.length);
    }
    aspects.push(aspect);
    aspectSum += aspect;
  };

  const startRow = (aspect: number, day: DayInfo) => {
    append(aspect, day, true);
    if (aspect * target >= width - epsilon) {
      emit(width / aspect, true);
    }
  };

  const place = (aspect: number, day: DayInfo, firstOfDay: boolean) => {
    if (aspects.length === 0) {
      startRow(aspect, day);
      return;
    }
    if (firstOfDay && naturalWidth() + dayGap + aspect * target > width + epsilon) {
      // The new day's first tile does not fit at the target height: the day starts on a new row.
      closeShort(maxStretch);
      startRow(aspect, day);
      return;
    }
    const segments = segmentDays.length + (firstOfDay ? 1 : 0);
    const withOverhead = overhead(aspects.length + 1, segments);
    if ((aspectSum + aspect) * target + withOverhead < width - epsilon) {
      append(aspect, day, firstOfDay);
      return;
    }
    const withHeight = (width - withOverhead) / (aspectSum + aspect);
    const withoutHeight = fillHeight();
    const withOk = withHeight >= minShrink * target;
    const withoutOk = withoutHeight <= maxStretch * target;
    if (withoutOk && (!withOk || withoutHeight / target < target / withHeight)) {
      emit(withoutHeight, true);
      startRow(aspect, day);
      return;
    }
    append(aspect, day, firstOfDay);
    emit(withHeight, true);
  };

  if (options.showNewer) {
    rows.push({ height: rowHeights.newer, key: "newer", kind: "newer" });
  }

  const nonEmpty = days.filter((day) => day.assets.length > 0);
  for (const section of groupDaysByMonth(nonEmpty)) {
    rows.push({ height: rowHeights.month, key: `m:${section.month}`, kind: "month", month: section.month });
    for (const day of section.days) {
      const info: DayInfo = { count: day.assets.length, date: day.date, start: assets.length };
      for (let position = 0; position < day.assets.length; position += 1) {
        const asset = day.assets[position];
        assets.push(asset);
        place(displayAspect(asset), info, position === 0);
      }
    }
    if (aspects.length > 0) {
      closeShort(lastRowMaxStretch);
    }
  }

  if (options.hasMore) {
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

/** Row index whose segments start `date` (for scroll-to-date), or -1. */
export function rowOfDate(layout: TimelineLayout, date: string): number {
  for (let index = 0; index < layout.rows.length; index += 1) {
    const row = layout.rows[index];
    if (row.kind === "tiles" && row.segments.some((segment) => segment.startsHere && segment.date === date)) {
      return index;
    }
  }
  return -1;
}

/**
 * Keyboard movement over the flat asset list: left/right step by one; up/down pick the tile of the adjacent tiles
 * row (skipping month rows) whose horizontal centre is nearest the current tile's centre.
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
  if (row?.kind !== "tiles") {
    return index;
  }
  const current = row.tiles[index - row.start];
  const centre = current.left + current.width / 2;
  const step = key === "ArrowDown" ? 1 : -1;
  for (let next = rowIndex + step; next >= 0 && next < layout.rows.length; next += step) {
    const candidate = layout.rows[next];
    if (candidate.kind === "tiles") {
      let best = candidate.tiles[0];
      let bestDistance = Number.POSITIVE_INFINITY;
      for (const tile of candidate.tiles) {
        const distance = Math.abs(tile.left + tile.width / 2 - centre);
        if (distance < bestDistance) {
          best = tile;
          bestDistance = distance;
        }
      }
      return best.index;
    }
  }
  return index;
}
