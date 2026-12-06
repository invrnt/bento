import type { PointerEvent as ReactPointerEvent, RefObject } from "react";
import { useEffect, useRef, useState } from "react";

import type { MarqueeLayout, MarqueeRect } from "./marquee";
import { marqueeHits, rectFromPoints } from "./marquee";

export type MarqueeOptions = {
  count: number;
  layout: MarqueeLayout;
  /** The drag passed the threshold; `additive` when Ctrl, Cmd or Shift was held. */
  onBegin: (additive: boolean) => void;
  /** Escape pressed mid-drag. */
  onCancel: () => void;
  /** Indexes under the rectangle, on every move. */
  onChange: (indexes: number[]) => void;
  /** A plain click (no drag, no modifier) on empty space. */
  onClickEmpty: () => void;
};

/** The rectangle to draw, in the wrapper's coordinates. */
export type MarqueeBox = { height: number; left: number; top: number; width: number };

type DragState = {
  active: boolean;
  additive: boolean;
  anchor: { x: number; y: number };
  client: { x: number; y: number };
  scroller: HTMLElement;
  startClient: { x: number; y: number };
};

const dragThresholdPx = 4;
const edgeZonePx = 40;
const maxScrollStepPx = 18;

/**
 * Rubber-band selection over a virtualized grid or list. Attach `onPointerDown` to a wrapper whose first child is
 * the scroll container; the press must start on empty space (not on an item).
 */
export function useMarqueeSelection(wrapperRef: RefObject<HTMLElement | null>, options: MarqueeOptions) {
  const optionsRef = useRef(options);
  optionsRef.current = options;
  const dragRef = useRef<DragState | null>(null);
  const cleanupRef = useRef<(() => void) | null>(null);
  const [box, setBox] = useState<MarqueeBox | null>(null);

  useEffect(() => () => cleanupRef.current?.(), []);

  function contentPoint(scroller: HTMLElement, clientX: number, clientY: number) {
    const bounds = scroller.getBoundingClientRect();
    return {
      x: clientX - bounds.left - scroller.clientLeft,
      y: clientY - bounds.top - scroller.clientTop + scroller.scrollTop,
    };
  }

  function update() {
    const drag = dragRef.current;
    if (!drag?.active) {
      return;
    }
    const { scroller } = drag;
    const width = scroller.clientWidth;
    const point = contentPoint(scroller, drag.client.x, drag.client.y);
    const clamped = {
      x: Math.min(Math.max(point.x, 0), width),
      y: Math.min(Math.max(point.y, 0), scroller.scrollHeight),
    };
    const rect: MarqueeRect = rectFromPoints(drag.anchor, clamped);
    const { count, layout, onChange } = optionsRef.current;
    onChange(marqueeHits(rect, layout, count, width));

    const top = Math.max(rect.top - scroller.scrollTop, 0);
    const bottom = Math.min(rect.bottom - scroller.scrollTop, scroller.clientHeight);
    setBox({ height: Math.max(0, bottom - top), left: rect.left, top, width: rect.right - rect.left });
  }

  function onPointerDown(event: ReactPointerEvent<HTMLElement>) {
    const scroller = wrapperRef.current?.firstElementChild;
    if (event.button !== 0 || event.pointerType === "touch" || !(scroller instanceof HTMLElement)) {
      return;
    }
    const target = event.target;
    if (!(target instanceof Element) || target.closest('[role="gridcell"], [role="listitem"]')) {
      return;
    }
    const bounds = scroller.getBoundingClientRect();
    if (event.clientX - bounds.left - scroller.clientLeft >= scroller.clientWidth) {
      return; // the scrollbar
    }

    event.preventDefault();
    cleanupRef.current?.();
    const client = { x: event.clientX, y: event.clientY };
    dragRef.current = {
      active: false,
      additive: event.ctrlKey || event.metaKey || event.shiftKey,
      anchor: contentPoint(scroller, client.x, client.y),
      client,
      scroller,
      startClient: client,
    };

    let frame = 0;
    const pointerId = event.pointerId;

    const autoScroll = () => {
      const drag = dragRef.current;
      if (!drag?.active) {
        return;
      }
      const edges = drag.scroller.getBoundingClientRect();
      const above = edges.top + edgeZonePx - drag.client.y;
      const below = drag.client.y - (edges.bottom - edgeZonePx);
      const step =
        above > 0 ? -Math.min(maxScrollStepPx, above / 2) : below > 0 ? Math.min(maxScrollStepPx, below / 2) : 0;
      if (step !== 0) {
        drag.scroller.scrollTop += step;
        update();
      }
      frame = requestAnimationFrame(autoScroll);
    };

    const onMove = (move: PointerEvent) => {
      const drag = dragRef.current;
      if (!drag || move.pointerId !== pointerId) {
        return;
      }
      drag.client = { x: move.clientX, y: move.clientY };
      if (!drag.active) {
        const distance = Math.hypot(move.clientX - drag.startClient.x, move.clientY - drag.startClient.y);
        if (distance < dragThresholdPx) {
          return;
        }
        drag.active = true;
        window.getSelection()?.removeAllRanges();
        optionsRef.current.onBegin(drag.additive);
        frame = requestAnimationFrame(autoScroll);
      }
      update();
    };

    const finish = () => {
      cancelAnimationFrame(frame);
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
      window.removeEventListener("keydown", onKey, true);
      scroller.removeEventListener("scroll", update);
      dragRef.current = null;
      cleanupRef.current = null;
      setBox(null);
    };

    const onUp = (up: PointerEvent) => {
      if (up.pointerId !== pointerId) {
        return;
      }
      const drag = dragRef.current;
      if (drag && !drag.active && !drag.additive && up.type === "pointerup") {
        optionsRef.current.onClickEmpty();
      }
      finish();
    };

    const onKey = (key: KeyboardEvent) => {
      if (key.key === "Escape" && dragRef.current?.active) {
        key.preventDefault();
        key.stopPropagation();
        optionsRef.current.onCancel();
        finish();
      }
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
    window.addEventListener("keydown", onKey, true);
    scroller.addEventListener("scroll", update);
    cleanupRef.current = finish;
  }

  return { box, onPointerDown };
}
