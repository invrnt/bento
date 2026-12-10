import { describe, expect, it } from "vitest";

import {
  bufferedEndAt,
  bufferedFraction,
  clamp,
  defaultAudio,
  formatClock,
  parseStoredAudio,
  playbackRates,
  resolveDuration,
  segmentFractions,
  shortcutAction,
  type TimeRangesLike,
  toSegments,
} from "./videoPlayerModel";

function ranges(...spans: Array<[number, number]>): TimeRangesLike {
  return {
    end: (index) => spans[index][1],
    length: spans.length,
    start: (index) => spans[index][0],
  };
}

describe("formatClock", () => {
  it.each([
    [0, "0:00"],
    [9.9, "0:09"],
    [12, "0:12"],
    [29.5, "0:29"],
    [61, "1:01"],
    [600, "10:00"],
    [3600, "1:00:00"],
    [3725, "1:02:05"],
  ])("%s s reads %s", (seconds, expected) => {
    expect(formatClock(seconds)).toBe(expected);
  });

  it("reads 0:00 for unknown or invalid values", () => {
    expect(formatClock(null)).toBe("0:00");
    expect(formatClock(undefined)).toBe("0:00");
    expect(formatClock(Number.NaN)).toBe("0:00");
    expect(formatClock(Number.POSITIVE_INFINITY)).toBe("0:00");
    expect(formatClock(-4)).toBe("0:00");
  });
});

describe("clamp", () => {
  it("bounds values and maps NaN to the minimum", () => {
    expect(clamp(5, 0, 3)).toBe(3);
    expect(clamp(-1, 0, 3)).toBe(0);
    expect(clamp(2, 0, 3)).toBe(2);
    expect(clamp(Number.NaN, 0, 3)).toBe(0);
  });
});

describe("resolveDuration", () => {
  it("prefers the media duration, then the catalogue duration", () => {
    expect(resolveDuration(29.5, 31_000)).toBe(29.5);
    expect(resolveDuration(Number.NaN, 31_000)).toBe(31);
    expect(resolveDuration(Number.POSITIVE_INFINITY, 31_000)).toBe(31);
    expect(resolveDuration(0, null)).toBe(0);
    expect(resolveDuration(undefined, undefined)).toBe(0);
  });
});

describe("buffered ranges", () => {
  const segments = toSegments(ranges([0, 4], [10, 18], [20, 20]));

  it("drops empty ranges", () => {
    expect(segments).toEqual([
      { end: 4, start: 0 },
      { end: 18, start: 10 },
    ]);
    expect(toSegments(null)).toEqual([]);
  });

  it("finds the end of the span holding the playhead", () => {
    expect(bufferedEndAt(segments, 2)).toBe(4);
    expect(bufferedEndAt(segments, 12)).toBe(18);
    expect(bufferedEndAt(segments, 4.1)).toBe(4.1);
    expect(bufferedEndAt(segments, 7)).toBe(7);
    expect(bufferedEndAt([], 3)).toBe(3);
  });

  it("reports the loaded share ahead of the playhead", () => {
    expect(bufferedFraction(segments, 12, 20)).toBeCloseTo(0.9);
    expect(bufferedFraction(segments, 7, 20)).toBeCloseTo(0.35);
    expect(bufferedFraction(segments, 2, 0)).toBe(0);
    expect(bufferedFraction(toSegments(ranges([0, 40])), 1, 20)).toBe(1);
  });

  it("maps segments to track fractions", () => {
    expect(segmentFractions(segments, 20)).toEqual([
      { end: 0.2, start: 0 },
      { end: 0.9, start: 0.5 },
    ]);
    expect(segmentFractions(segments, 0)).toEqual([]);
  });
});

describe("shortcutAction", () => {
  it.each([
    [" ", "toggle"],
    ["k", "toggle"],
    ["K", "toggle"],
    ["m", "mute"],
    ["f", "fullscreen"],
    ["j", "back"],
    ["l", "forward"],
  ])("%j maps to %s", (key, action) => {
    expect(shortcutAction(key)).toBe(action);
  });

  it("leaves the host's keys alone", () => {
    for (const key of ["ArrowLeft", "ArrowRight", "Escape", "i", "Enter", "Tab"]) {
      expect(shortcutAction(key)).toBeNull();
    }
  });
});

describe("parseStoredAudio", () => {
  it("reads valid values and clamps the volume", () => {
    expect(parseStoredAudio('{"muted":true,"volume":0.4}')).toEqual({ muted: true, volume: 0.4 });
    expect(parseStoredAudio('{"muted":false,"volume":7}')).toEqual({ muted: false, volume: 1 });
  });

  it("falls back to the defaults on missing or malformed data", () => {
    expect(parseStoredAudio(null)).toEqual(defaultAudio);
    expect(parseStoredAudio("not json")).toEqual(defaultAudio);
    expect(parseStoredAudio("42")).toEqual(defaultAudio);
    expect(parseStoredAudio('{"muted":"yes","volume":"loud"}')).toEqual(defaultAudio);
  });
});

it("offers the speed list in ascending order with normal speed", () => {
  expect(playbackRates).toContain(1);
  expect([...playbackRates]).toEqual([...playbackRates].sort((a, b) => a - b));
});
