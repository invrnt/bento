import { useState } from "react";
import type { ApiClient } from "../../../api/client";
import { apiClient } from "../../../api/client";
import type { ReindexEstimate } from "../../../api/jobs";
import { cancelIndexRepair, getReindexEstimate, startIndexRepair } from "../../../api/jobs";
import type { IndexRepair } from "../../../api/work";
import { showToast } from "../../../components/Toast";
import { t } from "../../../i18n/dictionary";
import { usePolledResource } from "../../../lib/usePolledResource";
import type { WorkSummaryStore } from "../../activity/workStore";
import { useWorkSummary, workSummaryStore } from "../../activity/workStore";

/** Only "fill in what's missing" runs from the app; redoing everything is `bento index repair --all` (CLI). */
export type RepairIndexApi = {
  cancel: (repairId: string) => Promise<unknown>;
  estimateMissing: () => Promise<ReindexEstimate>;
  startMissing: () => Promise<unknown>;
};

export function createRepairIndexApi(client: ApiClient = apiClient): RepairIndexApi {
  return {
    cancel: (repairId) => cancelIndexRepair(repairId, client),
    estimateMissing: () => getReindexEstimate("missing_only", client),
    startMissing: () => startIndexRepair("missing_only", client),
  };
}

export type RepairIndexState = {
  cancel: () => Promise<void>;
  cancelling: boolean;
  estimate: ReindexEstimate | null;
  estimateError: Error | null;
  /** The repair in progress (from the work summary), whatever its scope. */
  repair: IndexRepair | null;
  start: () => Promise<void>;
  starting: boolean;
};

/**
 * Ajustes › Búsqueda › "Reparar índice": the count of files missing from the index, starting a missing-only repair
 * (idempotent on the backend) and cancelling the one in progress. Progress comes from the shared work summary.
 */
export function useRepairIndex(api: RepairIndexApi, store: WorkSummaryStore = workSummaryStore): RepairIndexState {
  const work = useWorkSummary(store);
  const repair = work.summary?.repair ?? null;
  // Re-count once a repair finishes (or is cancelled): the key changes from its id back to null.
  const estimate = usePolledResource(api.estimateMissing, null, repair?.id ?? null);
  const [starting, setStarting] = useState(false);
  const [cancelling, setCancelling] = useState(false);

  async function start() {
    setStarting(true);
    try {
      await api.startMissing();
      await work.refresh();
    } catch {
      showToast({ message: t("smartSearch.repair.startError"), tone: "danger" });
    } finally {
      setStarting(false);
    }
  }

  async function cancel() {
    if (!repair) {
      return;
    }
    setCancelling(true);
    try {
      await api.cancel(repair.id);
      showToast({ message: t("smartSearch.repair.cancelled"), tone: "neutral" });
      await work.refresh();
    } catch {
      showToast({ message: t("smartSearch.repair.cancelError"), tone: "danger" });
    } finally {
      setCancelling(false);
    }
  }

  return {
    cancel,
    cancelling,
    estimate: estimate.data,
    estimateError: estimate.error,
    repair,
    start,
    starting,
  };
}
