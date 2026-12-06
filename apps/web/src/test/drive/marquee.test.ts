import { describe, expect, it } from "vitest";

import { marqueeHits, rectFromPoints } from "../../features/drive/marquee";

const grid = { gap: 10, kind: "grid", minColumnWidth: 100, rowHeight: 100 } as const;
const list = { kind: "list", rowHeight: 50 } as const;

describe("marqueeHits", () => {
  it("normalizes a rectangle dragged in any direction", () => {
    expect(rectFromPoints({ x: 50, y: 80 }, { x: 10, y: 20 })).toEqual({ bottom: 80, left: 10, right: 50, top: 20 });
  });

  it("hits the grid cells the rectangle touches and skips the gaps", () => {
    // 320px wide → 3 columns of 100px with 10px gaps; rows every 110px.
    expect(marqueeHits(rectFromPoints({ x: 50, y: 50 }, { x: 150, y: 150 }), grid, 9, 320)).toEqual([0, 1, 3, 4]);
    expect(marqueeHits(rectFromPoints({ x: 102, y: 0 }, { x: 108, y: 300 }), grid, 9, 320)).toEqual([]);
    expect(marqueeHits(rectFromPoints({ x: 0, y: 102 }, { x: 320, y: 108 }), grid, 9, 320)).toEqual([]);
  });

  it("ignores cells past the last item", () => {
    expect(marqueeHits(rectFromPoints({ x: 0, y: 0 }, { x: 320, y: 1000 }), grid, 4, 320)).toEqual([0, 1, 2, 3]);
  });

  it("hits every list row the rectangle spans", () => {
    expect(marqueeHits(rectFromPoints({ x: 5, y: 60 }, { x: 40, y: 140 }), list, 10, 400)).toEqual([1, 2]);
    expect(marqueeHits(rectFromPoints({ x: 5, y: 600 }, { x: 40, y: 900 }), list, 10, 400)).toEqual([]);
  });
});
