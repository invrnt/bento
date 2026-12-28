import { describe, expect, it } from "vitest";

import type { EditorDoc, Layer, SegmentLayer } from "./editorModel";
import {
  addLayer,
  aspectValue,
  commit,
  cropForAspect,
  dragCrop,
  editedFilename,
  flipDoc,
  hitsLayer,
  isDegenerate,
  isEdited,
  layerAt,
  newDoc,
  nextMarkerNumber,
  outputType,
  redo,
  rotateDoc,
  startHistory,
  undo,
  workingSize,
} from "./editorModel";

const arrow: Layer = {
  color: "#e5484d",
  from: { x: 10, y: 20 },
  id: "a",
  kind: "arrow",
  size: 1,
  to: { x: 110, y: 70 },
};

function landscape(): EditorDoc {
  return addLayer(newDoc({ height: 300, width: 400 }), arrow);
}

describe("editor document", () => {
  it("starts uncropped and unedited, already turned like the viewer shows it", () => {
    const doc = newDoc({ height: 300, width: 400 }, 1);
    expect(workingSize(doc)).toEqual({ height: 400, width: 300 });
    expect(doc.crop).toEqual({ height: 400, width: 300, x: 0, y: 0 });
    expect(isEdited(doc, 1)).toBe(false);
    expect(isEdited(doc, 0)).toBe(true);
  });

  it("turns layers and the crop with the image, and four turns change nothing", () => {
    const turned = rotateDoc(landscape(), 1);
    expect(workingSize(turned)).toEqual({ height: 400, width: 300 });
    const layer = turned.layers[0] as SegmentLayer;
    // (x, y) -> (height - y, x) on a 400 x 300 image.
    expect(layer.from).toEqual({ x: 280, y: 10 });
    expect(layer.to).toEqual({ x: 230, y: 110 });

    let doc = landscape();
    for (let turn = 0; turn < 4; turn += 1) doc = rotateDoc(doc, 1);
    expect(doc).toEqual(landscape());
    expect(rotateDoc(rotateDoc(landscape(), 1), -1)).toEqual(landscape());
  });

  it("mirrors layers, and mirroring twice changes nothing", () => {
    const flipped = flipDoc(landscape());
    expect((flipped.layers[0] as SegmentLayer).from).toEqual({ x: 390, y: 20 });
    expect(flipped.flipped).toBe(true);
    expect(flipDoc(flipped)).toEqual(landscape());
  });

  it("keeps the source orientation consistent when a mirrored image is turned", () => {
    // Mirrored then turned clockwise is the source turned counter-clockwise, then mirrored.
    const doc = rotateDoc(flipDoc(newDoc({ height: 300, width: 400 })), 1);
    expect(doc.turns).toBe(3);
    expect(doc.flipped).toBe(true);
  });
});

describe("crop", () => {
  const bounds = { height: 300, width: 400 };

  it("fits the largest centred crop of a ratio, following the photo's orientation", () => {
    const doc = newDoc(bounds);
    expect(cropForAspect(doc, 1)).toEqual({ height: 300, width: 300, x: 50, y: 0 });
    expect(aspectValue(doc, "4:3")).toBeCloseTo(4 / 3);
    expect(aspectValue(newDoc({ height: 400, width: 300 }), "4:3")).toBeCloseTo(3 / 4);
    expect(aspectValue(doc, "free")).toBeNull();
  });

  it("stays inside the image and above the minimum size", () => {
    const start = { height: 300, width: 400, x: 0, y: 0 };
    expect(dragCrop(start, "nw", { x: 500, y: 500 }, bounds, null)).toEqual({ height: 16, width: 16, x: 384, y: 284 });
    expect(dragCrop(start, "e", { x: 100, y: 0 }, bounds, null).width).toBe(400);
    const moved = dragCrop({ height: 100, width: 100, x: 0, y: 0 }, "move", { x: 1000, y: -50 }, bounds, null);
    expect(moved).toEqual({ height: 100, width: 100, x: 300, y: 0 });
  });

  it("keeps a fixed ratio while a corner is dragged", () => {
    const start = { height: 300, width: 300, x: 50, y: 0 };
    const next = dragCrop(start, "se", { x: -100, y: -40 }, bounds, 1);
    expect(next.width).toBeCloseTo(next.height);
    expect(next.x).toBe(50);
    expect(next.y).toBe(0);
  });
});

describe("layers", () => {
  const image = { height: 300, width: 400 };

  it("finds the topmost layer under the pointer", () => {
    const box: Layer = {
      color: "#fff",
      filled: true,
      from: { x: 0, y: 0 },
      id: "b",
      kind: "rect",
      size: 0,
      to: { x: 400, y: 300 },
    };
    const layers = [box, arrow];
    expect(layerAt(layers, { x: 60, y: 45 }, image, 2)?.id).toBe("a");
    expect(layerAt(layers, { x: 300, y: 250 }, image, 2)?.id).toBe("b");
    expect(hitsLayer(arrow, { x: 300, y: 250 }, image, 2)).toBe(false);
  });

  it("drops a click without a drag and numbers markers in order", () => {
    expect(isDegenerate({ ...arrow, to: { x: 11, y: 21 } })).toBe(true);
    expect(isDegenerate(arrow)).toBe(false);
    const marker: Layer = { at: { x: 0, y: 0 }, color: "#fff", id: "m", kind: "marker", number: 4, size: 1 };
    expect(nextMarkerNumber([arrow, marker])).toBe(5);
  });
});

describe("history", () => {
  it("undoes and redoes, and a new step clears what was undone", () => {
    const first = newDoc({ height: 10, width: 10 });
    const second = addLayer(first, arrow);
    let history = commit(startHistory(first), second);
    history = undo(history);
    expect(history.present).toBe(first);
    history = redo(history);
    expect(history.present).toBe(second);
    history = commit(undo(history), flipDoc(first));
    expect(history.future).toEqual([]);
    expect(commit(history, history.present)).toBe(history);
  });
});

describe("saving", () => {
  it("keeps PNG for PNG and writes JPEG for the rest, with a readable name", () => {
    expect(outputType("image/png")).toBe("image/png");
    expect(outputType("image/heic")).toBe("image/jpeg");
    expect(editedFilename("IMG_0042.HEIC", "editada", "image/jpeg")).toBe("IMG_0042 (editada).jpg");
    expect(editedFilename("captura", "edited", "image/png")).toBe("captura (edited).png");
  });
});
