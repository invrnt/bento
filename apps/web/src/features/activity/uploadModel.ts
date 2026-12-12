import type { TransferStats } from "../../api/activity";
import type { WorkAttentionItem, WorkGroup } from "../../api/work";
import type { BadgeTone } from "../../components/Badge";
import type { MessageKey } from "../../i18n/dictionary";
import { t } from "../../i18n/dictionary";
import { formatBytes, formatDuration, formatMessage, formatNumber, formatPlural } from "../../lib/format";
import { transferPercent } from "./activityModel";
import { formatEta, formatRate } from "./workModel";

/**
 * Whether the uploads move, and if not, why:
 * - `moving`: bytes reached Telegram in the last 10 s;
 * - `waiting`: Telegram asked to wait (flood wait); it resumes on its own;
 * - `disk_full`: a job failed because this computer ran out of space;
 * - `preparing`: nothing sent for a short while (a big file is being encrypted, or the next one starts);
 * - `stalled`: nothing sent, started or finished for [`stallAfterSeconds`] or more;
 * - `paused`, or `unknown` when the engine does not measure the speed.
 */
export type UploadState = "moving" | "waiting" | "disk_full" | "preparing" | "stalled" | "paused" | "unknown";

/** Encrypting a multi-GB video sends nothing for a minute or two; past this, it is worth telling the person. */
export const stallAfterSeconds = 180;

export function uploadState(
  stats: TransferStats,
  { diskFull, paused }: { diskFull: boolean; paused: boolean },
): UploadState {
  if (paused) return "paused";
  if (diskFull) return "disk_full";
  if ((stats.wait_seconds ?? 0) > 0) return "waiting";
  const speed = stats.bytes_per_second;
  if (typeof speed === "number" && speed > 0) return "moving";
  const idle = stats.seconds_since_progress;
  if (typeof idle === "number" && idle >= stallAfterSeconds) return "stalled";
  if (typeof speed === "number" || typeof idle === "number") return "preparing";
  return "unknown";
}

export function hasDiskFullFailure(items: readonly Pick<WorkAttentionItem, "error_code">[]): boolean {
  return items.some((item) => item.error_code === "disk_full");
}

const badgeTones: Record<UploadState, BadgeTone | null> = {
  disk_full: "danger",
  moving: "success",
  paused: null,
  preparing: "neutral",
  stalled: "warning",
  unknown: null,
  waiting: "warning",
};

export type UploadView = {
  /** Short state for the badge (`Avanzando`, `Telegram pidió esperar`…); null when the row says enough. */
  badge: { label: string; pulse: boolean; tone: BadgeTone } | null;
  /** `114 de 678 archivos · 3,2 GB de 45 GB`. */
  counts: string;
  /** Bytes sent and size of the file going up now, when the engine knows it. */
  current: { detail: string; percent: number } | null;
  /** One sentence on what to expect or do when the uploads do not move; null while they do. */
  note: string | null;
  /** Byte progress of the batch (0–100), falling back to files; null while unknown. */
  percent: number | null;
  /** `2,4 MB/s · quedan ~3 h 10 min`; null when there is nothing to say. */
  pace: string | null;
  state: UploadState;
};

/** Everything the uploads row shows, from the work summary group and the `/activity` transfer stats. */
export function describeUploads(
  group: WorkGroup,
  stats: TransferStats | null,
  { allPaused, diskFull }: { allPaused: boolean; diskFull: boolean },
): UploadView {
  const paused = group.state === "paused";
  const state = stats ? uploadState(stats, { diskFull, paused }) : paused ? "paused" : "unknown";
  const files =
    group.total > 0
      ? formatPlural(
          group.total,
          { one: "work.progress.files.one", other: "work.progress.files.other" },
          { done: formatNumber(group.done) },
        )
      : t("work.progress.preparing");
  const bytes =
    stats && stats.bytes_total > 0
      ? formatMessage("activity.status.transferDetail", {
          done: formatBytes(stats.bytes_done),
          total: formatBytes(stats.bytes_total),
        })
      : null;

  return {
    badge: badge(state, stats),
    counts: [files, bytes].filter(Boolean).join(" · "),
    current: currentFile(stats),
    note: note(state, stats, allPaused),
    pace: paused ? null : pace(group, stats, state),
    percent: (stats ? transferPercent(stats) : null) ?? (group.total > 0 ? (group.done / group.total) * 100 : null),
    state,
  };
}

/** `2,4 MB/s`; null when unknown or zero. */
export function formatSpeed(bytesPerSecond: number | null | undefined): string | null {
  if (typeof bytesPerSecond !== "number" || !Number.isFinite(bytesPerSecond) || bytesPerSecond <= 0) {
    return null;
  }
  return formatMessage("work.upload.speed", { speed: formatBytes(bytesPerSecond) });
}

/** The time left: by bytes when the engine measured them (steadier with mixed sizes), else by files per minute. */
export function uploadEtaSeconds(group: Pick<WorkGroup, "eta_seconds">, stats: TransferStats | null): number | null {
  return stats?.eta_seconds ?? group.eta_seconds;
}

function pace(group: WorkGroup, stats: TransferStats | null, state: UploadState): string | null {
  if (state === "waiting" || state === "disk_full" || state === "stalled") {
    return null;
  }
  const speed = formatSpeed(stats?.bytes_per_second);
  const rate = speed ? null : formatRate(group.rate_per_min);
  return [speed ?? rate, formatEta(uploadEtaSeconds(group, stats))].filter(Boolean).join(" · ") || null;
}

function badge(state: UploadState, stats: TransferStats | null): UploadView["badge"] {
  const tone = badgeTones[state];
  if (!tone) return null;
  const label =
    state === "stalled"
      ? formatMessage("work.upload.state.stalled", { duration: formatDuration(stats?.seconds_since_progress) ?? "" })
      : t(`work.upload.state.${state}` as MessageKey);
  return { label, pulse: state === "moving", tone };
}

function note(state: UploadState, stats: TransferStats | null, allPaused: boolean): string | null {
  switch (state) {
    case "waiting": {
      const duration = formatDuration(stats?.wait_seconds);
      return duration ? formatMessage("work.upload.note.waiting", { duration }) : t("work.upload.note.waitingShort");
    }
    case "disk_full":
      return t("work.upload.note.diskFull");
    case "stalled":
      return t("work.upload.note.stalled");
    case "paused":
      return t(allPaused ? "work.group.pausedByUser" : "work.group.pausedAuto");
    default:
      return null;
  }
}

function currentFile(stats: TransferStats | null): UploadView["current"] {
  const total = stats?.current_bytes_total;
  const done = stats?.current_bytes_done;
  if (typeof total !== "number" || total <= 0 || typeof done !== "number") {
    return null;
  }
  const clamped = Math.min(total, Math.max(0, done));
  return {
    detail: formatMessage("activity.status.transferDetail", { done: formatBytes(clamped), total: formatBytes(total) }),
    percent: (clamped / total) * 100,
  };
}

export type UploadHeadline = { detail: string; title: string; tone: "active" | "warning" | null };

/**
 * When uploads lead the headline, say whether they move: the speed and byte-based time left, or why they stopped
 * (Telegram wait, full disk, stalled). Null keeps the generic work headline.
 */
export function describeUploadHeadline(
  view: UploadView | null,
  stats: TransferStats | null,
  etaSeconds: number | null,
): UploadHeadline | null {
  if (!view) return null;
  switch (view.state) {
    case "waiting":
      return { detail: view.note ?? "", title: t("work.headline.waiting"), tone: "warning" };
    case "disk_full":
      return { detail: view.note ?? "", title: t("work.headline.diskFull"), tone: "warning" };
    case "stalled":
      return { detail: view.note ?? "", title: t("work.headline.stalled"), tone: "warning" };
    case "paused":
      return null;
    default: {
      const eta = formatDuration(etaSeconds);
      const timeLeft = eta ? formatMessage("work.headline.eta", { eta }) : t("work.headline.etaUnknown");
      const speed = view.state === "moving" ? formatSpeed(stats?.bytes_per_second) : null;
      return {
        detail: [timeLeft, speed].filter(Boolean).join(" · "),
        title: t("work.group.uploads.headline"),
        tone: "active",
      };
    }
  }
}
