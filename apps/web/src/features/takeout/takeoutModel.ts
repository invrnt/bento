import type {
  TakeoutImport,
  TakeoutImportReason,
  TakeoutImportStatus,
  TakeoutPreviewErrorReason,
} from "../../api/takeout";
import type { MessageKey } from "../../i18n/dictionary";
import { formatCount, formatPlural } from "../../lib/format";
import { apiErrorBody } from "../onboarding/apiErrors";

const previewReasons: Record<TakeoutPreviewErrorReason, MessageKey> = {
  inside_data_dir: "takeout.error.inside_data_dir",
  not_a_takeout: "takeout.error.not_a_takeout",
  not_absolute: "takeout.error.not_absolute",
  not_found: "takeout.error.not_found",
  too_many_entries: "takeout.error.too_many_entries",
  unreadable_zip: "takeout.error.unreadable_zip",
  unsupported_source: "takeout.error.unsupported_source",
};

const importReasons: Record<TakeoutImportReason, MessageKey> = {
  not_a_takeout: "takeout.error.not_a_takeout",
  not_found: "takeout.error.not_found",
  planning_failed: "takeout.error.planning_failed",
  storage_full: "takeout.reason.storage_full",
  storage_unavailable: "takeout.reason.storage_unavailable",
  too_many_entries: "takeout.error.too_many_entries",
  unreadable_zip: "takeout.error.unreadable_zip",
  unsupported_source: "takeout.error.unsupported_source",
};

/** Why the engine paused or failed the import, in plain language; `null` when it did not (or the person paused). */
export function takeoutReasonKey(item: Pick<TakeoutImport, "reason" | "status">): MessageKey | null {
  if (item.status !== "paused" && item.status !== "failed") return null;
  return item.reason && Object.hasOwn(importReasons, item.reason) ? importReasons[item.reason] : null;
}

/** Plain-language message for a failed preview, start or pause/resume/cancel/retry-failed (`details.reason` first). */
export function takeoutErrorKey(error: unknown): MessageKey {
  const body = apiErrorBody(error);
  const reason =
    body?.details && typeof body.details === "object" ? (body.details as { reason?: unknown }).reason : null;
  if (typeof reason === "string" && Object.hasOwn(previewReasons, reason)) {
    return previewReasons[reason as TakeoutPreviewErrorReason];
  }
  if (reason === "import_running") return "takeout.error.importRunning";
  if (reason === "invalid_state") return "takeout.error.invalidState";
  if (reason === "nothing_to_retry") return "takeout.error.nothingToRetry";
  if (body?.code === "network_error") return "takeout.error.network";
  return "takeout.error.generic";
}

/** Items already handled: imported, found as duplicates, failed or skipped. */
export function takeoutDone(item: Pick<TakeoutImport, "duplicates" | "failed" | "imported" | "skipped">): number {
  return item.imported + item.duplicates + item.failed + item.skipped;
}

/** Progress in percent (0 while the plan has no total yet). */
export function takeoutPercent(item: TakeoutImport): number {
  return item.total > 0 ? Math.min(100, (takeoutDone(item) / item.total) * 100) : 0;
}

export const takeoutStatusKeys: Record<TakeoutImportStatus, MessageKey> = {
  cancelled: "takeout.status.cancelled",
  done: "takeout.status.done",
  failed: "takeout.status.failed",
  importing: "takeout.status.importing",
  paused: "takeout.status.paused",
  planning: "takeout.status.planning",
  source_missing: "takeout.status.source_missing",
};

/** "8.412 importadas · 1.200 ya estaban en Bento · 3 con error" (empty parts left out, imported always shown). */
export function takeoutSummary(item: Pick<TakeoutImport, "duplicates" | "failed" | "imported">): string {
  const part = (count: number, one: MessageKey, other: MessageKey) =>
    formatPlural(count, { one, other }, { count: formatCount(count) });
  return [
    part(item.imported, "takeout.summary.imported.one", "takeout.summary.imported.other"),
    item.duplicates > 0
      ? part(item.duplicates, "takeout.summary.duplicates.one", "takeout.summary.duplicates.other")
      : null,
    item.failed > 0 ? part(item.failed, "takeout.summary.failed.one", "takeout.summary.failed.other") : null,
  ]
    .filter(Boolean)
    .join(" · ");
}

/** The last segment of an entry path, for the "current file" line. */
export function entryName(path: string): string {
  const parts = path.split("/");
  return parts[parts.length - 1] || path;
}
