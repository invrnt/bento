import { useSyncExternalStore } from "react";
import type { WorkSummary } from "../../api/work";
import { getWorkSummary } from "../../api/work";
import type { ChangeStream } from "../../lib/changeStream";
import { changeStream } from "../../lib/changeStream";
import type { PollingStore } from "../../lib/pollingStore";
import { createPollingStore } from "../../lib/pollingStore";
import { activePollMs, idlePollMs } from "./activityModel";
import { normalizeWorkSummary, workPollInterval } from "./workModel";

export type WorkSummaryStore = PollingStore<WorkSummary>;

/** Safety poll while the change stream is open: rates and ETAs still move between job changes. */
export const streamPollMs = 10_000;

/**
 * `GET /work/summary`, shared by the top-bar indicator, the Activity page and the index repair card. It refetches on
 * `jobs` and `sync` changes from `GET /events` and polls as a fallback: 3 s while work moves and 15 s otherwise
 * without the stream, every 10 s with it; nothing while hidden or with no subscriber.
 */
export function createWorkSummaryStore(
  fetcher: () => Promise<unknown> = getWorkSummary,
  intervals: { activeMs: number; idleMs: number } = { activeMs: activePollMs, idleMs: idlePollMs },
  stream: ChangeStream | null = changeStream,
): WorkSummaryStore {
  return createPollingStore(
    async () => normalizeWorkSummary(await fetcher()),
    (summary) => {
      const delay = workPollInterval(summary) === activePollMs ? intervals.activeMs : intervals.idleMs;
      return stream?.isOpen() ? Math.max(delay, streamPollMs) : delay;
    },
    { connect: stream ? (refetch) => stream.subscribe(["jobs", "sync"], refetch) : undefined },
  );
}

export const workSummaryStore = createWorkSummaryStore();

export type WorkSummaryState = {
  error: Error | null;
  isLoading: boolean;
  refresh: () => Promise<void>;
  /** Shows a summary an action returned (pause/resume) without waiting for the next poll. */
  replace: (summary: unknown) => void;
  summary: WorkSummary | null;
};

export function useWorkSummary(store: WorkSummaryStore = workSummaryStore): WorkSummaryState {
  const snapshot = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot);
  return {
    error: snapshot.error,
    isLoading: snapshot.isLoading,
    refresh: store.refresh,
    replace: (summary) => store.replace(normalizeWorkSummary(summary)),
    summary: snapshot.data,
  };
}
