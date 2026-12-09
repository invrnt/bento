export type PollingSnapshot<T> = {
  data: T | null;
  error: Error | null;
  isLoading: boolean;
};

export type PollingStore<T> = {
  getSnapshot: () => PollingSnapshot<T>;
  /** Fetches now (after an action) and reschedules polling. */
  refresh: () => Promise<void>;
  /** Puts fresh data from an action's response in place without another request. */
  replace: (data: T) => void;
  subscribe: (listener: () => void) => () => void;
};

export type PollingStoreOptions = {
  /**
   * Subscribes to a push channel while the store has subscribers; call `refetch` when the data may have changed.
   * Returns the unsubscribe. Polling keeps running as a fallback, so `delayFor` can slow down while it is open.
   */
  connect?: (refetch: () => void) => () => void;
};

/**
 * One poller shared by every subscriber (for `useSyncExternalStore`). `delayFor` picks the next interval from the
 * latest data, so a store can poll fast while something moves and slowly when idle. Polling stops while the window
 * is hidden, refreshes as soon as it is visible again, and stops entirely with no subscribers.
 */
export function createPollingStore<T>(
  fetcher: () => Promise<T>,
  delayFor: (data: T | null) => number,
  options: PollingStoreOptions = {},
): PollingStore<T> {
  const initialSnapshot: PollingSnapshot<T> = { data: null, error: null, isLoading: true };
  const listeners = new Set<() => void>();
  let snapshot = initialSnapshot;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let inFlight: Promise<void> | null = null;
  let inFlightGeneration = -1;
  let generation = 0;
  let disconnect: (() => void) | null = null;

  function emit(next: PollingSnapshot<T>) {
    snapshot = next;
    for (const listener of listeners) {
      listener();
    }
  }

  function fetchOnce(): Promise<void> {
    // A request started before the last unsubscribe belongs to a dead generation and would be discarded.
    if (inFlight && inFlightGeneration === generation) {
      return inFlight;
    }

    const current = generation;
    inFlightGeneration = current;
    const request = load(current);
    inFlight = request;
    void request.finally(() => {
      if (inFlight === request) {
        inFlight = null;
      }
    });

    return request;
  }

  async function load(current: number): Promise<void> {
    try {
      const data = await fetcher();
      if (current === generation) {
        emit({ data, error: null, isLoading: false });
      }
    } catch (caught) {
      if (current === generation) {
        emit({ ...snapshot, error: caught instanceof Error ? caught : new Error(String(caught)), isLoading: false });
      }
    }
  }

  function isHidden() {
    return typeof document !== "undefined" && document.visibilityState === "hidden";
  }

  function schedule() {
    clearTimeout(timer);
    if (listeners.size === 0 || isHidden()) {
      return;
    }

    timer = setTimeout(() => void tick(), delayFor(snapshot.data));
  }

  async function tick() {
    if (isHidden()) {
      return;
    }
    await fetchOnce();
    schedule();
  }

  function onVisibilityChange() {
    if (isHidden()) {
      clearTimeout(timer);
    } else {
      void tick();
    }
  }

  return {
    getSnapshot: () => snapshot,
    async refresh() {
      if (inFlight) {
        await inFlight;
      }
      await fetchOnce();
      schedule();
    },
    replace(data) {
      emit({ data, error: null, isLoading: false });
      schedule();
    },
    subscribe(listener) {
      listeners.add(listener);
      if (listeners.size === 1) {
        document.addEventListener("visibilitychange", onVisibilityChange);
        disconnect = options.connect?.(() => void tick()) ?? null;
        void tick();
      }

      return () => {
        listeners.delete(listener);
        if (listeners.size === 0) {
          clearTimeout(timer);
          document.removeEventListener("visibilitychange", onVisibilityChange);
          disconnect?.();
          disconnect = null;
          generation += 1;
          snapshot = initialSnapshot;
        }
      };
    },
  };
}
