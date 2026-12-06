import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { PhotosApi } from "../../../api/photos";
import { mergeTimelinePages } from "../dateGrouping";
import type { DayGroup, MemoryItem, TimelineAsset, TimelineFilter, TimelineMonth, TimelinePage } from "./types";

export const timelinePageSize = 120;

type Status = "error" | "loading" | "ready";

type State = {
  error: string | null;
  fetchingNext: boolean;
  pages: TimelinePage[];
  startCursor: string | null;
  status: Status;
};

const initialState: State = { error: null, fetchingNext: false, pages: [], startCursor: null, status: "loading" };

export type TimelineQuery = {
  days: DayGroup[];
  error: string | null;
  fetchNext: () => void;
  fetchingNext: boolean;
  hasMore: boolean;
  /** Cursor the list starts from; `null` is the newest item. */
  jumpTo: (cursor: string | null) => void;
  patchAsset: (asset: TimelineAsset) => void;
  refresh: () => Promise<void>;
  /** A jump or refresh is in flight while the previous list stays visible. */
  reloading: boolean;
  removeAssets: (ids: Iterable<string>) => void;
  startCursor: string | null;
  status: Status;
};

/**
 * Cursor-paged infinite timeline. Pages are kept as fetched and merged into
 * day groups on read; a jump restarts the list from a month's first cursor.
 * Responses of a superseded generation (filter change, jump, refresh) are dropped.
 */
export function useTimeline(api: PhotosApi, filter: TimelineFilter, pageSize = timelinePageSize): TimelineQuery {
  const [state, setState] = useState<State>(initialState);
  const generation = useRef(0);
  const [reloading, setReloading] = useState(false);
  const inFlight = useRef(false);
  const stateRef = useRef(state);
  stateRef.current = state;

  const load = useCallback(
    async (cursor: string | null, pageCount: number, keepVisible: boolean) => {
      const current = ++generation.current;
      inFlight.current = true;
      setReloading(keepVisible);
      if (!keepVisible) {
        setState(initialState);
      }
      try {
        const pages: TimelinePage[] = [];
        let next = cursor;
        for (let index = 0; index < Math.max(1, pageCount); index += 1) {
          const page = await api.getTimeline({ cursor: next, filter, limit: pageSize });
          pages.push(page);
          next = page.next_cursor;
          if (!next) break;
        }
        if (current === generation.current) {
          setState({ error: null, fetchingNext: false, pages, startCursor: cursor, status: "ready" });
        }
      } catch (caught) {
        if (current === generation.current) {
          setState((previous) =>
            keepVisible && previous.status === "ready"
              ? previous
              : {
                  error: caught instanceof Error ? caught.message : null,
                  fetchingNext: false,
                  pages: [],
                  startCursor: cursor,
                  status: "error",
                },
          );
        }
      } finally {
        if (current === generation.current) {
          inFlight.current = false;
          setReloading(false);
        }
      }
    },
    [api, filter, pageSize],
  );

  useEffect(() => {
    void load(null, 1, false);
  }, [load]);

  const fetchNext = useCallback(() => {
    const { fetchingNext, pages, status } = stateRef.current;
    const cursor = pages[pages.length - 1]?.next_cursor;
    if (status !== "ready" || fetchingNext || !cursor || inFlight.current) return;
    const current = generation.current;
    setState((previous) => ({ ...previous, fetchingNext: true }));
    api
      .getTimeline({ cursor, filter, limit: pageSize })
      .then((page) => {
        if (current !== generation.current) return;
        setState((previous) => ({ ...previous, fetchingNext: false, pages: [...previous.pages, page] }));
      })
      .catch(() => {
        if (current !== generation.current) return;
        setState((previous) => ({ ...previous, fetchingNext: false }));
      });
  }, [api, filter, pageSize]);

  // The current list stays on screen until the jumped-to page arrives.
  const jumpTo = useCallback(
    (cursor: string | null) => void load(cursor, 1, stateRef.current.status === "ready"),
    [load],
  );

  // Calm refresh: refetch as many pages as are loaded and swap them in at once.
  const refresh = useCallback(() => load(stateRef.current.startCursor, stateRef.current.pages.length, true), [load]);

  const patchAsset = useCallback((asset: TimelineAsset) => {
    setState((previous) => ({
      ...previous,
      pages: previous.pages.map((page) => ({
        ...page,
        groups: page.groups.map((group) => ({
          ...group,
          assets: group.assets.map((item) => (item.id === asset.id ? asset : item)),
        })),
      })),
    }));
  }, []);

  const removeAssets = useCallback((ids: Iterable<string>) => {
    const removed = new Set(ids);
    setState((previous) => ({
      ...previous,
      pages: previous.pages.map((page) => ({
        ...page,
        groups: page.groups.map((group) => ({
          ...group,
          assets: group.assets.filter((item) => !removed.has(item.id)),
        })),
      })),
    }));
  }, []);

  const days = useMemo<DayGroup[]>(() => mergeTimelinePages(state.pages), [state.pages]);
  const hasMore = Boolean(state.pages[state.pages.length - 1]?.next_cursor);

  return {
    days,
    error: state.error,
    fetchNext,
    fetchingNext: state.fetchingNext,
    hasMore,
    jumpTo,
    patchAsset,
    refresh,
    reloading,
    removeAssets,
    startCursor: state.startCursor,
    status: state.status,
  };
}

/** Month index for the scrubber; refetch with `reload` after changes. */
export function useTimelineIndex(
  api: PhotosApi,
  filter: TimelineFilter,
): { months: TimelineMonth[]; reload: () => void } {
  const [months, setMonths] = useState<TimelineMonth[]>([]);
  const [key, setKey] = useState(0);

  // biome-ignore lint/correctness/useExhaustiveDependencies: key is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    let active = true;
    api
      .getTimelineIndex(filter)
      .then((index) => {
        if (!active) return;
        // Keep the previous array when the counts did not change, so the scrubber does not re-render.
        setMonths((previous) => (sameMonths(previous, index.months) ? previous : index.months));
      })
      .catch(() => {
        if (active) setMonths([]);
      });
    return () => {
      active = false;
    };
  }, [api, filter, key]);

  return { months, reload: useCallback(() => setKey((value) => value + 1), []) };
}

export function useMemories(api: PhotosApi, today: string, enabled: boolean): MemoryItem[] {
  const [items, setItems] = useState<MemoryItem[]>([]);

  useEffect(() => {
    if (!enabled) {
      setItems([]);
      return;
    }
    let active = true;
    api
      .getMemories(today)
      .then((response) => {
        if (active) setItems(response);
      })
      .catch(() => {
        if (active) setItems([]);
      });
    return () => {
      active = false;
    };
  }, [api, enabled, today]);

  return items;
}

function sameMonths(a: TimelineMonth[], b: TimelineMonth[]): boolean {
  return (
    a.length === b.length &&
    a.every(
      (month, index) =>
        month.month === b[index].month &&
        month.count === b[index].count &&
        month.first_cursor === b[index].first_cursor,
    )
  );
}
