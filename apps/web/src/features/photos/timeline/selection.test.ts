import { describe, expect, it } from "vitest";

import {
  bulkTarget,
  clickSelect,
  dayCheckState,
  emptySelection,
  isSelected,
  selectAll,
  selectRange,
  selectionCount,
  setDay,
  toggleId,
} from "./selection";

const ids = ["a", "b", "c", "d", "e", "f"];
const selected = (state: ReturnType<typeof toggleId>) => ids.filter((id) => isSelected(state, id));

describe("selection", () => {
  it("opens on a plain click when nothing is selected", () => {
    expect(clickSelect(emptySelection, "a", {}, ids)).toBeNull();
  });

  it("toggles with Ctrl and then with plain clicks while selecting", () => {
    const first = clickSelect(emptySelection, "b", { ctrl: true }, ids)!;
    expect(selected(first)).toEqual(["b"]);
    const second = clickSelect(first, "d", {}, ids)!;
    expect(selected(second)).toEqual(["b", "d"]);
    const third = clickSelect(second, "b", {}, ids)!;
    expect(selected(third)).toEqual(["d"]);
  });

  it("selects an inclusive range from the anchor with Shift, in either direction", () => {
    const anchored = toggleId(emptySelection, "e", ids);
    expect(selected(selectRange(anchored, "b", ids))).toEqual(["b", "c", "d", "e"]);
    const forward = clickSelect(toggleId(emptySelection, "b", ids), "d", { shift: true }, ids)!;
    expect(selected(forward)).toEqual(["b", "c", "d"]);
    expect(forward.anchor).toBe("b");
  });

  it("adds a Shift range to an existing selection", () => {
    let state = toggleId(emptySelection, "a", ids);
    state = toggleId(state, "d", ids);
    state = selectRange(state, "f", ids);
    expect(selected(state)).toEqual(["a", "d", "e", "f"]);
  });

  it("treats Shift without an anchor as a single selection", () => {
    expect(selected(selectRange(emptySelection, "c", ids))).toEqual(["c"]);
  });

  it("selects and clears a whole day and reports partial days", () => {
    const day = ["b", "c", "d"];
    let state = setDay(emptySelection, day, true, ids);
    expect(dayCheckState(state, day)).toBe("all");
    state = toggleId(state, "c", ids);
    expect(dayCheckState(state, day)).toBe("some");
    state = setDay(state, day, false, ids);
    expect(dayCheckState(state, day)).toBe("none");
  });

  it("uses the server token for select all and leaves it when edited", () => {
    const all = selectAll(emptySelection, { count: 30000, selection_id: "sel_1" });
    expect(selectionCount(all)).toBe(30000);
    expect(bulkTarget(all)).toEqual({ asset_ids: [], selection_id: "sel_1" });

    const edited = toggleId(all, "a", ids);
    expect(edited.all).toBeNull();
    expect(selected(edited)).toEqual(["b", "c", "d", "e", "f"]);
    expect(bulkTarget(edited)).toEqual({ asset_ids: ["b", "c", "d", "e", "f"], selection_id: null });
  });
});
