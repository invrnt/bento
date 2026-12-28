import type { ReactNode, PointerEvent as ReactPointerEvent } from "react";
import { useEffect, useMemo, useRef, useState } from "react";

import { useElementSize } from "../../../components/useElementSize";
import { t } from "../../../i18n/dictionary";
import type { CropHandle, EditorDoc, Layer, Point, Rect, Tool } from "./editorModel";
import { dragCrop, hasEnds, layerAt, markerRadius, moveLayer, rectFrom, textBox, workingSize } from "./editorModel";
import { drawDoc, editorFont, workingImage } from "./renderEdit";

export type CanvasGesture =
  | { kind: "draw"; layer: Layer }
  | { kind: "move"; id: string; start: Point; layer: Layer }
  | { kind: "end"; id: string; end: "from" | "to"; layer: Layer }
  | { kind: "crop"; handle: CropHandle; start: Point; crop: Rect };

export type EditorCanvasProps = {
  aspect: number | null;
  doc: EditorDoc;
  /** Layer being drawn or changed, shown in place of the stored one until the gesture ends. */
  onBegin: (point: Point, hit: Layer | null) => CanvasGesture | null;
  onChange: (doc: EditorDoc | null) => void;
  onCommit: (doc: EditorDoc) => void;
  onDoubleClick: (point: Point, hit: Layer | null) => void;
  /** Uncommitted document during a gesture, else null. */
  preview: EditorDoc | null;
  selectedId: string | null;
  source: CanvasImageSource;
  tool: Tool;
  /** Text being typed: its layer is drawn by the input above the canvas, not here. */
  typingId: string | null;
  /** Extra overlays placed with the same view (the text input). */
  children?: (view: { scale: number; toScreen: (point: Point) => Point }) => ReactNode;
};

const HANDLE_PX = 12;

export type ViewTransform = { region: Rect; scale: number; left: number; top: number };

export type ViewMargins = { bottom: number; side: number; top: number };

/**
 * Where `region` (working pixels) sits in a stage of `stage` CSS pixels: fitted and centred in what the margins leave
 * (the bottom one keeps the photo clear of the floating toolbars).
 */
export function fitView(region: Rect, stage: { width: number; height: number }, margins: ViewMargins): ViewTransform {
  const width = Math.max(1, stage.width - margins.side * 2);
  const height = Math.max(1, stage.height - margins.top - margins.bottom);
  const scale = Math.min(width / region.width, height / region.height);
  return {
    region,
    scale,
    left: (stage.width - region.width * scale) / 2,
    top: margins.top + (height - region.height * scale) / 2,
  };
}

function cropHandles(crop: Rect): [CropHandle, Point][] {
  const { x, y, width, height } = crop;
  return [
    ["nw", { x, y }],
    ["n", { x: x + width / 2, y }],
    ["ne", { x: x + width, y }],
    ["e", { x: x + width, y: y + height / 2 }],
    ["se", { x: x + width, y: y + height }],
    ["s", { x: x + width / 2, y: y + height }],
    ["sw", { x, y: y + height }],
    ["w", { x, y: y + height / 2 }],
  ];
}

const handleCursor: Record<CropHandle, string> = {
  n: "ns-resize",
  s: "ns-resize",
  e: "ew-resize",
  w: "ew-resize",
  ne: "nesw-resize",
  sw: "nesw-resize",
  nw: "nwse-resize",
  se: "nwse-resize",
  move: "move",
};

/** The photo with its layers, fitted to the stage, and the pointer gestures that draw, move and crop. */
export function EditorCanvas({
  aspect,
  children,
  doc,
  onBegin,
  onChange,
  onCommit,
  onDoubleClick,
  preview,
  selectedId,
  source,
  tool,
  typingId,
}: EditorCanvasProps) {
  const stageRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const gesture = useRef<CanvasGesture | null>(null);
  const stage = useElementSize(stageRef, { height: 600, width: 800 });
  const [hoverCursor, setHoverCursor] = useState("default");
  const shown = preview ?? doc;
  const image = workingSize(shown);
  const cropping = tool === "crop";
  const region = cropping ? { x: 0, y: 0, width: image.width, height: image.height } : shown.crop;
  const compact = stage.width < 640;
  const view = fitView(region, stage, {
    bottom: compact ? 132 : 124,
    side: compact ? 8 : cropping ? 48 : 32,
    top: compact ? 12 : cropping ? 32 : 24,
  });
  // biome-ignore lint/correctness/useExhaustiveDependencies: the base depends only on the source and its orientation
  const base = useMemo(
    () => workingImage(source, shown),
    [source, shown.turns, shown.flipped, shown.source.width, shown.source.height],
  );

  useEffect(() => {
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;
    const ratio = window.devicePixelRatio || 1;
    const cssWidth = region.width * view.scale;
    const cssHeight = region.height * view.scale;
    canvas.width = Math.max(1, Math.round(cssWidth * ratio));
    canvas.height = Math.max(1, Math.round(cssHeight * ratio));
    const scale = view.scale * ratio;
    ctx.setTransform(scale, 0, 0, scale, -region.x * scale, -region.y * scale);
    ctx.imageSmoothingQuality = "high";
    drawDoc(
      ctx,
      base,
      shown,
      shown.layers.filter((layer) => layer.id !== typingId),
    );
  }, [base, region.height, region.width, region.x, region.y, shown, typingId, view.scale]);

  function toWorking(event: { clientX: number; clientY: number }): Point {
    const box = canvasRef.current?.getBoundingClientRect();
    const left = box?.left ?? 0;
    const top = box?.top ?? 0;
    return { x: (event.clientX - left) / view.scale + region.x, y: (event.clientY - top) / view.scale + region.y };
  }

  const slack = HANDLE_PX / view.scale;

  function cropHandleAt(point: Point): CropHandle | null {
    for (const [handle, at] of cropHandles(shown.crop)) {
      if (Math.abs(point.x - at.x) <= slack && Math.abs(point.y - at.y) <= slack) return handle;
    }
    const crop = shown.crop;
    if (point.x > crop.x && point.x < crop.x + crop.width && point.y > crop.y && point.y < crop.y + crop.height) {
      return "move";
    }
    return null;
  }

  function endAt(point: Point): "from" | "to" | null {
    const selected = shown.layers.find((layer) => layer.id === selectedId);
    if (!selected || !hasEnds(selected)) return null;
    if (Math.hypot(point.x - selected.to.x, point.y - selected.to.y) <= slack) return "to";
    if (Math.hypot(point.x - selected.from.x, point.y - selected.from.y) <= slack) return "from";
    return null;
  }

  function onPointerDown(event: ReactPointerEvent<HTMLDivElement>) {
    if (event.button !== 0) return;
    // Keep focus where it is: a text box opened by this press must not lose it to the stage.
    event.preventDefault();
    const point = toWorking(event);
    let next: CanvasGesture | null = null;
    if (cropping) {
      const handle = cropHandleAt(point);
      next = handle ? { kind: "crop", handle, start: point, crop: shown.crop } : null;
    } else if (tool === "select") {
      const end = endAt(point);
      const selected = shown.layers.find((layer) => layer.id === selectedId);
      if (end && selected) {
        next = { kind: "end", id: selected.id, end, layer: selected };
      } else {
        next = onBegin(point, layerAt(shown.layers, point, image, slack));
      }
    } else {
      next = onBegin(point, layerAt(shown.layers, point, image, slack));
    }
    gesture.current = next;
    if (next) {
      event.currentTarget.setPointerCapture?.(event.pointerId);
    }
  }

  function apply(next: CanvasGesture, point: Point): EditorDoc {
    switch (next.kind) {
      case "crop":
        return {
          ...doc,
          crop: dragCrop(
            next.crop,
            next.handle,
            { x: point.x - next.start.x, y: point.y - next.start.y },
            image,
            next.handle === "move" ? null : aspect,
          ),
        };
      case "move": {
        const moved = moveLayer(next.layer, { x: point.x - next.start.x, y: point.y - next.start.y });
        return { ...doc, layers: doc.layers.map((layer) => (layer.id === next.id ? moved : layer)) };
      }
      case "end": {
        const changed = { ...next.layer, [next.end]: point } as Layer;
        return { ...doc, layers: doc.layers.map((layer) => (layer.id === next.id ? changed : layer)) };
      }
      case "draw": {
        const layer = next.layer;
        let drawn: Layer = layer;
        if (layer.kind === "pen" || layer.kind === "highlighter") {
          const last = layer.points.at(-1);
          if (!last || Math.hypot(point.x - last.x, point.y - last.y) * view.scale >= 1.5) {
            drawn = { ...layer, points: [...layer.points, point] };
          }
        } else if (hasEnds(layer)) {
          drawn = { ...layer, to: point };
        }
        next.layer = drawn;
        return { ...doc, layers: [...doc.layers, drawn] };
      }
    }
  }

  function onPointerMove(event: ReactPointerEvent<HTMLDivElement>) {
    const point = toWorking(event);
    const current = gesture.current;
    if (!current) {
      if (cropping) {
        const handle = cropHandleAt(point);
        setHoverCursor(handle ? handleCursor[handle] : "default");
      } else if (tool === "select") {
        setHoverCursor(endAt(point) ? "grab" : layerAt(shown.layers, point, image, slack) ? "move" : "default");
      }
      return;
    }
    onChange(apply(current, point));
  }

  function onPointerUp(event: ReactPointerEvent<HTMLDivElement>) {
    const current = gesture.current;
    gesture.current = null;
    if (!current) return;
    onCommit(apply(current, toWorking(event)));
  }

  const selected = shown.layers.find((layer) => layer.id === selectedId) ?? null;
  const selectionBox = selected && !cropping ? layerBounds(selected, image) : null;
  const toScreen = (point: Point) => ({
    x: view.left + (point.x - region.x) * view.scale,
    y: view.top + (point.y - region.y) * view.scale,
  });
  const cursor = cropping || tool === "select" ? hoverCursor : tool === "text" ? "text" : "crosshair";

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: drawing is pointer input; the keyboard has its own shortcuts
    <div
      className="absolute inset-0 touch-none select-none"
      onDoubleClick={(event) => {
        const point = toWorking(event);
        onDoubleClick(point, layerAt(shown.layers, point, image, slack));
      }}
      onPointerCancel={() => {
        gesture.current = null;
        onChange(null);
      }}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      ref={stageRef}
      style={{ cursor }}
    >
      <canvas
        aria-label={t("editor.canvasLabel")}
        className="absolute shadow-[0_8px_40px_rgb(0_0_0/0.45)]"
        ref={canvasRef}
        role="img"
        style={{
          height: region.height * view.scale,
          left: view.left,
          top: view.top,
          width: region.width * view.scale,
        }}
      />
      {cropping ? <CropOverlay crop={shown.crop} toScreen={toScreen} /> : null}
      {selectionBox && selected ? <SelectionOverlay box={selectionBox} layer={selected} toScreen={toScreen} /> : null}
      {children ? children({ toScreen, scale: view.scale }) : null}
    </div>
  );
}

function layerBounds(layer: Layer, image: { width: number; height: number }): Rect {
  switch (layer.kind) {
    case "pen":
    case "highlighter": {
      const xs = layer.points.map((point) => point.x);
      const ys = layer.points.map((point) => point.y);
      return rectFrom({ x: Math.min(...xs), y: Math.min(...ys) }, { x: Math.max(...xs), y: Math.max(...ys) });
    }
    case "text":
      return textBox(layer, image, measureText);
    case "marker": {
      const radius = markerRadius(layer.size, image);
      return { x: layer.at.x - radius, y: layer.at.y - radius, width: radius * 2, height: radius * 2 };
    }
    default:
      return rectFrom(layer.from, layer.to);
  }
}

let measureContext: CanvasRenderingContext2D | null | undefined;

/** Text width with the editor font, or undefined where canvas is not available (tests). */
export function measureText(text: string, size: number): number {
  if (measureContext === undefined) {
    measureContext = typeof document === "undefined" ? null : document.createElement("canvas").getContext("2d");
  }
  if (!measureContext) return text.length * size * 0.56;
  measureContext.font = editorFont(size);
  return measureContext.measureText(text).width;
}

type ToScreen = (point: Point) => Point;

function SelectionOverlay({ box, layer, toScreen }: { box: Rect; layer: Layer; toScreen: ToScreen }) {
  const topLeft = toScreen({ x: box.x, y: box.y });
  const bottomRight = toScreen({ x: box.x + box.width, y: box.y + box.height });
  const pad = 6;
  return (
    <>
      <div
        aria-hidden="true"
        className="pointer-events-none absolute rounded-sm border border-dashed border-white/85 shadow-[0_0_0_1px_rgb(0_0_0/0.35)]"
        style={{
          height: bottomRight.y - topLeft.y + pad * 2,
          left: topLeft.x - pad,
          top: topLeft.y - pad,
          width: bottomRight.x - topLeft.x + pad * 2,
        }}
      />
      {hasEnds(layer)
        ? [layer.from, layer.to].map((point, index) => {
            const at = toScreen(point);
            return (
              <span
                aria-hidden="true"
                className="pointer-events-none absolute size-3 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-accent bg-white shadow"
                // biome-ignore lint/suspicious/noArrayIndexKey: two fixed ends
                key={index}
                style={{ left: at.x, top: at.y }}
              />
            );
          })
        : null}
    </>
  );
}

function CropOverlay({ crop, toScreen }: { crop: Rect; toScreen: ToScreen }) {
  const topLeft = toScreen({ x: crop.x, y: crop.y });
  const bottomRight = toScreen({ x: crop.x + crop.width, y: crop.y + crop.height });
  const width = bottomRight.x - topLeft.x;
  const height = bottomRight.y - topLeft.y;
  return (
    <div
      aria-hidden="true"
      className="pointer-events-none absolute border border-white shadow-[0_0_0_9999px_rgb(0_0_0/0.55)]"
      style={{ height, left: topLeft.x, top: topLeft.y, width }}
    >
      {[1, 2].map((line) => (
        <span className="absolute inset-y-0 w-px bg-white/35" key={`v${line}`} style={{ left: (width * line) / 3 }} />
      ))}
      {[1, 2].map((line) => (
        <span className="absolute inset-x-0 h-px bg-white/35" key={`h${line}`} style={{ top: (height * line) / 3 }} />
      ))}
      {cropHandles({ x: 0, y: 0, width, height }).map(([handle, at]) => (
        <span
          className={
            handle.length === 2
              ? "absolute size-4 -translate-x-1/2 -translate-y-1/2 rounded-[3px] border-2 border-white bg-white/20"
              : "absolute size-2.5 -translate-x-1/2 -translate-y-1/2 rounded-full bg-white"
          }
          key={handle}
          style={{ left: at.x, top: at.y }}
        />
      ))}
    </div>
  );
}
