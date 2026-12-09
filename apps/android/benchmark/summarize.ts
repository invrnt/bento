/** Median / P90 per benchmark and metric from Macrobenchmark's *-benchmarkData.json (benchmark/run.sh output). */

import { readFileSync } from "node:fs";
import { pyFixed } from "../../../scripts/lib/pyformat";

interface Benchmark {
  className: string;
  name: string;
  metrics?: Record<string, { runs?: number[] }>;
  sampledMetrics?: Record<string, { P50: number; P90: number; P99: number }>;
}

export function pct(values: number[], p: number): number {
  const sorted = [...values].sort((a, b) => a - b);
  if (sorted.length === 0) return Number.NaN;
  const k = (sorted.length - 1) * p;
  const lo = Math.floor(k);
  const hi = Math.min(lo + 1, sorted.length - 1);
  return (sorted[lo] as number) + ((sorted[hi] as number) - (sorted[lo] as number)) * (k - lo);
}

/** Fixed one decimal, right-aligned in 9 columns, exact ties rounded to even. */
export function fixed(value: number, width = 9): string {
  const text = pyFixed(value, 1);
  return text.padStart(width);
}

const byKey = <T>(record: Record<string, T>) => Object.entries(record).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));

export function summarize(benchmarks: Benchmark[]): string[] {
  const lines: string[] = [];
  for (const bench of benchmarks) {
    const name = `${bench.className.split(".").at(-1)}.${bench.name}`;
    for (const [metric, data] of byKey(bench.metrics ?? {})) {
      const runs = data.runs ?? [];
      lines.push(
        `${name.padEnd(55)} ${metric.padEnd(42)} median ${fixed(pct(runs, 0.5))}  p90 ${fixed(pct(runs, 0.9))}  n=${runs.length}`,
      );
    }
    for (const [metric, data] of byKey(bench.sampledMetrics ?? {})) {
      lines.push(
        `${name.padEnd(55)} ${metric.padEnd(42)} P50 ${fixed(data.P50)}  P90 ${fixed(data.P90)}  P99 ${fixed(data.P99)}`,
      );
    }
  }
  return lines;
}

if (import.meta.main) {
  for (const path of process.argv.slice(2)) {
    const { benchmarks } = JSON.parse(readFileSync(path, "utf8")) as { benchmarks: Benchmark[] };
    for (const line of summarize(benchmarks)) console.log(line);
  }
}
