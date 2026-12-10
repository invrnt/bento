import { describe, expect, it } from "vitest";
import { fitBox, normalizeRotation } from "./fitBox";

const stage = { height: 800, width: 1200 };

describe("fitBox", () => {
  it("fits a large landscape photo to the stage width", () => {
    expect(fitBox({ media: { height: 3000, width: 4000 }, stage })).toEqual({ height: 800, width: 1067 });
    expect(fitBox({ media: { height: 1000, width: 4000 }, stage })).toEqual({ height: 300, width: 1200 });
  });

  it("fits a portrait photo to the stage height", () => {
    expect(fitBox({ media: { height: 4000, width: 3000 }, stage })).toEqual({ height: 800, width: 600 });
  });

  it("never upscales media past its pixel size", () => {
    expect(fitBox({ media: { height: 300, width: 400 }, stage })).toEqual({ height: 300, width: 400 });
  });

  it("swaps the footprint for a quarter-turn rotation", () => {
    // 4000x3000 turned 90°: on screen it is portrait, 600x800; the element box stays landscape.
    expect(fitBox({ media: { height: 3000, width: 4000 }, rotation: 90, stage })).toEqual({ height: 600, width: 800 });
    expect(fitBox({ media: { height: 3000, width: 4000 }, rotation: -90, stage })).toEqual({
      height: 600,
      width: 800,
    });
    expect(fitBox({ media: { height: 3000, width: 4000 }, rotation: 180, stage })).toEqual({
      height: 800,
      width: 1067,
    });
  });

  it("caps a small rotated photo at its own size", () => {
    expect(fitBox({ media: { height: 300, width: 400 }, rotation: 270, stage })).toEqual({ height: 300, width: 400 });
  });

  it("uses the loaded image's aspect when the size is unknown, filling the stage", () => {
    expect(fitBox({ media: { height: null, width: null }, naturalAspect: 1, stage })).toEqual({
      height: 800,
      width: 800,
    });
  });

  it("falls back to a 3:2 box before anything loads", () => {
    expect(fitBox({ media: null, stage })).toEqual({ height: 800, width: 1200 });
    expect(fitBox({ media: { height: 0, width: 1920 }, stage: { height: 1000, width: 600 } })).toEqual({
      height: 400,
      width: 600,
    });
    expect(fitBox({ fallbackAspect: 16 / 9, media: undefined, stage })).toEqual({ height: 675, width: 1200 });
  });

  it("stays at least one pixel for an empty stage", () => {
    expect(fitBox({ media: { height: 3000, width: 4000 }, stage: { height: 0, width: 0 } })).toEqual({
      height: 1,
      width: 1,
    });
  });
});

describe("normalizeRotation", () => {
  it("maps any angle to 0..359", () => {
    expect(normalizeRotation(null)).toBe(0);
    expect(normalizeRotation(450)).toBe(90);
    expect(normalizeRotation(-90)).toBe(270);
  });
});
