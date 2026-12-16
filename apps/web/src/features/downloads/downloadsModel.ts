import type { DownloadEntry } from "./assetDownloads";

export type DownloadsSummary = {
  busy: boolean;
  cancelled: number;
  completed: number;
  failed: number;
  /** Finished plus running transfers, for "Downloading 3 of 5". */
  finished: number;
  /** 0–100 over the bytes of every transfer in the batch; null while any size is still unknown. */
  percent: number | null;
  total: number;
};

export function isRunningDownload(entry: DownloadEntry): boolean {
  return entry.state === "queued" || entry.state === "preparing" || entry.state === "downloading";
}

export function summarizeDownloads(entries: DownloadEntry[]): DownloadsSummary {
  const counted = entries.filter((entry) => entry.state !== "cancelled");
  const completed = entries.filter((entry) => entry.state === "completed").length;
  const failed = entries.filter((entry) => entry.state === "failed").length;
  const cancelled = entries.length - counted.length;
  const busy = entries.some(isRunningDownload);
  let received = 0;
  let total = 0;
  let known = true;
  for (const entry of counted) {
    if (entry.state === "failed") continue;
    if (entry.totalBytes === null) {
      known = false;
      continue;
    }
    total += entry.totalBytes;
    received += entry.state === "completed" ? entry.totalBytes : Math.min(entry.receivedBytes, entry.totalBytes);
  }
  return {
    busy,
    cancelled,
    completed,
    failed,
    finished: completed + failed,
    percent: known && total > 0 ? (received / total) * 100 : known && busy ? 0 : null,
    total: counted.length,
  };
}

/** 0–100 for one transfer, or null while its size is unknown. */
export function downloadPercent(entry: DownloadEntry): number | null {
  if (entry.state === "completed") return 100;
  if (entry.totalBytes === null || entry.totalBytes === 0) return null;
  return Math.min(100, (entry.receivedBytes / entry.totalBytes) * 100);
}
