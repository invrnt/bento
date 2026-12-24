import { useState } from "react";
import type { AttentionItem } from "../../api/activity";
import type { JobsListResponse, ListJobsParams } from "../../api/jobs";
import { listJobs, retryJob } from "../../api/jobs";
import { spacesApi } from "../../api/spaces";
import { requestSyncNow } from "../../api/sync";
import type { WorkAttentionItem } from "../../api/work";
import { pauseWork, resumeWork } from "../../api/work";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { spacesStore } from "../spaces/spacesStore";
import { attentionHref, attentionJobId, attentionSpaceId } from "./activityModel";

export type ActivityPageApi = {
  /** "Entendido" on a space that ended: takes it off the list. */
  dismissSpace?: (spaceId: string) => Promise<unknown>;
  listJobs: (params: ListJobsParams) => Promise<JobsListResponse>;
  pauseWork: () => Promise<unknown>;
  resumeWork: () => Promise<unknown>;
  retryJob: (jobId: string) => Promise<unknown>;
  syncNow: () => Promise<unknown>;
};

export const defaultActivityPageApi: ActivityPageApi = {
  dismissSpace: async (spaceId) => {
    await spacesApi.dismiss(spaceId);
    await spacesStore.refresh();
  },
  listJobs: (params) => listJobs(params),
  pauseWork: () => pauseWork(),
  resumeWork: () => resumeWork(),
  retryJob: (jobId) => retryJob(jobId),
  syncNow: () => requestSyncNow(),
};

export type ActivityRefreshers = {
  /** Reloads `/activity` (cloud and account notices). */
  refreshActivity: () => Promise<unknown>;
  /** Reloads the work summary. */
  refreshWork: () => Promise<unknown>;
  /** Shows the summary that pause/resume returned. */
  replaceWork: (summary: unknown) => void;
};

export type ActivityActions = {
  /** Key of the item whose action is in flight: a notice id or a failed job's id (never shown). */
  pendingItemId: string | null;
  retryFailure: (item: WorkAttentionItem) => Promise<void>;
  runAttention: (item: AttentionItem) => Promise<void>;
  savingPause: boolean;
  /** Pauses everything when `paused` is false, resumes when it is true. */
  togglePaused: (paused: boolean) => Promise<void>;
};

/**
 * The Activity page's actions: the global pause/resume, retrying a failed file, and the one action of each cloud
 * notice (open its route, or retry the job / sync).
 */
export function useActivityActions(
  api: ActivityPageApi,
  refreshers: ActivityRefreshers,
  onNavigate: (href: string) => void,
): ActivityActions {
  const [savingPause, setSavingPause] = useState(false);
  const [pendingItemId, setPendingItemId] = useState<string | null>(null);

  async function togglePaused(paused: boolean) {
    setSavingPause(true);
    try {
      const next = paused ? await api.resumeWork() : await api.pauseWork();
      if (next && typeof next === "object") {
        refreshers.replaceWork(next);
      } else {
        await refreshers.refreshWork();
      }
    } catch {
      showToast({ message: t(paused ? "work.resumeError" : "work.pauseError"), tone: "danger" });
    } finally {
      setSavingPause(false);
    }
  }

  async function retry(key: string, run: () => Promise<unknown>) {
    setPendingItemId(key);
    try {
      await run();
      showToast({ message: t("activity.action.retried"), tone: "success" });
      await Promise.all([refreshers.refreshWork(), refreshers.refreshActivity()]);
    } catch {
      showToast({ message: t("activity.action.failed"), tone: "danger" });
    } finally {
      setPendingItemId(null);
    }
  }

  async function dismissSpace(key: string, spaceId: string) {
    setPendingItemId(key);
    try {
      await api.dismissSpace?.(spaceId);
      await refreshers.refreshActivity();
    } catch {
      showToast({ message: t("activity.action.failed"), tone: "danger" });
    } finally {
      setPendingItemId(null);
    }
  }

  async function retryFailure(item: WorkAttentionItem) {
    await retry(item.job_id, () => api.retryJob(item.job_id));
  }

  async function runAttention(item: AttentionItem) {
    const href = attentionHref(item);
    if (href) {
      onNavigate(href);
      return;
    }

    const spaceId = attentionSpaceId(item);
    if (item.action === "dismiss_space" && spaceId) {
      await dismissSpace(item.id, spaceId);
      return;
    }

    if (item.action !== "retry") {
      return;
    }

    await retry(item.id, () => (item.kind === "sync_error" ? api.syncNow() : api.retryJob(attentionJobId(item))));
  }

  return { pendingItemId, retryFailure, runAttention, savingPause, togglePaused };
}
