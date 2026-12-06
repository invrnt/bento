import { describe, expect, it } from "vitest";

import type { PhotoAsset } from "../../../api/photos";
import { buildLayout, monthAtOffset, moveFocus, rowAtOffset } from "./rows";

const asset = (id: string) => ({ id }) as PhotoAsset;
const day = (date: string, count: number, prefix: string) => ({
  assets: Array.from({ length: count }, (_, index) => asset(`${prefix}${index}`)),
  date,
});

const layout = buildLayout([day("2026-11-29", 5, "x"), day("2026-11-28", 2, "y"), day("2026-10-01", 4, "z")], {
  columns: 4,
  gap: 4,
  hasMore: false,
  showNewer: false,
  tileSize: 100,
});

describe("timeline rows", () => {
  it("emits month, day and tile rows", () => {
    expect(layout.rows.map((row) => row.kind)).toEqual([
      "month",
      "day",
      "tiles",
      "tiles",
      "day",
      "tiles",
      "month",
      "day",
      "tiles",
    ]);
    expect(layout.assets).toHaveLength(11);
  });

  it("moves focus by column across day headers", () => {
    expect(moveFocus(layout, 2, "ArrowDown")).toBe(4); // column 2 of a 1-tile row clamps to x4
    expect(moveFocus(layout, 4, "ArrowDown")).toBe(5); // into the next day
    expect(moveFocus(layout, 6, "ArrowDown")).toBe(8); // next month, same column
    expect(moveFocus(layout, 8, "ArrowUp")).toBe(6);
    expect(moveFocus(layout, 0, "ArrowLeft")).toBe(0);
    expect(moveFocus(layout, 10, "ArrowRight")).toBe(10);
  });

  it("finds rows and the sticky month by offset", () => {
    expect(rowAtOffset(layout.offsets, 0)).toBe(0);
    const octoberRow = layout.rows.findIndex((row) => row.kind === "month" && row.month === "2026-10");
    expect(monthAtOffset(layout, layout.offsets[octoberRow] + 1)).toBe("2026-10");
    expect(monthAtOffset(layout, layout.offsets[octoberRow] - 1)).toBe("2026-11");
  });
});
