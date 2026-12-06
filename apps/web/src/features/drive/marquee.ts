import { gridMetrics } from "../../components/VirtualGrid";

/** A rectangle in the scroll content's coordinates (y includes `scrollTop`). */
export type MarqueeRect = { bottom: number; left: number; right: number; top: number };

export type MarqueeLayout =
  | { gap: number; kind: "grid"; minColumnWidth: number; rowHeight: number }
  | { kind: "list"; rowHeight: number };

type Point = { x: number; y: number };

export function rectFromPoints(a: Point, b: Point): MarqueeRect {
  return {
    bottom: Math.max(a.y, b.y),
    left: Math.min(a.x, b.x),
    right: Math.max(a.x, b.x),
    top: Math.min(a.y, b.y),
  };
}

function overlaps(startA: number, endA: number, startB: number, endB: number): boolean {
  return startA <= endB && endA >= startB;
}

/** Indexes of the items a virtualized grid or list lays out under `rect`, computed from geometry, not the DOM. */
export function marqueeHits(rect: MarqueeRect, layout: MarqueeLayout, count: number, width: number): number[] {
  if (count === 0 || rect.right < 0 || rect.left > width) {
    return [];
  }

  const hits: number[] = [];

  if (layout.kind === "list") {
    const first = Math.max(0, Math.floor(rect.top / layout.rowHeight));
    const last = Math.min(count - 1, Math.floor(rect.bottom / layout.rowHeight));
    for (let index = first; index <= last; index += 1) {
      hits.push(index);
    }
    return hits;
  }

  const { columns, columnWidth } = gridMetrics(width, layout.gap, layout.minColumnWidth);
  const rowStride = layout.rowHeight + layout.gap;
  const columnStride = columnWidth + layout.gap;
  const firstRow = Math.max(0, Math.floor(rect.top / rowStride));
  const lastRow = Math.min(Math.ceil(count / columns) - 1, Math.floor(rect.bottom / rowStride));

  for (let row = firstRow; row <= lastRow; row += 1) {
    const top = row * rowStride;
    if (!overlaps(top, top + layout.rowHeight, rect.top, rect.bottom)) {
      continue;
    }
    for (let column = 0; column < columns; column += 1) {
      const left = column * columnStride;
      const index = row * columns + column;
      if (index < count && overlaps(left, left + columnWidth, rect.left, rect.right)) {
        hits.push(index);
      }
    }
  }

  return hits;
}
