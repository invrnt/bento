import { useSyncExternalStore } from "react";
import type { Activity } from "../../api/activity";
import { getActivity } from "../../api/activity";
import type { PollingSnapshot } from "../../lib/pollingStore";
import { createPollingStore } from "../../lib/pollingStore";
import { activePollMs, activityPollInterval, idlePollMs, normalizeActivity } from "./activityModel";

export type ActivitySnapshot = {
  activity: Activity | null;
  error: Error | null;
  isLoading: boolean;
};

export type ActivityStore = {
  getSnapshot: () => ActivitySnapshot;
  /** Fetches now (after an action) and reschedules polling. */
  refresh: () => Promise<void>;
  subscribe: (listener: () => void) => () => void;
};

/**
 * One poller shared by every status surface (sidebar footer, top-bar pill, Activity page): `GET /activity` for
 * transfers, the cloud and account notices. Polls every 3 s while transfers are active and 15 s when idle.
 */
export function createActivityStore(
  fetcher: () => Promise<unknown> = getActivity,
  intervals: { activeMs: number; idleMs: number } = { activeMs: activePollMs, idleMs: idlePollMs },
): ActivityStore {
  const store = createPollingStore(
    async () => normalizeActivity(await fetcher()),
    (activity) => (activityPollInterval(activity) === activePollMs ? intervals.activeMs : intervals.idleMs),
  );
  // Map once per source snapshot so `useSyncExternalStore` sees a stable reference.
  let source: PollingSnapshot<Activity> | null = null;
  let mapped: ActivitySnapshot = { activity: null, error: null, isLoading: true };

  return {
    getSnapshot() {
      const next = store.getSnapshot();
      if (next !== source) {
        source = next;
        mapped = { activity: next.data, error: next.error, isLoading: next.isLoading };
      }
      return mapped;
    },
    refresh: store.refresh,
    subscribe: store.subscribe,
  };
}

export const activityStore = createActivityStore();

export function useActivity(store: ActivityStore = activityStore): ActivitySnapshot & { refresh: () => Promise<void> } {
  const snapshot = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot);
  return { ...snapshot, refresh: store.refresh };
}
