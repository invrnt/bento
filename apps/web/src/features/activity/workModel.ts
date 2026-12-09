import type { Activity } from "../../api/activity";
import type { JobRecord } from "../../api/jobs";
import type {
  IndexRepair,
  WorkAttentionItem,
  WorkGroup,
  WorkGroupId,
  WorkGroupState,
  WorkHeadlineState,
  WorkSummary,
} from "../../api/work";
import { workGroupIds } from "../../api/work";
import type { MessageKey } from "../../i18n/dictionary";
import { hasMessage, t } from "../../i18n/dictionary";
import { appLocale, formatDuration, formatMessage, formatNumber, formatPlural } from "../../lib/format";
import type { ActivityStatus } from "./activityModel";
import { activePollMs, describeActivity, idlePollMs } from "./activityModel";

/* ------------------------------------------------------------------------------------------------
 * Normalization and polling
 * --------------------------------------------------------------------------------------------- */

const headlineStates: readonly WorkHeadlineState[] = ["idle", "working", "paused", "attention"];
const groupStates: readonly WorkGroupState[] = ["active", "idle", "paused"];

export function isWorkGroupId(value: unknown): value is WorkGroupId {
  return typeof value === "string" && (workGroupIds as readonly string[]).includes(value);
}

/** Tolerates partial payloads and unknown groups, so a newer or half-implemented backend never breaks the shell. */
export function normalizeWorkSummary(raw: unknown): WorkSummary {
  const record = isRecord(raw) ? raw : {};
  const headline = isRecord(record.headline) ? record.headline : {};
  const groups = Array.isArray(record.groups) ? record.groups.flatMap(normalizeGroup) : [];

  return {
    attention: Array.isArray(record.attention) ? record.attention.flatMap(normalizeAttention) : [],
    groups,
    headline: {
      eta_seconds: finiteOrNull(headline.eta_seconds),
      group: isWorkGroupId(headline.group) ? headline.group : null,
      state: headlineStates.includes(headline.state as WorkHeadlineState)
        ? (headline.state as WorkHeadlineState)
        : "idle",
    },
    paused: record.paused === true,
    repair: normalizeRepair(record.repair),
    up_to_date: Array.isArray(record.up_to_date) ? record.up_to_date.filter(isWorkGroupId) : [],
  };
}

function normalizeGroup(raw: unknown): WorkGroup[] {
  if (!isRecord(raw) || !isWorkGroupId(raw.id)) {
    return [];
  }

  return [
    {
      current_item: typeof raw.current_item === "string" && raw.current_item ? raw.current_item : null,
      done: Math.max(0, finiteOrNull(raw.done) ?? 0),
      eta_seconds: finiteOrNull(raw.eta_seconds),
      id: raw.id,
      rate_per_min: finiteOrNull(raw.rate_per_min),
      state: groupStates.includes(raw.state as WorkGroupState) ? (raw.state as WorkGroupState) : "idle",
      total: Math.max(0, finiteOrNull(raw.total) ?? 0),
    },
  ];
}

function normalizeAttention(raw: unknown): WorkAttentionItem[] {
  if (!isRecord(raw) || typeof raw.job_id !== "string" || !isWorkGroupId(raw.group)) {
    return [];
  }

  return [
    {
      asset_id: typeof raw.asset_id === "string" && raw.asset_id ? raw.asset_id : null,
      can_retry: raw.can_retry === true,
      error_code: typeof raw.error_code === "string" ? raw.error_code : "",
      failed_at: typeof raw.failed_at === "string" ? raw.failed_at : "",
      file_name: typeof raw.file_name === "string" && raw.file_name.trim() ? raw.file_name : null,
      group: raw.group,
      job_id: raw.job_id,
      message: typeof raw.message === "string" ? raw.message : "",
    },
  ];
}

function normalizeRepair(raw: unknown): IndexRepair | null {
  if (!isRecord(raw) || typeof raw.id !== "string") {
    return null;
  }

  return {
    done: Math.max(0, finiteOrNull(raw.done) ?? 0),
    id: raw.id,
    scope: raw.scope === "all" ? "all" : "missing_only",
    state: raw.state === "running" ? "running" : "queued",
    total: Math.max(0, finiteOrNull(raw.total) ?? 0),
  };
}

/** 3 s while something moves (or a repair runs), 15 s when idle, paused or only waiting for the user. */
export function workPollInterval(summary: WorkSummary | null): number {
  if (!summary) {
    return idlePollMs;
  }
  const moving = summary.headline.state === "working" || summary.groups.some((group) => group.state === "active");
  return moving || summary.repair ? activePollMs : idlePollMs;
}

/* ------------------------------------------------------------------------------------------------
 * Groups
 * --------------------------------------------------------------------------------------------- */

/** Groups with work left (running or paused), in the backend's order. Idle groups never show here. */
export function visibleGroups(summary: WorkSummary): WorkGroup[] {
  return summary.groups.filter((group) => group.state !== "idle");
}

/** Idle groups for the "Up to date" pills, without any group that still shows as in progress. */
export function upToDateGroups(summary: WorkSummary): WorkGroupId[] {
  const busy = new Set(visibleGroups(summary).map((group) => group.id));
  return [...new Set(summary.up_to_date)].filter((id) => !busy.has(id));
}

export function groupName(id: WorkGroupId): string {
  return t(`work.group.${id}.name` as MessageKey);
}

export function groupTitle(id: WorkGroupId): string {
  return t(`work.group.${id}.title` as MessageKey);
}

export function groupHeadline(id: WorkGroupId): string {
  return t(`work.group.${id}.headline` as MessageKey);
}

/** What the work costs the user: the CPU for local analysis, the connection for transfers. */
const groupHints: Partial<Record<WorkGroupId, MessageKey>> = {
  downloads: "work.hint.network",
  smart_search: "work.hint.cpu",
  sync: "work.hint.network",
  text_extraction: "work.hint.cpu",
  thumbnails: "work.hint.cpu",
  uploads: "work.hint.network",
};

export function groupHint(id: WorkGroupId): string | null {
  const key = groupHints[id];
  return key ? t(key) : null;
}

/** 0–100, or null while the total is still unknown. */
export function groupPercent(group: Pick<WorkGroup, "done" | "total">): number | null {
  return group.total > 0 ? Math.min(100, (group.done / group.total) * 100) : null;
}

/** `~30 por minuto`; below one a minute it speaks per hour (`~12 por hora`). Null when unknown or zero. */
export function formatRate(ratePerMin: number | null): string | null {
  if (ratePerMin === null || !Number.isFinite(ratePerMin) || ratePerMin <= 0) {
    return null;
  }
  if (ratePerMin < 1) {
    return formatMessage("work.progress.ratePerHour", { rate: roundRate(ratePerMin * 60) });
  }
  return formatMessage("work.progress.ratePerMinute", { rate: roundRate(ratePerMin) });
}

function roundRate(value: number): string {
  return new Intl.NumberFormat(appLocale(), { maximumFractionDigits: value < 10 ? 1 : 0 }).format(value);
}

/** `quedan ~55 min`, or null when the backend has no estimate. */
export function formatEta(seconds: number | null): string | null {
  const duration = formatDuration(seconds);
  return duration ? formatMessage("work.progress.eta", { eta: duration }) : null;
}

/** The meta line under a group: `412 de 2.000 archivos · ~30 por minuto · quedan ~55 min`. */
export function describeGroupProgress(group: WorkGroup, allPaused: boolean): string {
  const files =
    group.total > 0
      ? formatPlural(
          group.total,
          { one: "work.progress.files.one", other: "work.progress.files.other" },
          { done: formatNumber(group.done) },
        )
      : t("work.progress.preparing");

  if (group.state === "paused") {
    return `${files} · ${t(allPaused ? "work.group.pausedByUser" : "work.group.pausedAuto")}`;
  }

  return [files, formatRate(group.rate_per_min), formatEta(group.eta_seconds)].filter(Boolean).join(" · ");
}

/* ------------------------------------------------------------------------------------------------
 * Failures
 * --------------------------------------------------------------------------------------------- */

/** Backend codes that mean the same thing to a person share one message. */
const errorAliases: Record<string, string> = {
  asset_not_found: "file_missing",
  local_read_failed: "file_unreadable",
  path_not_found: "file_missing",
};

/** A readable sentence for a failure: its `error_code` when the dictionary knows it, else one per group. */
export function workErrorText(item: Pick<WorkAttentionItem, "error_code" | "group">): string {
  const code = Object.hasOwn(errorAliases, item.error_code) ? errorAliases[item.error_code] : item.error_code;
  const key = `work.error.${code}`;
  return hasMessage(key) ? t(key) : t(`work.error.fallback.${item.group}` as MessageKey);
}

/** The file a failure was for. Job ids are never shown: without a name the item says so plainly. */
export function attentionFileName(item: Pick<WorkAttentionItem, "file_name">): string {
  return item.file_name ?? t("work.attention.unnamed");
}

/* ------------------------------------------------------------------------------------------------
 * Headline and status
 * --------------------------------------------------------------------------------------------- */

export type WorkHeadlineText = {
  detail: string;
  state: WorkHeadlineState;
  title: string;
};

/** The Activity page's first sentence: the main task and the time left, or a calm idle/paused/attention line. */
export function describeWorkHeadline(summary: WorkSummary): WorkHeadlineText {
  const { headline } = summary;

  if (headline.state === "working") {
    const eta = formatDuration(headline.eta_seconds);
    const timeLeft = eta ? formatMessage("work.headline.eta", { eta }) : t("work.headline.etaUnknown");
    const hint = headline.group ? groupHint(headline.group) : null;
    return {
      detail: [timeLeft, hint].filter(Boolean).join(" · "),
      state: "working",
      title: headline.group ? groupHeadline(headline.group) : t("work.headline.working"),
    };
  }

  if (headline.state === "paused") {
    return { detail: t("work.headline.pausedDetail"), state: "paused", title: t("work.headline.paused") };
  }

  if (headline.state === "attention") {
    return {
      detail: formatPlural(Math.max(1, summary.attention.length), {
        one: "work.headline.attentionDetail.one",
        other: "work.headline.attentionDetail.other",
      }),
      state: "attention",
      title: t("work.headline.attention"),
    };
  }

  return { detail: t("work.headline.idleDetail"), state: "idle", title: t("activity.status.upToDate") };
}

/** Old `/activity` states that outrank the work summary: nothing moves until they are resolved. */
const blockingKinds: ReadonlySet<ActivityStatus["kind"]> = new Set(["removed", "offline"]);
/** Old `/activity` states worth showing when the work summary itself is idle. */
const noticeKinds: ReadonlySet<ActivityStatus["kind"]> = new Set(["attention", "waiting"]);

/**
 * The top-bar indicator: driven by the work summary's `headline.state` (idle → "Todo al día", working →
 * "Trabajando…", paused → "Pausado", attention → "Necesita atención"). A removed device or a lost connection
 * (from `/activity`) outranks it, cloud notices fill in while the work is idle, and without a summary yet it falls
 * back to the `/activity` description.
 */
export function describeWorkStatus(
  summary: WorkSummary | null,
  activity: Activity | null,
  workError: Error | null = null,
  activityError: Error | null = null,
): ActivityStatus {
  const cloud = describeActivity(activity, activityError);
  if (activity && blockingKinds.has(cloud.kind)) {
    return cloud;
  }
  if (!summary) {
    return activity || !workError ? cloud : describeActivity(null, workError);
  }

  const headline = describeWorkHeadline(summary);
  switch (summary.headline.state) {
    case "working":
      return {
        detail: [headline.title, formatEta(summary.headline.eta_seconds)].filter(Boolean).join(" · "),
        kind: "working",
        label: t("work.status.working"),
        tone: "active",
      };
    case "paused":
      return { detail: headline.detail, kind: "paused", label: t("activity.status.paused"), tone: "idle" };
    case "attention":
      return { detail: headline.detail, kind: "attention", label: t("work.status.attention"), tone: "warning" };
    default:
      if (activity && noticeKinds.has(cloud.kind)) {
        return cloud;
      }
      return {
        detail: t("activity.status.upToDateDetail"),
        kind: "up_to_date",
        label: t("activity.status.upToDate"),
        tone: "success",
      };
  }
}

/* ------------------------------------------------------------------------------------------------
 * Diagnostics
 * --------------------------------------------------------------------------------------------- */

const redactedFile = "[file]";
const pathPattern = /(?:[A-Za-z]:\\|\\\\|~\/|\/)[^\s"'`,;:()<>]+/g;

/** Strips local paths (POSIX, Windows and home-relative) from free text. */
export function redactText(text: string): string {
  return text.replace(pathPattern, "[path]");
}

/**
 * JSON for support: the summary and the jobs on screen, without file names, paths or anything typed by the user.
 * Ids, counts, codes and timestamps stay, so the engine's logs can be matched.
 */
export function buildDiagnostics(summary: WorkSummary | null, jobs: JobRecord[], now: Date = new Date()): string {
  const report = {
    generated_at: now.toISOString(),
    jobs: jobs.map((job) => ({
      asset_id: job.asset_id ?? null,
      attempts: job.attempts,
      created_at: job.created_at,
      error: job.error ? redactText(job.error) : null,
      id: job.id,
      max_attempts: job.max_attempts,
      status: job.status,
      type: job.type,
      updated_at: job.updated_at,
    })),
    summary: summary
      ? {
          ...summary,
          attention: summary.attention.map((item) => ({
            ...item,
            file_name: item.file_name ? redactedFile : null,
            message: redactText(item.message),
          })),
          groups: summary.groups.map((group) => ({
            ...group,
            current_item: group.current_item ? redactedFile : null,
          })),
        }
      : null,
  };

  return JSON.stringify(report, null, 2);
}

function finiteOrNull(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}
