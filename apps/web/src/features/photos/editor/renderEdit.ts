import type { EditorDoc, Layer, Point, Rect, Size } from "./editorModel";
import { fontSize, markerRadius, rectFrom, strokeWidth, workingSize } from "./editorModel";

export const EDITOR_FONT = '600 {size}px "Geist Variable", ui-sans-serif, system-ui, sans-serif';

export function editorFont(size: number): string {
  return EDITOR_FONT.replace("{size}", String(size));
}

type Canvas2D = CanvasRenderingContext2D | OffscreenCanvasRenderingContext2D;

/** Dark ink on light colours, white on dark ones. */
export function contrastColor(hex: string): string {
  const value = Number.parseInt(hex.replace("#", ""), 16);
  const [r, g, b] = [(value >> 16) & 255, (value >> 8) & 255, value & 255].map((channel) => {
    const c = channel / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.45 ? "#1c1917" : "#ffffff";
}

/** Sets `ctx`'s transform so the source, drawn at the origin, lands turned and mirrored as the working image. */
function applyOrientation(ctx: Canvas2D, doc: EditorDoc) {
  const { width, height } = workingSize(doc);
  if (doc.flipped) {
    ctx.translate(width, 0);
    ctx.scale(-1, 1);
  }
  switch (doc.turns) {
    case 1:
      ctx.translate(width, 0);
      ctx.rotate(Math.PI / 2);
      break;
    case 2:
      ctx.translate(width, height);
      ctx.rotate(Math.PI);
      break;
    case 3:
      ctx.translate(0, height);
      ctx.rotate(-Math.PI / 2);
      break;
  }
}

function makeCanvas(size: Size): HTMLCanvasElement | OffscreenCanvas {
  if (typeof OffscreenCanvas !== "undefined") {
    return new OffscreenCanvas(Math.max(1, Math.round(size.width)), Math.max(1, Math.round(size.height)));
  }
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(size.width));
  canvas.height = Math.max(1, Math.round(size.height));
  return canvas;
}

/** The source turned and mirrored into a canvas of the working size (the base that redactions sample). */
export function workingImage(source: CanvasImageSource, doc: EditorDoc): HTMLCanvasElement | OffscreenCanvas {
  const canvas = makeCanvas(workingSize(doc));
  const ctx = canvas.getContext("2d") as Canvas2D | null;
  if (ctx) {
    applyOrientation(ctx, doc);
    ctx.drawImage(source, 0, 0, doc.source.width, doc.source.height);
  }
  return canvas;
}

function drawArrowHead(ctx: Canvas2D, from: Point, to: Point, width: number) {
  const angle = Math.atan2(to.y - from.y, to.x - from.x);
  const length = Math.min(width * 4.2, Math.hypot(to.x - from.x, to.y - from.y) * 0.6);
  const spread = Math.PI / 7;
  ctx.beginPath();
  ctx.moveTo(to.x, to.y);
  ctx.lineTo(to.x - length * Math.cos(angle - spread), to.y - length * Math.sin(angle - spread));
  ctx.lineTo(to.x - length * Math.cos(angle + spread), to.y - length * Math.sin(angle + spread));
  ctx.closePath();
  ctx.fill();
}

function drawPath(ctx: Canvas2D, points: Point[]) {
  ctx.beginPath();
  ctx.moveTo(points[0].x, points[0].y);
  // Midpoint quadratic smoothing: a freehand stroke without the jitter of raw pointer samples.
  for (let index = 1; index < points.length - 1; index += 1) {
    const mid = { x: (points[index].x + points[index + 1].x) / 2, y: (points[index].y + points[index + 1].y) / 2 };
    ctx.quadraticCurveTo(points[index].x, points[index].y, mid.x, mid.y);
  }
  const last = points.at(-1) as Point;
  ctx.lineTo(last.x, last.y);
  ctx.stroke();
}

/** Pixelation block: about 1/40 of the longer side of the image, at least 8 px. */
export function pixelBlock(image: Size): number {
  return Math.max(8, Math.round(Math.max(image.width, image.height) / 40));
}

function drawRedaction(ctx: Canvas2D, layer: Extract<Layer, { kind: "redact" }>, base: CanvasImageSource, image: Size) {
  const rect = rectFrom(layer.from, layer.to);
  if (rect.width < 1 || rect.height < 1) return;
  if (layer.style === "solid") {
    ctx.fillStyle = "#111111";
    ctx.fillRect(rect.x, rect.y, rect.width, rect.height);
    return;
  }
  const block = pixelBlock(image);
  const small = makeCanvas({ width: Math.ceil(rect.width / block), height: Math.ceil(rect.height / block) });
  const smallCtx = small.getContext("2d") as Canvas2D | null;
  if (!smallCtx) return;
  smallCtx.imageSmoothingEnabled = true;
  smallCtx.drawImage(base, rect.x, rect.y, rect.width, rect.height, 0, 0, small.width, small.height);
  ctx.save();
  ctx.imageSmoothingEnabled = false;
  ctx.drawImage(small, 0, 0, small.width, small.height, rect.x, rect.y, small.width * block, small.height * block);
  ctx.restore();
}

/** Draws one layer in working-image pixels. */
export function drawLayer(ctx: Canvas2D, layer: Layer, base: CanvasImageSource, image: Size) {
  const width = strokeWidth(layer.size, image);
  ctx.save();
  ctx.lineCap = "round";
  ctx.lineJoin = "round";
  ctx.strokeStyle = layer.color;
  ctx.fillStyle = layer.color;
  ctx.lineWidth = width;
  switch (layer.kind) {
    case "arrow": {
      const angle = Math.atan2(layer.to.y - layer.from.y, layer.to.x - layer.from.x);
      const inset = Math.min(width * 2.5, Math.hypot(layer.to.x - layer.from.x, layer.to.y - layer.from.y) * 0.4);
      ctx.beginPath();
      ctx.moveTo(layer.from.x, layer.from.y);
      ctx.lineTo(layer.to.x - inset * Math.cos(angle), layer.to.y - inset * Math.sin(angle));
      ctx.stroke();
      drawArrowHead(ctx, layer.from, layer.to, width);
      break;
    }
    case "line":
      ctx.beginPath();
      ctx.moveTo(layer.from.x, layer.from.y);
      ctx.lineTo(layer.to.x, layer.to.y);
      ctx.stroke();
      break;
    case "rect": {
      const rect = rectFrom(layer.from, layer.to);
      ctx.beginPath();
      ctx.roundRect(rect.x, rect.y, rect.width, rect.height, width * 1.5);
      if (layer.filled) ctx.fill();
      else ctx.stroke();
      break;
    }
    case "ellipse": {
      const rect = rectFrom(layer.from, layer.to);
      ctx.beginPath();
      ctx.ellipse(
        rect.x + rect.width / 2,
        rect.y + rect.height / 2,
        rect.width / 2,
        rect.height / 2,
        0,
        0,
        Math.PI * 2,
      );
      if (layer.filled) ctx.fill();
      else ctx.stroke();
      break;
    }
    case "pen":
      if (layer.points.length > 1) drawPath(ctx, layer.points);
      break;
    case "highlighter":
      if (layer.points.length > 1) {
        ctx.globalAlpha = 0.38;
        ctx.lineCap = "butt";
        ctx.lineWidth = width * 3.5;
        drawPath(ctx, layer.points);
      }
      break;
    case "text": {
      const size = fontSize(layer.size, image);
      ctx.font = editorFont(size);
      ctx.textBaseline = "top";
      ctx.lineWidth = Math.max(2, size * 0.16);
      ctx.strokeStyle = contrastColor(layer.color);
      layer.text.split("\n").forEach((line, index) => {
        const y = layer.at.y + index * size * 1.2;
        ctx.strokeText(line, layer.at.x, y);
        ctx.fillText(line, layer.at.x, y);
      });
      break;
    }
    case "marker": {
      const radius = markerRadius(layer.size, image);
      ctx.beginPath();
      ctx.arc(layer.at.x, layer.at.y, radius, 0, Math.PI * 2);
      ctx.fill();
      ctx.lineWidth = Math.max(2, radius * 0.14);
      ctx.strokeStyle = "#ffffff";
      ctx.stroke();
      ctx.fillStyle = contrastColor(layer.color);
      ctx.font = editorFont(Math.round(radius * 1.15));
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(String(layer.number), layer.at.x, layer.at.y + radius * 0.06);
      break;
    }
    case "redact":
      drawRedaction(ctx, layer, base, image);
      break;
  }
  ctx.restore();
}

/** The working image and every layer, in working-image pixels (the caller sets any view transform first). */
export function drawDoc(ctx: Canvas2D, base: CanvasImageSource, doc: EditorDoc, layers: Layer[] = doc.layers) {
  const image = workingSize(doc);
  ctx.drawImage(base, 0, 0, image.width, image.height);
  for (const layer of layers) {
    drawLayer(ctx, layer, base, image);
  }
}

/** The saved image: the crop of the working image with the layers burned in. */
export async function exportDoc(
  source: CanvasImageSource,
  doc: EditorDoc,
  type: "image/png" | "image/jpeg",
): Promise<Blob> {
  const base = workingImage(source, doc);
  const crop: Rect = {
    x: Math.round(doc.crop.x),
    y: Math.round(doc.crop.y),
    width: Math.max(1, Math.round(doc.crop.width)),
    height: Math.max(1, Math.round(doc.crop.height)),
  };
  const canvas = makeCanvas(crop);
  const ctx = canvas.getContext("2d") as Canvas2D | null;
  if (!ctx) throw new Error("Canvas 2D is not available");
  if (type === "image/jpeg") {
    ctx.fillStyle = "#ffffff";
    ctx.fillRect(0, 0, crop.width, crop.height);
  }
  ctx.translate(-crop.x, -crop.y);
  drawDoc(ctx, base, doc);
  if ("convertToBlob" in canvas) {
    return canvas.convertToBlob({ type, quality: 0.92 });
  }
  return new Promise((resolve, reject) => {
    canvas.toBlob((blob) => (blob ? resolve(blob) : reject(new Error("Export failed"))), type, 0.92);
  });
}
