import { describe, expect, it } from "vitest";

import type { PhotoAsset } from "../../../api/photos";
import {
  buildLayout,
  displayAspect,
  type LayoutOptions,
  monthAtOffset,
  moveFocus,
  rowAtOffset,
  rowHeights,
  rowOfDate,
  type TilesRow,
  type TimelineLayout,
  targetRowHeightFor,
} from "./rows";
import type { DayGroup } from "./types";

const asset = (id: string, width: number | null = 100, height: number | null = 100, rotation = 0) =>
  ({ height, id, rotation, width }) as PhotoAsset;
const squares = (date: string, count: number) => ({
  assets: Array.from({ length: count }, (_, index) => asset(`${date}:${index}`)),
  date,
});

const options: LayoutOptions = {
  dayGap: 20,
  gap: 4,
  hasMore: false,
  showNewer: false,
  targetRowHeight: 200,
  width: 1000,
};

const tilesRows = (layout: TimelineLayout) => layout.rows.filter((row): row is TilesRow => row.kind === "tiles");

/** Structural invariants of a layout, as a list of problems (cheap enough for 50k assets). */
function problems(layout: TimelineLayout, { dayGap, gap, width }: LayoutOptions): string[] {
  const found: string[] = [];
  let total = 0;
  let next = 0;
  for (const [index, row] of layout.rows.entries()) {
    if (layout.offsets[index] !== total) found.push(`offset ${index}`);
    total += row.height;
    if (row.kind !== "tiles") continue;
    if (row.start !== next) found.push(`start ${index}`);
    next += row.count;
    if (row.tiles.length !== row.count) found.push(`count ${index}`);
    if (row.height !== row.headerHeight + row.tileHeight + gap) found.push(`height ${index}`);
    const starts = row.segments.some((segment) => segment.startsHere);
    if (row.headerHeight !== (starts ? rowHeights.dayHeader : 0)) found.push(`header ${index}`);
    if (new Set(row.segments.map((segment) => segment.date.slice(0, 7))).size !== 1) found.push(`months ${index}`);
    for (const [position, tile] of row.tiles.entries()) {
      if (tile.index !== row.start + position) found.push(`index ${tile.index}`);
      if (layout.rowOfAsset[tile.index] !== index) found.push(`rowOfAsset ${tile.index}`);
      if (tile.height !== row.tileHeight) found.push(`tile height ${tile.index}`);
      if (position > 0) {
        const previous = row.tiles[position - 1];
        const spacing = tile.left - previous.left - previous.width;
        if (spacing !== gap && spacing !== dayGap) found.push(`spacing ${tile.index}`);
      }
    }
    const last = row.tiles[row.count - 1];
    if (last.left + last.width > width) found.push(`overflow ${index}`);
    for (const segment of row.segments) {
      const first = row.tiles.find((tile) => tile.index >= segment.dayStart);
      if (!first || first.left !== segment.left) found.push(`segment ${segment.date} in ${index}`);
    }
  }
  if (layout.totalHeight !== total) found.push("totalHeight");
  if (next !== layout.assets.length) found.push("assets");
  if (layout.rowOfAsset.length !== layout.assets.length) found.push("rowOfAsset length");
  return found;
}

describe("displayAspect and target height", () => {
  it("swaps the aspect for 90/270 rotation and clamps it", () => {
    expect(displayAspect(asset("a", 400, 200))).toBe(2);
    expect(displayAspect(asset("a", 400, 200, 90))).toBe(0.5);
    expect(displayAspect(asset("a", 300, 200, 270))).toBeCloseTo(2 / 3);
    expect(displayAspect(asset("a", 300, 200, 180))).toBe(1.5);
    expect(displayAspect(asset("a", 5000, 100))).toBe(2.5);
    expect(displayAspect(asset("a", 100, 5000))).toBe(0.5);
  });

  it("treats missing or zero dimensions as square", () => {
    expect(displayAspect(asset("a", null, null))).toBe(1);
    expect(displayAspect(asset("a", 0, 300))).toBe(1);
    expect(displayAspect(asset("a", 300, null))).toBe(1);
  });

  it("targets about a sixth of the width within [140, 200]", () => {
    expect(targetRowHeightFor(600)).toBe(140);
    expect(targetRowHeightFor(1080)).toBe(180);
    expect(targetRowHeightFor(3000)).toBe(200);
    expect(targetRowHeightFor(0)).toBe(140);
  });
});

describe("justified rows", () => {
  it("fills full rows exactly and leaves the month's last row left-aligned at the target height", () => {
    const layout = buildLayout([squares("2026-11-29", 12)], options);
    expect(layout.rows.map((row) => row.kind)).toEqual(["month", "tiles", "tiles", "tiles"]);
    const [first, second, last] = tilesRows(layout);
    for (const row of [first, second]) {
      expect(row.count).toBe(5);
      const used = row.tiles.reduce((sum, tile) => sum + tile.width, 0) + options.gap * (row.count - 1);
      expect(used).toBe(options.width);
      expect(row.tiles[0].left).toBe(0);
      expect(row.tileHeight).toBe(197);
    }
    expect(last.count).toBe(2);
    expect(last.tileHeight).toBe(200);
    expect(last.tiles.map((tile) => [tile.left, tile.width])).toEqual([
      [0, 200],
      [204, 200],
    ]);
    expect(problems(layout, options)).toEqual([]);
  });

  it("keeps the display aspect of rotated and dimensionless assets", () => {
    const layout = buildLayout(
      [{ assets: [asset("r", 400, 200, 90), asset("n", null, null), asset("w", 400, 200)], date: "2026-11-02" }],
      options,
    );
    const [row] = tilesRows(layout);
    expect(row.tiles.map((tile) => tile.width)).toEqual([100, 200, 400]);
    expect(row.tileHeight).toBe(200);
  });

  it("lets two small days share a row, separated by the day gap", () => {
    const layout = buildLayout([squares("2026-12-28", 2), squares("2026-12-26", 2)], options);
    const rows = tilesRows(layout);
    expect(rows).toHaveLength(1);
    const [row] = rows;
    expect(row.headerHeight).toBe(rowHeights.dayHeader);
    expect(row.height).toBe(rowHeights.dayHeader + 200 + options.gap);
    expect(row.segments).toEqual([
      { date: "2026-12-28", dayCount: 2, dayStart: 0, left: 0, startsHere: true, width: 404 },
      { date: "2026-12-26", dayCount: 2, dayStart: 2, left: 424, startsHere: true, width: 404 },
    ]);
    expect(problems(layout, options)).toEqual([]);
  });

  it("spills a long day over following rows without a header there", () => {
    const layout = buildLayout([squares("2026-12-28", 2), squares("2026-12-27", 10)], options);
    const rows = tilesRows(layout);
    expect(rows.map((row) => row.count)).toEqual([5, 5, 2]);
    expect(rows[0].segments.map((segment) => [segment.date, segment.startsHere])).toEqual([
      ["2026-12-28", true],
      ["2026-12-27", true],
    ]);
    const lastTile = rows[0].tiles[4];
    expect(lastTile.left + lastTile.width).toBe(options.width);
    for (const row of rows.slice(1)) {
      expect(row.segments).toHaveLength(1);
      expect(row.segments[0]).toMatchObject({ date: "2026-12-27", dayCount: 10, dayStart: 2, startsHere: false });
      expect(row.headerHeight).toBe(0);
      expect(row.height).toBe(row.tileHeight + options.gap);
    }
    expect(rowOfDate(layout, "2026-12-27")).toBe(layout.rows.indexOf(rows[0]));
    expect(rowOfDate(layout, "2026-12-01")).toBe(-1);
    expect(problems(layout, options)).toEqual([]);
  });

  it("starts a new row for a day whose first tile does not fit at the target height", () => {
    const layout = buildLayout([squares("2026-12-28", 4), squares("2026-12-27", 1)], options);
    const rows = tilesRows(layout);
    expect(rows.map((row) => row.count)).toEqual([4, 1]);
    // 4 squares + 3 gaps stretch to fill 1000 px (247 px tall, within 1.5x).
    expect(rows[0].tileHeight).toBe(247);
    expect(rows[0].tiles[3].left + rows[0].tiles[3].width).toBe(options.width);
    expect(rows[1].segments[0].startsHere).toBe(true);
  });

  it("never mixes two months in one row", () => {
    const layout = buildLayout([squares("2026-11-01", 1), squares("2026-10-31", 1)], {
      ...options,
      hasMore: true,
      showNewer: true,
    });
    expect(layout.rows.map((row) => row.kind)).toEqual(["newer", "month", "tiles", "month", "tiles", "loader"]);
    expect(problems(layout, options)).toEqual([]);
  });

  it("skips empty days and months", () => {
    const layout = buildLayout([squares("2026-11-02", 0), squares("2026-11-01", 1), squares("2026-10-05", 0)], options);
    expect(layout.rows.map((row) => row.kind)).toEqual(["month", "tiles"]);
    expect(layout.assets).toHaveLength(1);
  });

  it("fits a lone very wide asset into the width, even with no measured width", () => {
    const layout = buildLayout([{ assets: [asset("pano", 1000, 100)], date: "2026-11-01" }], {
      ...options,
      targetRowHeight: targetRowHeightFor(0),
      width: 0,
    });
    const [row] = tilesRows(layout);
    expect(row.tiles[0]).toMatchObject({ left: 0, width: 320 });
    expect(row.tileHeight).toBe(128);
  });
});

describe("navigation and offsets", () => {
  // Row 1: five squares filling 1000 px; row 2: a 2:1 tile and a square, left-aligned; then a new month.
  const layout = buildLayout(
    [
      squares("2026-11-29", 5),
      { assets: [asset("wide", 400, 200), asset("sq", 100, 100)], date: "2026-11-28" },
      squares("2026-10-01", 1),
    ],
    options,
  );

  it("maps every asset to its tiles row and keeps offsets consistent", () => {
    expect(layout.rows.map((row) => row.kind)).toEqual(["month", "tiles", "tiles", "month", "tiles"]);
    expect(layout.rowOfAsset).toEqual([1, 1, 1, 1, 1, 2, 2, 4]);
    expect(problems(layout, options)).toEqual([]);
  });

  it("moves up and down to the tile with the nearest horizontal centre", () => {
    expect(moveFocus(layout, 0, "ArrowDown")).toBe(5);
    expect(moveFocus(layout, 2, "ArrowDown")).toBe(6);
    expect(moveFocus(layout, 4, "ArrowDown")).toBe(6);
    expect(moveFocus(layout, 6, "ArrowUp")).toBe(2);
    expect(moveFocus(layout, 5, "ArrowUp")).toBe(1);
    expect(moveFocus(layout, 5, "ArrowDown")).toBe(7); // skips the month row
    expect(moveFocus(layout, 7, "ArrowUp")).toBe(5);
    expect(moveFocus(layout, 0, "ArrowUp")).toBe(0);
    expect(moveFocus(layout, 7, "ArrowDown")).toBe(7);
  });

  it("moves left, right, home and end over the flat list", () => {
    expect(moveFocus(layout, 0, "ArrowLeft")).toBe(0);
    expect(moveFocus(layout, 4, "ArrowRight")).toBe(5);
    expect(moveFocus(layout, 7, "ArrowRight")).toBe(7);
    expect(moveFocus(layout, 3, "Home")).toBe(0);
    expect(moveFocus(layout, 3, "End")).toBe(7);
  });

  it("finds the row where a day starts", () => {
    expect(rowOfDate(layout, "2026-11-28")).toBe(2);
    expect(rowOfDate(layout, "2026-10-01")).toBe(4);
  });

  it("finds rows and the sticky month by offset", () => {
    expect(rowAtOffset(layout.offsets, 0)).toBe(0);
    const octoberRow = layout.rows.findIndex((row) => row.kind === "month" && row.month === "2026-10");
    expect(monthAtOffset(layout, layout.offsets[octoberRow] + 1)).toBe("2026-10");
    expect(monthAtOffset(layout, layout.offsets[octoberRow] - 1)).toBe("2026-11");
  });
});

describe("large libraries", () => {
  it("lays out 50k assets of mixed shapes consistently", () => {
    let seed = 42;
    const random = () => {
      seed = (seed * 1664525 + 1013904223) % 4294967296;
      return seed / 4294967296;
    };
    const shapes: Array<[number | null, number | null, number]> = [
      [4000, 3000, 0],
      [3000, 4000, 0],
      [4000, 3000, 90],
      [1920, 1080, 0],
      [null, null, 0],
      [8000, 1000, 0],
      [1080, 1920, 0],
    ];
    const days: DayGroup[] = [];
    let total = 0;
    for (let day = 0; total < 50_000; day += 1) {
      const date = new Date(Date.UTC(2026, 11, 31) - day * 86_400_000).toISOString().slice(0, 10);
      const count = Math.min(50_000 - total, 1 + Math.floor(random() * (random() < 0.1 ? 200 : 12)));
      const assets = Array.from({ length: count }, (_, index) => {
        const [width, height, rotation] = shapes[Math.floor(random() * shapes.length)];
        return asset(`${date}:${index}`, width, height, rotation);
      });
      days.push({ assets, date });
      total += count;
    }

    const wide = { ...options, width: 1200 };
    const layout = buildLayout(days, wide);
    expect(layout.assets).toHaveLength(50_000);
    expect(problems(layout, wide)).toEqual([]);
    const rows = tilesRows(layout);
    const heights = rows.map((row) => row.tileHeight);
    expect(heights.reduce((low, value) => Math.min(low, value))).toBeGreaterThanOrEqual(100);
    expect(heights.reduce((high, value) => Math.max(high, value))).toBeLessThanOrEqual(300);
    const started = rows.flatMap((row) => row.segments.filter((segment) => segment.startsHere).map((s) => s.date));
    expect(started).toEqual(days.map((day) => day.date));
    const middle = days[days.length >> 1];
    const middleRow = layout.rows[rowOfDate(layout, middle.date)];
    expect(middleRow.kind === "tiles" && middleRow.start <= layout.assets.indexOf(middle.assets[0])).toBe(true);
  });
});
