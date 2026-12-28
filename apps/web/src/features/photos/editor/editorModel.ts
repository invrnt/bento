/**
 * The photo editor's document (`docs/design/photo-editor.md`): a working image (the source turned in quarter turns and
 * maybe mirrored), a crop rectangle and annotation layers, all in working-image pixels. Every edit returns a new
 * document, so undo and redo are a list of documents. Nothing here touches the DOM.
 */

export type Point = { x: number; y: number };
export type Rect = { x: number; y: number; width: number; height: number };
export type Size = { width: number; height: number };

export type Tool =
  | "select"
  | "crop"
  | "arrow"
  | "line"
  | "rect"
  | "ellipse"
  | "pen"
  | "highlighter"
  | "text"
  | "marker"
  | "redact";

/** Stroke size step: thin, medium, thick. */
export type StrokeSize = 0 | 1 | 2;
export type RedactStyle = "solid" | "pixelate";

type LayerBase = { color: string; id: string; size: StrokeSize };

export type SegmentLayer = LayerBase & { kind: "arrow" | "line"; from: Point; to: Point };
export type BoxLayer = LayerBase & { kind: "rect" | "ellipse"; filled: boolean; from: Point; to: Point };
export type StrokeLayer = LayerBase & { kind: "pen" | "highlighter"; points: Point[] };
export type TextLayer = LayerBase & { at: Point; kind: "text"; text: string };
export type MarkerLayer = LayerBase & { at: Point; kind: "marker"; number: number };
export type RedactLayer = LayerBase & { from: Point; kind: "redact"; style: RedactStyle; to: Point };

export type Layer = SegmentLayer | BoxLayer | StrokeLayer | TextLayer | MarkerLayer | RedactLayer;

export type EditorDoc = {
  /** The source image's size, before turns. */
  source: Size;
  /** Clockwise quarter turns applied to the source (0 to 3). */
  turns: number;
  /** Mirrored left to right, after the turns. */
  flipped: boolean;
  /** In working-image pixels; always inside the working image. */
  crop: Rect;
  layers: Layer[];
};

/** Annotation colours: user content, so they keep their colour in both themes. */
export const EDITOR_COLORS = ["#e5484d", "#f76b15", "#ffc53d", "#30a46c", "#3e63dd", "#ffffff", "#1c1917"] as const;

export const ASPECTS = {
  free: null,
  original: "original",
  square: 1,
  "4:3": 4 / 3,
  "16:9": 16 / 9,
} as const;
export type AspectKey = keyof typeof ASPECTS;

export const MIN_CROP = 16;

export function newDoc(source: Size, turns = 0): EditorDoc {
  const doc: EditorDoc = {
    source,
    turns: 0,
    flipped: false,
    crop: { x: 0, y: 0, width: source.width, height: source.height },
    layers: [],
  };
  let turned = doc;
  for (let index = 0; index < ((turns % 4) + 4) % 4; index += 1) {
    turned = rotateDoc(turned, 1);
  }
  return turned;
}

/** The working image's size: the source with its quarter turns. */
export function workingSize(doc: Pick<EditorDoc, "source" | "turns">): Size {
  return doc.turns % 2 === 0
    ? { width: doc.source.width, height: doc.source.height }
    : { width: doc.source.height, height: doc.source.width };
}

/** Whether anything would change in the saved image. */
export function isEdited(doc: EditorDoc, initialTurns = 0): boolean {
  const size = workingSize(doc);
  const fullCrop =
    doc.crop.x === 0 && doc.crop.y === 0 && doc.crop.width === size.width && doc.crop.height === size.height;
  return doc.layers.length > 0 || doc.flipped || doc.turns !== ((initialTurns % 4) + 4) % 4 || !fullCrop;
}

// Geometry ------------------------------------------------------------------------------------------------------------

export function rectFrom(a: Point, b: Point): Rect {
  return { x: Math.min(a.x, b.x), y: Math.min(a.y, b.y), width: Math.abs(b.x - a.x), height: Math.abs(b.y - a.y) };
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), max);
}

function mapPoint(point: Point, map: (point: Point) => Point): Point {
  return map(point);
}

function mapLayer(layer: Layer, map: (point: Point) => Point): Layer {
  switch (layer.kind) {
    case "arrow":
    case "line":
    case "rect":
    case "ellipse":
    case "redact":
      return { ...layer, from: mapPoint(layer.from, map), to: mapPoint(layer.to, map) };
    case "pen":
    case "highlighter":
      return { ...layer, points: layer.points.map(map) };
    case "text":
    case "marker":
      return { ...layer, at: mapPoint(layer.at, map) };
  }
}

function mapRect(rect: Rect, map: (point: Point) => Point): Rect {
  return rectFrom(map({ x: rect.x, y: rect.y }), map({ x: rect.x + rect.width, y: rect.y + rect.height }));
}

/**
 * Turns the whole document a quarter turn (`1` clockwise, `-1` counter-clockwise). Layers and the crop turn with the
 * image; text and markers keep reading upright.
 */
export function rotateDoc(doc: EditorDoc, direction: 1 | -1): EditorDoc {
  const { width, height } = workingSize(doc);
  const map =
    direction === 1
      ? (point: Point) => ({ x: height - point.y, y: point.x })
      : (point: Point) => ({ x: point.y, y: width - point.x });
  // A mirrored image turned clockwise is the unmirrored one turned the other way, then mirrored.
  const turnStep = doc.flipped ? -direction : direction;
  return {
    ...doc,
    turns: (((doc.turns + turnStep) % 4) + 4) % 4,
    crop: mapRect(doc.crop, map),
    layers: doc.layers.map((layer) => mapLayer(layer, map)),
  };
}

/** Mirrors the document left to right, layers and crop included. */
export function flipDoc(doc: EditorDoc): EditorDoc {
  const { width } = workingSize(doc);
  const map = (point: Point) => ({ x: width - point.x, y: point.y });
  return {
    ...doc,
    flipped: !doc.flipped,
    crop: mapRect(doc.crop, map),
    layers: doc.layers.map((layer) => mapLayer(layer, map)),
  };
}

export type CropHandle = "n" | "s" | "e" | "w" | "ne" | "nw" | "se" | "sw" | "move";

/** The aspect ratio (width / height) a key asks for in this document, or null for free. */
export function aspectValue(doc: EditorDoc, key: AspectKey): number | null {
  const value = ASPECTS[key];
  if (value === null) return null;
  if (value === "original") {
    const size = workingSize(doc);
    return size.width / size.height;
  }
  // Follow the image's orientation: 4:3 on a portrait photo means 3:4.
  const size = workingSize(doc);
  return size.height > size.width && value !== 1 ? 1 / value : value;
}

/** The largest centred crop of `aspect` inside the working image. */
export function cropForAspect(doc: EditorDoc, aspect: number | null): Rect {
  const size = workingSize(doc);
  if (aspect === null) {
    return { x: 0, y: 0, width: size.width, height: size.height };
  }
  let width = size.width;
  let height = width / aspect;
  if (height > size.height) {
    height = size.height;
    width = height * aspect;
  }
  return { x: (size.width - width) / 2, y: (size.height - height) / 2, width, height };
}

/**
 * Drags one crop handle by `delta` from `start`, kept inside the image, at least `MIN_CROP` pixels, and at `aspect`
 * (width / height) when one is set.
 */
export function dragCrop(start: Rect, handle: CropHandle, delta: Point, bounds: Size, aspect: number | null): Rect {
  if (handle === "move") {
    return {
      ...start,
      x: clamp(start.x + delta.x, 0, bounds.width - start.width),
      y: clamp(start.y + delta.y, 0, bounds.height - start.height),
    };
  }
  let left = start.x;
  let top = start.y;
  let right = start.x + start.width;
  let bottom = start.y + start.height;
  if (handle.includes("w")) left = clamp(left + delta.x, 0, right - MIN_CROP);
  if (handle.includes("e")) right = clamp(right + delta.x, left + MIN_CROP, bounds.width);
  if (handle.includes("n")) top = clamp(top + delta.y, 0, bottom - MIN_CROP);
  if (handle.includes("s")) bottom = clamp(bottom + delta.y, top + MIN_CROP, bounds.height);
  if (aspect === null) {
    return { x: left, y: top, width: right - left, height: bottom - top };
  }
  // Keep the ratio: the dragged side decides, the other follows from the opposite edge or corner.
  const horizontal = handle.includes("e") || handle.includes("w");
  const vertical = handle.includes("n") || handle.includes("s");
  let width = right - left;
  let height = bottom - top;
  if (horizontal && (!vertical || width / aspect >= height)) {
    height = width / aspect;
  } else {
    width = height * aspect;
  }
  const anchorX = handle.includes("w")
    ? start.x + start.width
    : handle.includes("e")
      ? start.x
      : start.x + start.width / 2;
  const anchorY = handle.includes("n")
    ? start.y + start.height
    : handle.includes("s")
      ? start.y
      : start.y + start.height / 2;
  const maxWidth = handle.includes("w")
    ? anchorX
    : handle.includes("e")
      ? bounds.width - anchorX
      : 2 * Math.min(anchorX, bounds.width - anchorX);
  const maxHeight = handle.includes("n")
    ? anchorY
    : handle.includes("s")
      ? bounds.height - anchorY
      : 2 * Math.min(anchorY, bounds.height - anchorY);
  const scale = Math.min(1, maxWidth / width, maxHeight / height);
  width *= scale;
  height *= scale;
  const x = handle.includes("w") ? anchorX - width : handle.includes("e") ? anchorX : anchorX - width / 2;
  const y = handle.includes("n") ? anchorY - height : handle.includes("s") ? anchorY : anchorY - height / 2;
  return { x, y, width, height };
}

// Layers --------------------------------------------------------------------------------------------------------------

/** Stroke width in working pixels, so a thick arrow looks the same on a phone photo and a screenshot. */
export function strokeWidth(size: StrokeSize, image: Size): number {
  const factor = [0.004, 0.007, 0.012][size];
  return Math.max(2, Math.round(Math.max(image.width, image.height) * factor));
}

export function fontSize(size: StrokeSize, image: Size): number {
  const factor = [0.028, 0.042, 0.064][size];
  return Math.max(12, Math.round(Math.max(image.width, image.height) * factor));
}

export function markerRadius(size: StrokeSize, image: Size): number {
  return Math.round(fontSize(size, image) * 0.62);
}

export function nextMarkerNumber(layers: Layer[]): number {
  return layers.reduce((max, layer) => (layer.kind === "marker" ? Math.max(max, layer.number) : max), 0) + 1;
}

export function moveLayer(layer: Layer, delta: Point): Layer {
  return mapLayer(layer, (point) => ({ x: point.x + delta.x, y: point.y + delta.y }));
}

/** Two-point layers can have either end dragged. */
export function hasEnds(layer: Layer): layer is SegmentLayer | BoxLayer | RedactLayer {
  return (
    layer.kind === "arrow" ||
    layer.kind === "line" ||
    layer.kind === "rect" ||
    layer.kind === "ellipse" ||
    layer.kind === "redact"
  );
}

/** Too small to keep (a click with a drawing tool, not a drag). */
export function isDegenerate(layer: Layer): boolean {
  if (hasEnds(layer)) {
    return Math.hypot(layer.to.x - layer.from.x, layer.to.y - layer.from.y) < 4;
  }
  if (layer.kind === "pen" || layer.kind === "highlighter") {
    return layer.points.length < 2;
  }
  if (layer.kind === "text") {
    return layer.text.trim() === "";
  }
  return false;
}

/** A rough box around a text layer; the renderer measures the real one. */
export function textBox(layer: TextLayer, image: Size, measure?: (text: string, size: number) => number): Rect {
  const size = fontSize(layer.size, image);
  const lines = layer.text.split("\n");
  const width = Math.max(...lines.map((line) => (measure ? measure(line, size) : line.length * size * 0.56)));
  const padding = size * 0.35;
  return {
    x: layer.at.x - padding,
    y: layer.at.y - padding,
    width: width + padding * 2,
    height: lines.length * size * 1.2 + padding * 2,
  };
}

function distanceToSegment(point: Point, a: Point, b: Point): number {
  const dx = b.x - a.x;
  const dy = b.y - a.y;
  const lengthSquared = dx * dx + dy * dy;
  const t = lengthSquared === 0 ? 0 : clamp(((point.x - a.x) * dx + (point.y - a.y) * dy) / lengthSquared, 0, 1);
  return Math.hypot(point.x - (a.x + t * dx), point.y - (a.y + t * dy));
}

function inside(point: Point, rect: Rect, slack = 0): boolean {
  return (
    point.x >= rect.x - slack &&
    point.x <= rect.x + rect.width + slack &&
    point.y >= rect.y - slack &&
    point.y <= rect.y + rect.height + slack
  );
}

/** Whether `point` touches the layer, with `slack` working pixels of tolerance. */
export function hitsLayer(layer: Layer, point: Point, image: Size, slack: number): boolean {
  const reach = strokeWidth(layer.size, image) / 2 + slack;
  switch (layer.kind) {
    case "arrow":
    case "line":
      return distanceToSegment(point, layer.from, layer.to) <= reach;
    case "rect":
    case "redact": {
      const rect = rectFrom(layer.from, layer.to);
      if (layer.kind === "redact" || layer.filled) return inside(point, rect, slack);
      return (
        inside(point, rect, reach) &&
        !inside(point, {
          x: rect.x + reach,
          y: rect.y + reach,
          width: rect.width - 2 * reach,
          height: rect.height - 2 * reach,
        })
      );
    }
    case "ellipse": {
      const rect = rectFrom(layer.from, layer.to);
      const rx = Math.max(rect.width / 2, 1);
      const ry = Math.max(rect.height / 2, 1);
      const nx = (point.x - (rect.x + rx)) / rx;
      const ny = (point.y - (rect.y + ry)) / ry;
      const radial = Math.hypot(nx, ny);
      if (layer.filled) return radial <= 1 + reach / Math.min(rx, ry);
      return Math.abs(radial - 1) * Math.min(rx, ry) <= reach;
    }
    case "pen":
    case "highlighter": {
      const width = layer.kind === "highlighter" ? reach * 3 : reach;
      for (let index = 1; index < layer.points.length; index += 1) {
        if (distanceToSegment(point, layer.points[index - 1], layer.points[index]) <= width) return true;
      }
      return false;
    }
    case "text":
      return inside(point, textBox(layer, image), slack);
    case "marker":
      return Math.hypot(point.x - layer.at.x, point.y - layer.at.y) <= markerRadius(layer.size, image) + slack;
  }
}

/** The topmost layer under `point`, or null. */
export function layerAt(layers: Layer[], point: Point, image: Size, slack: number): Layer | null {
  for (let index = layers.length - 1; index >= 0; index -= 1) {
    if (hitsLayer(layers[index], point, image, slack)) return layers[index];
  }
  return null;
}

export function replaceLayer(doc: EditorDoc, layer: Layer): EditorDoc {
  return { ...doc, layers: doc.layers.map((existing) => (existing.id === layer.id ? layer : existing)) };
}

export function removeLayer(doc: EditorDoc, id: string): EditorDoc {
  return { ...doc, layers: doc.layers.filter((layer) => layer.id !== id) };
}

export function addLayer(doc: EditorDoc, layer: Layer): EditorDoc {
  return { ...doc, layers: [...doc.layers, layer] };
}

// History -------------------------------------------------------------------------------------------------------------

export type History = { past: EditorDoc[]; present: EditorDoc; future: EditorDoc[] };

const HISTORY_LIMIT = 100;

export function startHistory(doc: EditorDoc): History {
  return { past: [], present: doc, future: [] };
}

/** Records `next` as a step; the same document is not a step. */
export function commit(history: History, next: EditorDoc): History {
  if (next === history.present) return history;
  return { past: [...history.past, history.present].slice(-HISTORY_LIMIT), present: next, future: [] };
}

export function undo(history: History): History {
  const previous = history.past.at(-1);
  if (!previous) return history;
  return { past: history.past.slice(0, -1), present: previous, future: [history.present, ...history.future] };
}

export function redo(history: History): History {
  const [next, ...rest] = history.future;
  if (!next) return history;
  return { past: [...history.past, history.present], present: next, future: rest };
}

// Saving --------------------------------------------------------------------------------------------------------------

/** PNG stays PNG (screenshots keep sharp text); everything else is saved as JPEG. */
export function outputType(sourceMime: string): "image/png" | "image/jpeg" {
  return sourceMime === "image/png" ? "image/png" : "image/jpeg";
}

/** `IMG_0042.HEIC` → `IMG_0042 (editada).jpg`. */
export function editedFilename(filename: string, suffix: string, type: "image/png" | "image/jpeg"): string {
  const dot = filename.lastIndexOf(".");
  const stem = (dot > 0 ? filename.slice(0, dot) : filename).trim() || "foto";
  return `${stem} (${suffix}).${type === "image/png" ? "png" : "jpg"}`;
}
