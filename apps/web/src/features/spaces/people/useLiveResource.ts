import { useCallback, useEffect, useRef, useState } from "react";
import { changeStream } from "../../../lib/changeStream";

export type LiveResource<T> = {
  /** Null until the first answer; the last one stays through a failure. */
  data: T | null;
  error: unknown;
  refresh: () => Promise<void>;
  /** Puts what an action answered in place; answers asked for before it are ignored. */
  replace: (data: T) => void;
};

type State<T> = { data: T | null; error: unknown; key: string | null };

/**
 * Something of the shared spaces that follows the topic `spaces`, with a slow poll in case the stream is closed. What
 * was asked for later wins, so an old answer never undoes an action. A null `key` asks for nothing.
 */
export function useLiveResource<T>(load: () => Promise<T>, key: string | null, pollMs = 20_000): LiveResource<T> {
  const [state, setState] = useState<State<T>>({ data: null, error: null, key: null });
  const loadRef = useRef(load);
  loadRef.current = load;
  const keyRef = useRef(key);
  keyRef.current = key;
  const turns = useRef({ applied: 0, started: 0 });

  const settle = useCallback((turn: number, asked: string, next: { data: T } | { error: unknown }) => {
    if (keyRef.current !== asked || turn < turns.current.applied) return;
    turns.current.applied = turn;
    setState((current) =>
      "data" in next
        ? { data: next.data, error: null, key: asked }
        : { data: current.key === asked ? current.data : null, error: next.error, key: asked },
    );
  }, []);

  const refresh = useCallback(async () => {
    const asked = keyRef.current;
    if (asked === null) return;
    turns.current.started += 1;
    const turn = turns.current.started;
    try {
      settle(turn, asked, { data: await loadRef.current() });
    } catch (error) {
      settle(turn, asked, { error });
    }
  }, [settle]);

  const replace = useCallback(
    (data: T) => {
      if (keyRef.current === null) return;
      turns.current.started += 1;
      settle(turns.current.started, keyRef.current, { data });
    },
    [settle],
  );

  useEffect(() => {
    if (key === null) {
      // Asked for again later, it starts from nothing instead of from an old answer.
      setState((current) => (current.key === null ? current : { data: null, error: null, key: null }));
      return;
    }
    void refresh();
    const unsubscribe = changeStream.subscribe(["spaces"], () => void refresh());
    const timer = setInterval(() => {
      if (document.visibilityState !== "hidden") void refresh();
    }, pollMs);
    return () => {
      unsubscribe();
      clearInterval(timer);
    };
  }, [key, pollMs, refresh]);

  const current = state.key === key && key !== null;
  return { data: current ? state.data : null, error: current ? state.error : null, refresh, replace };
}
