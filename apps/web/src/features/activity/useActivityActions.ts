import { useState } from "react";
import type { AttentionItem } from "../../api/activity";
import type { BackupPolicy } from "../../api/backup";
import { getBackupPolicy, updateBackupPolicy } from "../../api/backup";
import { retryJob } from "../../api/jobs";
import { requestSyncNow } from "../../api/sync";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { usePolledResource } from "../../lib/usePolledResource";
import { attentionHref, attentionJobId } from "./activityModel";

export type ActivityPageApi = {
  getBackupPolicy: () => Promise<BackupPolicy>;
  retryJob: (jobId: string) => Promise<unknown>;
  syncNow: () => Promise<unknown>;
  updateBackupPolicy: (patch: { paused: boolean }) => Promise<BackupPolicy>;
};

export const defaultActivityPageApi: ActivityPageApi = {
  getBackupPolicy: () => getBackupPolicy(),
  retryJob: (jobId) => retryJob(jobId),
  syncNow: () => requestSyncNow(),
  updateBackupPolicy: (patch) => updateBackupPolicy(patch),
};

/** Backups paused by the battery saver rather than by the user. */
export function isBatteryPause(policy: BackupPolicy | null): boolean {
  return Boolean(policy && !policy.paused && policy.effective_paused && policy.on_battery);
}

export type ActivityActions = {
  /** Item whose retry is in flight. */
  pendingItemId: string | null;
  policy: BackupPolicy | null;
  runAttention: (item: AttentionItem) => Promise<void>;
  savingPolicy: boolean;
  togglePaused: () => Promise<void>;
};

/**
 * The Activity page's actions: backup pause/resume and the one action of each attention item
 * (open its route, or retry the job / sync). `refresh` reloads the activity snapshot afterwards.
 */
export function useActivityActions(
  api: ActivityPageApi,
  refresh: () => Promise<unknown>,
  onNavigate: (href: string) => void,
): ActivityActions {
  const policyResource = usePolledResource(api.getBackupPolicy, null);
  const [policyOverride, setPolicyOverride] = useState<BackupPolicy | null>(null);
  const [savingPolicy, setSavingPolicy] = useState(false);
  const [pendingItemId, setPendingItemId] = useState<string | null>(null);
  const policy = policyOverride ?? policyResource.data;

  async function togglePaused() {
    if (!policy) {
      return;
    }

    setSavingPolicy(true);
    try {
      setPolicyOverride(await api.updateBackupPolicy({ paused: !policy.paused }));
      await refresh();
    } catch {
      showToast({ message: t("activity.policyError"), tone: "danger" });
    } finally {
      setSavingPolicy(false);
    }
  }

  async function runAttention(item: AttentionItem) {
    const href = attentionHref(item);
    if (href) {
      onNavigate(href);
      return;
    }

    if (item.action !== "retry") {
      return;
    }

    setPendingItemId(item.id);
    try {
      if (item.kind === "sync_error") {
        await api.syncNow();
      } else {
        await api.retryJob(attentionJobId(item));
      }
      showToast({ message: t("activity.action.retried"), tone: "success" });
      await refresh();
    } catch {
      showToast({ message: t("activity.action.failed"), tone: "danger" });
    } finally {
      setPendingItemId(null);
    }
  }

  return { pendingItemId, policy, runAttention, savingPolicy, togglePaused };
}
