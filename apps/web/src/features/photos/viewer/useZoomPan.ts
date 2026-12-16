import type { CSSProperties, RefObject } from "react";
import { useCallback, useEffect, useRef, useState } from "react";
import { isEditableTarget } from "../../../lib/shortcuts";
import type { Point, ZoomGeometry, ZoomTransform } from "./zoomMath";
import {
  doubleClickZoom,
  fitTransform,
  isTrackpadScroll,
  isZoomed,
  keyZoomStep,
  panBy,
  transformStyle,
  viewportCenter,
  wheelZoomFactor,
  zoomAt,
} from "./zoomMath";

export type ZoomPanOptions = {
  /** Double click toggles fit ↔ zoom at the pointer (photos; videos keep double click for full screen). */
  doubleClick?: boolean;
  /** `+` / `-` zoom and `0` resets, from anywhere in the surrounding dialog. */
  keyboard?: boolean;
  /** Reads the geometry at gesture time; null while the surface is not laid out. */
  measure: () => ZoomGeometry | null;
  /** Any change (another asset, a resize, a rotation) returns to fit. */
  resetKey: string;
  /** Element that receives the wheel, pointer and double-click gestures. */
  surfaceRef: RefObject<HTMLElement | null>;
};

export type ZoomPan = {
  /** True while a drag or pinch is moving the content (no transition, grabbing cursor). */
  dragging: boolean;
  reset: () => void;
  /** Style for the element that scales: transform plus a short transition for discrete steps. */
  style: CSSProperties;
  transform: ZoomTransform;
  zoomed: boolean;
};

/** Movement (CSS px) after which a press counts as a drag and its click is swallowed. */
const dragSlop = 4;

/**
 * Desktop zoom for the media viewer, matching the Android viewer: mouse wheel and trackpad pinch (Ctrl+wheel) zoom
 * at the pointer up to 8×, a two-finger trackpad scroll or a drag pans while zoomed, a touchscreen pinch zooms,
 * double click toggles, `+` `-` `0` from the keyboard. Native listeners, because wheel must be non-passive to stop
 * the window's own Ctrl+wheel page zoom.
 */
export function useZoomPan({
  doubleClick = false,
  keyboard = false,
  measure,
  resetKey,
  surfaceRef,
}: ZoomPanOptions): ZoomPan {
  const [transform, setTransform] = useState<ZoomTransform>(fitTransform);
  const [animate, setAnimate] = useState(false);
  const [dragging, setDragging] = useState(false);
  const transformRef = useRef(transform);
  transformRef.current = transform;
  const measureRef = useRef(measure);
  measureRef.current = measure;

  const apply = useCallback((next: ZoomTransform, animated: boolean) => {
    transformRef.current = next;
    setAnimate(animated);
    setTransform(next);
  }, []);

  const reset = useCallback(() => apply(fitTransform, true), [apply]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: resetKey is a deliberate re-run trigger
  useEffect(() => {
    transformRef.current = fitTransform;
    setAnimate(false);
    setTransform(fitTransform);
  }, [resetKey]);

  useEffect(() => {
    const surface = surfaceRef.current;
    if (!surface) {
      return undefined;
    }
    const pointers = new Map<number, Point>();
    let pinchStart: { distance: number; scale: number } | null = null;
    let moved = 0;
    let swallowClick = false;

    function onWheel(event: WheelEvent) {
      const geometry = measureRef.current();
      if (!geometry) {
        return;
      }
      const current = transformRef.current;
      const pinch = event.ctrlKey || event.metaKey;
      if (!pinch && isTrackpadScroll(event)) {
        // Two-finger scroll: pans a zoomed photo; at fit the page has nothing to scroll, so leave it alone.
        if (isZoomed(current)) {
          event.preventDefault();
          apply(panBy(current, -event.deltaX, -event.deltaY, geometry), false);
        }
        return;
      }
      event.preventDefault();
      const next = zoomAt(
        current,
        current.scale * wheelZoomFactor(event.deltaY, event.deltaMode, pinch),
        { x: event.clientX, y: event.clientY },
        geometry,
      );
      apply(next, false);
    }

    function pinchDistance(): number {
      const [a, b] = [...pointers.values()];
      return a && b ? Math.hypot(a.x - b.x, a.y - b.y) : 0;
    }

    function onPointerDown(event: PointerEvent) {
      if (event.pointerType === "mouse" && event.button !== 0) {
        return;
      }
      // Controls inside the surface (video buttons, sliders) keep their own pointer handling.
      if (event.target instanceof Element && event.target.closest("button, input, a, [role='slider']")) {
        return;
      }
      pointers.set(event.pointerId, { x: event.clientX, y: event.clientY });
      moved = 0;
      swallowClick = false;
      if (pointers.size === 2) {
        pinchStart = { distance: pinchDistance(), scale: transformRef.current.scale };
      }
      if (pointers.size === 2 || isZoomed(transformRef.current)) {
        surface?.setPointerCapture?.(event.pointerId);
        setDragging(true);
      }
    }

    function onPointerMove(event: PointerEvent) {
      const last = pointers.get(event.pointerId);
      if (!last) {
        return;
      }
      const point = { x: event.clientX, y: event.clientY };
      pointers.set(event.pointerId, point);
      const geometry = measureRef.current();
      if (!geometry) {
        return;
      }
      if (pinchStart && pointers.size === 2) {
        const [a, b] = [...pointers.values()];
        const distance = pinchDistance();
        if (pinchStart.distance > 0 && distance > 0) {
          moved += dragSlop;
          const midpoint = { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
          apply(
            zoomAt(transformRef.current, (pinchStart.scale * distance) / pinchStart.distance, midpoint, geometry),
            false,
          );
        }
        return;
      }
      if (pointers.size !== 1 || !isZoomed(transformRef.current)) {
        return;
      }
      const dx = point.x - last.x;
      const dy = point.y - last.y;
      moved += Math.abs(dx) + Math.abs(dy);
      apply(panBy(transformRef.current, dx, dy, geometry), false);
    }

    function onPointerUp(event: PointerEvent) {
      if (!pointers.delete(event.pointerId)) {
        return;
      }
      if (pointers.size < 2) {
        pinchStart = null;
      }
      if (pointers.size === 0) {
        swallowClick = moved > dragSlop;
        setDragging(false);
      }
    }

    function onClickCapture(event: MouseEvent) {
      // A drag that ends over the media is not a click (no play/pause toggle on a video, no backdrop close).
      if (swallowClick) {
        swallowClick = false;
        event.stopPropagation();
        event.preventDefault();
      }
    }

    function onDoubleClick(event: MouseEvent) {
      if (!doubleClick) {
        return;
      }
      const geometry = measureRef.current();
      if (!geometry) {
        return;
      }
      event.preventDefault();
      const current = transformRef.current;
      apply(
        isZoomed(current)
          ? fitTransform
          : zoomAt(current, doubleClickZoom, { x: event.clientX, y: event.clientY }, geometry),
        true,
      );
    }

    surface.addEventListener("wheel", onWheel, { passive: false });
    surface.addEventListener("pointerdown", onPointerDown);
    surface.addEventListener("pointermove", onPointerMove);
    surface.addEventListener("pointerup", onPointerUp);
    surface.addEventListener("pointercancel", onPointerUp);
    surface.addEventListener("click", onClickCapture, true);
    surface.addEventListener("dblclick", onDoubleClick);
    return () => {
      surface.removeEventListener("wheel", onWheel);
      surface.removeEventListener("pointerdown", onPointerDown);
      surface.removeEventListener("pointermove", onPointerMove);
      surface.removeEventListener("pointerup", onPointerUp);
      surface.removeEventListener("pointercancel", onPointerUp);
      surface.removeEventListener("click", onClickCapture, true);
      surface.removeEventListener("dblclick", onDoubleClick);
    };
  }, [apply, doubleClick, surfaceRef]);

  useEffect(() => {
    if (!keyboard) {
      return undefined;
    }
    function onKeyDown(event: KeyboardEvent) {
      if (event.defaultPrevented || event.isComposing || event.ctrlKey || event.metaKey || event.altKey) {
        return;
      }
      const step = zoomKeyStep(event.key);
      if (step === null) {
        return;
      }
      const surface = surfaceRef.current;
      const target = event.target instanceof Node ? event.target : null;
      if (!surface || isEditableTarget(target) || !ownsKeyboard(surface, target)) {
        return;
      }
      const geometry = measureRef.current();
      if (!geometry) {
        return;
      }
      event.preventDefault();
      const current = transformRef.current;
      apply(
        step === 0 ? fitTransform : zoomAt(current, current.scale * step, viewportCenter(geometry), geometry),
        true,
      );
    }
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [apply, keyboard, surfaceRef]);

  return {
    dragging,
    reset,
    style: {
      transform: transformStyle(transform),
      transition: animate && !dragging ? "transform 180ms ease-out" : undefined,
    },
    transform,
    zoomed: isZoomed(transform),
  };
}

/** The scale factor a key applies: `+`/`=` in, `-`/`_` out, `0` back to fit (0). */
export function zoomKeyStep(key: string): number | null {
  if (key === "+" || key === "=") return keyZoomStep;
  if (key === "-" || key === "_") return 1 / keyZoomStep;
  if (key === "0") return 0;
  return null;
}

/** Keys reach the viewer from its own dialog or the bare document, never from a dialog opened above it. */
function ownsKeyboard(surface: HTMLElement, target: Node | null): boolean {
  if (!target || target === document || target === document.body || target === document.documentElement) {
    return true;
  }
  const dialog = surface.closest('[role="dialog"]');
  return dialog ? dialog.contains(target) : true;
}
