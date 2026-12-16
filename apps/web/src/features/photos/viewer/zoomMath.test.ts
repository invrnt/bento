import { describe, expect, it } from "vitest";
import type { ZoomGeometry } from "./zoomMath";
import {
  clampTransform,
  fitTransform,
  isTrackpadScroll,
  maxZoom,
  panBy,
  transformStyle,
  wheelZoomFactor,
  zoomAt,
} from "./zoomMath";

// A 400x200 picture centred in an 800x600 viewport.
const geometry: ZoomGeometry = {
  center: { x: 400, y: 300 },
  size: { height: 200, width: 400 },
  viewport: { bottom: 600, left: 0, right: 800, top: 0 },
};

describe("zoomMath", () => {
  it("keeps the point under the cursor in place while zooming", () => {
    const anchor = { x: 500, y: 300 };
    const zoomed = zoomAt(fitTransform, 4, anchor, geometry);
    expect(zoomed.scale).toBe(4);
    // The content point 100 px right of centre stays under the anchor: 400 + x + 100 * 4 = 500.
    expect(zoomed.x).toBe(-300);
    expect(geometry.center.x + zoomed.x + 100 * zoomed.scale).toBe(anchor.x);
  });

  it("clamps the scale between fit and the Android ceiling", () => {
    expect(zoomAt(fitTransform, 50, geometry.center, geometry).scale).toBe(maxZoom);
    expect(zoomAt({ scale: 2, x: 100, y: 0 }, 0.2, geometry.center, geometry)).toEqual(fitTransform);
  });

  it("stops panning at the viewport edges and centres an axis that still fits", () => {
    const zoomed = { scale: 2, x: 0, y: 0 };
    // 800 px wide = viewport width: nothing to pan horizontally; 400 px tall in 600: stays centred.
    expect(panBy(zoomed, 500, 500, geometry)).toEqual({ scale: 2, x: 0, y: 0 });
    const wider = { scale: 4, x: 0, y: 0 };
    // 1600x800 in 800x600: x within ±400, y within ±100.
    expect(panBy(wider, 1000, -1000, geometry)).toEqual({ scale: 4, x: 400, y: -100 });
  });

  it("snaps a near-fit zoom back to fit", () => {
    expect(clampTransform({ scale: 1.004, x: 3, y: 3 }, geometry)).toEqual(fitTransform);
  });

  it("zooms a mouse notch gently and a trackpad pinch steeply", () => {
    expect(wheelZoomFactor(-100, 0, false)).toBeCloseTo(Math.exp(0.15));
    expect(wheelZoomFactor(100, 0, false)).toBeLessThan(1);
    expect(wheelZoomFactor(-10, 0, true)).toBeCloseTo(Math.exp(0.1));
    expect(wheelZoomFactor(-3, 1, false)).toBeCloseTo(Math.exp(48 * 0.0015));
  });

  it("tells a trackpad scroll from a mouse wheel notch", () => {
    expect(isTrackpadScroll({ deltaMode: 0, deltaX: 0, deltaY: 100, wheelDeltaY: -120 })).toBe(false);
    expect(isTrackpadScroll({ deltaMode: 1, deltaX: 0, deltaY: 3 })).toBe(false);
    expect(isTrackpadScroll({ deltaMode: 0, deltaX: 4, deltaY: 10 })).toBe(true);
    expect(isTrackpadScroll({ deltaMode: 0, deltaX: 0, deltaY: 2.5 })).toBe(true);
    expect(isTrackpadScroll({ deltaMode: 0, deltaX: 0, deltaY: 12, wheelDeltaY: -36 })).toBe(true);
  });

  it("writes no transform at fit", () => {
    expect(transformStyle(fitTransform)).toBeUndefined();
    expect(transformStyle({ scale: 2, x: 10, y: -5 })).toBe("translate3d(10px, -5px, 0) scale(2)");
  });
});
