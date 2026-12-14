import { describe, expect, it } from "vitest";

import { checkRange } from "./checkRange";

const keys = ["a", "b", "c", "d", "e", "f"];

describe("checkRange", () => {
  it("checks every key from the anchor to the clicked one and keeps the rest", () => {
    expect([...checkRange(new Set(["a", "f"]), keys, 1, 4)].sort()).toEqual(["a", "b", "c", "d", "e", "f"]);
    expect([...checkRange(new Set(["b"]), keys, 1, 3)].sort()).toEqual(["b", "c", "d"]);
  });

  it("works upwards from the anchor", () => {
    expect([...checkRange(new Set(["e"]), keys, 4, 1)].sort()).toEqual(["b", "c", "d", "e"]);
  });

  it("clears the range when the clicked box was checked", () => {
    expect([...checkRange(new Set(keys), keys, 1, 3)].sort()).toEqual(["a", "e", "f"]);
  });
});
