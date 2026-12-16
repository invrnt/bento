/**
 * Pure zoom/pan math for the media viewer. A transform is `translate(x, y) scale(scale)` around the content's own
 * centre; `scale` is relative to the fitted size (1 = fit), like the Android viewer's zoom fraction.
 */

export type ZoomTransform = {
  scale: number;
  x: number;
  y: number;
};

export type Point = { x: number; y: number };

/** Where the content sits and what may show it, in client (CSS px) coordinates, read without the zoom transform. */
export type ZoomGeometry = {
  /** Centre of the content at fit. */
  center: Point;
  /** On-screen size of the content at fit (after any rotation). */
  size: { height: number; width: number };
  /** Area the zoomed content may fill; panning stops at its edges. */
  viewport: { bottom: number; left: number; right: number; top: number };
};

export const fitTransform: ZoomTransform = { scale: 1, x: 0, y: 0 };

/** Same ceiling as the Android viewer (`ZoomSpec(maxZoomFactor = 8f)`). */
export const maxZoom = 8;
/** Where a double click lands from fit. */
export const doubleClickZoom = 2.5;
/** One `+` / `-` key press. */
export const keyZoomStep = 1.5;
/** Below this the content snaps back to fit, so a near-1 zoom never leaves paging-blocking leftovers. */
const fitSnap = 1.01;

export function isZoomed(transform: ZoomTransform): boolean {
  return transform.scale > 1;
}

function clampAxis(offset: number, extent: number, center: number, min: number, max: number): number {
  if (extent <= max - min) {
    // Smaller than the viewport on this axis: keep it centred where it sits at fit.
    return 0;
  }
  const lowest = max - center - extent / 2;
  const highest = min - center + extent / 2;
  return Math.min(highest, Math.max(lowest, offset));
}

/** Keeps the scale in [1, maxZoom] and the content covering the viewport (no empty edge while it is larger). */
export function clampTransform(transform: ZoomTransform, geometry: ZoomGeometry): ZoomTransform {
  const scale = Math.min(maxZoom, Math.max(1, transform.scale));
  if (scale < fitSnap) {
    return fitTransform;
  }
  const { center, size, viewport } = geometry;
  return {
    scale,
    x: clampAxis(transform.x, size.width * scale, center.x, viewport.left, viewport.right),
    y: clampAxis(transform.y, size.height * scale, center.y, viewport.top, viewport.bottom),
  };
}

/** Zooms to `nextScale`, keeping the content point under `anchor` (a client point) where it is. */
export function zoomAt(
  transform: ZoomTransform,
  nextScale: number,
  anchor: Point,
  geometry: ZoomGeometry,
): ZoomTransform {
  const scale = Math.min(maxZoom, Math.max(1, nextScale));
  const { center } = geometry;
  // The content point under the anchor, in unscaled content coordinates around its centre.
  const localX = (anchor.x - center.x - transform.x) / transform.scale;
  const localY = (anchor.y - center.y - transform.y) / transform.scale;
  return clampTransform(
    { scale, x: anchor.x - center.x - localX * scale, y: anchor.y - center.y - localY * scale },
    geometry,
  );
}

export function panBy(transform: ZoomTransform, dx: number, dy: number, geometry: ZoomGeometry): ZoomTransform {
  return clampTransform({ ...transform, x: transform.x + dx, y: transform.y + dy }, geometry);
}

/** Centre of the viewport: the anchor for keyboard zoom. */
export function viewportCenter(geometry: ZoomGeometry): Point {
  const { viewport } = geometry;
  return { x: (viewport.left + viewport.right) / 2, y: (viewport.top + viewport.bottom) / 2 };
}

/**
 * Scale factor for one wheel event. A trackpad pinch arrives as a Ctrl+wheel with small deltas, so it gets a
 * steeper curve than a mouse notch (~100 px, about 15 %).
 */
export function wheelZoomFactor(deltaY: number, deltaMode: number, pinch: boolean): number {
  const pixels = deltaMode === 1 ? deltaY * 16 : deltaMode === 2 ? deltaY * 400 : deltaY;
  const clamped = Math.max(-200, Math.min(200, pixels));
  return Math.exp(-clamped * (pinch ? 0.01 : 0.0015));
}

type WheelLike = Pick<WheelEvent, "deltaMode" | "deltaX" | "deltaY"> & { wheelDeltaY?: number };

/**
 * True for a two-finger trackpad scroll (pans the zoomed content) rather than a mouse wheel notch (zooms).
 * Chromium reports mouse notches as whole multiples of 120 in `wheelDeltaY` with no horizontal part.
 */
export function isTrackpadScroll(event: WheelLike): boolean {
  if (event.deltaMode !== 0) {
    return false;
  }
  if (event.deltaX !== 0 || !Number.isInteger(event.deltaY)) {
    return true;
  }
  const legacy = event.wheelDeltaY;
  return typeof legacy === "number" && legacy !== 0 && legacy % 120 !== 0;
}

export function transformStyle(transform: ZoomTransform): string | undefined {
  if (transform.scale === 1 && transform.x === 0 && transform.y === 0) {
    return undefined;
  }
  return `translate3d(${transform.x}px, ${transform.y}px, 0) scale(${transform.scale})`;
}
