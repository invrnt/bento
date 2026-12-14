import { useEffect, useRef, useState } from "react";

import { t } from "../../../i18n/dictionary";
import { formatSpeed } from "../../activity/uploadModel";
import { formatEta } from "../../activity/workModel";

/** One `bytes_done` reading from a status poll, with the client time it arrived. */
export type TransferSample = { at: number; done: number };

export type TransferPace = { bytesPerSecond: number; etaSeconds: number | null };

/** The speed is measured over the last readings in this window: steady on a link that delivers in bursts. */
export const PACE_WINDOW_MS = 20_000;
/** Below this span the first readings say too little to show a speed. */
export const PACE_MIN_SPAN_MS = 3_000;

/**
 * Keeps the readings inside the window, plus the newest one before it as the baseline (sparse readings still
 * measure); a smaller `done` (a restarted download) starts over.
 */
export function addSample(samples: TransferSample[], next: TransferSample): TransferSample[] {
  const last = samples.at(-1);
  if (last && next.done < last.done) return [next];
  const all = [...samples, next];
  let baseline = 0;
  all.forEach((sample, index) => {
    if (next.at - sample.at > PACE_WINDOW_MS) baseline = index;
  });
  return all.slice(baseline);
}

/** Bytes per second over the window and the time left, or `null` while there is too little to measure. */
export function measurePace(samples: TransferSample[], total: number): TransferPace | null {
  const first = samples[0];
  const last = samples.at(-1);
  if (!first || !last || last.at - first.at < PACE_MIN_SPAN_MS) return null;
  const bytesPerSecond = Math.max(0, ((last.done - first.done) * 1000) / (last.at - first.at));
  const left = Math.max(0, total - last.done);
  return { bytesPerSecond, etaSeconds: bytesPerSecond > 0 && total > 0 ? left / bytesPerSecond : null };
}

/** `1,2 MB/s · quedan ~7 min`, `Sin avance por ahora` when nothing arrived in the window, or `null`. */
export function formatPace(pace: TransferPace | null): string | null {
  if (!pace) return null;
  const speed = formatSpeed(pace.bytesPerSecond);
  if (!speed) return t("smartSearch.pace.stalled");
  return [speed, formatEta(pace.etaSeconds)].filter(Boolean).join(" · ");
}

/**
 * The download's pace, measured from the polled `bytes_done` while `active`. `reading` is the status object the poll
 * returned: a new one is a new reading even when `done` did not move (a stalled download).
 */
export function useTransferPace(reading: unknown, done: number, total: number, active: boolean): TransferPace | null {
  const samples = useRef<TransferSample[]>([]);
  const [pace, setPace] = useState<TransferPace | null>(null);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `reading` marks each poll, so a stall still samples.
  useEffect(() => {
    if (!active) {
      samples.current = [];
      setPace(null);
      return;
    }
    samples.current = addSample(samples.current, { at: Date.now(), done });
    setPace(measurePace(samples.current, total));
  }, [active, done, reading, total]);

  return pace;
}
