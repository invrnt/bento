import { describe, expect, test } from "bun:test";
import { fixed, pct, summarize } from "./summarize";

describe("summarize", () => {
  test("percentiles interpolate linearly and are NaN when empty", () => {
    expect(pct([4, 1, 3, 2], 0.5)).toBe(2.5);
    expect(pct([1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 0.9)).toBeCloseTo(9.1);
    expect(Number.isNaN(pct([], 0.5))).toBe(true);
    expect(fixed(Number.NaN)).toBe("      nan");
  });

  test("lines keep the column layout", () => {
    const lines = summarize([
      {
        className: "dev.bento.benchmark.StartupBenchmarks",
        name: "coldStart",
        metrics: { timeToInitialDisplayMs: { runs: [300, 100, 200] } },
        sampledMetrics: { frameDurationCpuMs: { P50: 4.25, P90: 8, P99: 12.5 } },
      },
    ]);
    expect(lines).toEqual([
      `${"StartupBenchmarks.coldStart".padEnd(55)} ${"timeToInitialDisplayMs".padEnd(42)} median     200.0  p90     280.0  n=3`,
      `${"StartupBenchmarks.coldStart".padEnd(55)} ${"frameDurationCpuMs".padEnd(42)} P50       4.2  P90       8.0  P99      12.5`,
    ]);
  });
});
