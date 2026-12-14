import { describe, expect, it, vi } from "vitest";

import { addSample, formatPace, measurePace, PACE_WINDOW_MS } from "../../features/settings/smart-search/transferPace";

// The dictionary picks the locale at import time and jsdom reports en-US: pin Spanish first.
vi.hoisted(() => Object.defineProperty(navigator, "language", { configurable: true, value: "es-ES" }));

const MB = 1024 * 1024;

describe("transfer pace", () => {
  it("needs a few seconds of readings before it shows a speed", () => {
    const samples = addSample(addSample([], { at: 0, done: 0 }), { at: 1_000, done: MB });
    expect(measurePace(samples, 100 * MB)).toBeNull();
  });

  it("measures bytes per second and the time left over the window", () => {
    let samples = addSample([], { at: 0, done: 10 * MB });
    samples = addSample(samples, { at: 5_000, done: 15 * MB });
    const pace = measurePace(samples, 115 * MB);
    expect(pace?.bytesPerSecond).toBe(MB);
    expect(pace?.etaSeconds).toBe(100);
    expect(formatPace(pace)).toBe("1 MB/s · quedan ~2 min");
  });

  it("forgets readings older than the window, so a slowdown shows soon", () => {
    let samples = addSample([], { at: 0, done: 0 });
    samples = addSample(samples, { at: 1_000, done: 50 * MB });
    samples = addSample(samples, { at: PACE_WINDOW_MS + 1_500, done: 51 * MB });
    expect(samples.map((sample) => sample.at)).toEqual([1_000, PACE_WINDOW_MS + 1_500]);
    expect(measurePace(samples, 529 * MB)?.bytesPerSecond).toBeCloseTo(MB / 20.5, 0);
  });

  it("says when nothing arrived in the window", () => {
    let samples = addSample([], { at: 0, done: 4 * MB });
    samples = addSample(samples, { at: 10_000, done: 4 * MB });
    const pace = measurePace(samples, 529 * MB);
    expect(pace).toEqual({ bytesPerSecond: 0, etaSeconds: null });
    expect(formatPace(pace)).toBe("Sin avance por ahora");
  });

  it("starts over when a download restarts from fewer bytes", () => {
    const samples = addSample([{ at: 0, done: 80 * MB }], { at: 1_000, done: 0 });
    expect(samples).toEqual([{ at: 1_000, done: 0 }]);
  });
});
