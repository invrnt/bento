import { describe, expect, it } from "vitest";

import type { DriveDragItem } from "../../features/drive/dragMove";
import { movableItems } from "../../features/drive/dragMove";

const items: DriveDragItem[] = [
  { id: "a", kind: "folder", name: "A", parentId: null },
  { id: "file", kind: "asset", name: "f.pdf", parentId: "a" },
  { id: "found", kind: "asset", name: "s.pdf" },
];

describe("movableItems", () => {
  it("drops items already in the target and folders moved into their own subtree", () => {
    expect(movableItems(items, null, []).map((item) => item.id)).toEqual(["file", "found"]);
    expect(movableItems(items, "a", ["a"]).map((item) => item.id)).toEqual(["found"]);
    expect(movableItems(items, "child", ["a", "child"]).map((item) => item.id)).toEqual(["file", "found"]);
    expect(movableItems(items, "b", ["b"]).map((item) => item.id)).toEqual(["a", "file", "found"]);
  });
});
