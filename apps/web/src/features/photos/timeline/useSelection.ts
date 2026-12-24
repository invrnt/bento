import { useCallback, useEffect, useRef, useState } from "react";

import type { PhotosApi } from "../../../api/photos";
import type { ClickModifiers, SelectionState } from "./selection";
import {
  bulkTarget,
  clickSelect,
  emptySelection,
  pruneSelection,
  selectAll,
  selectRange,
  setDay,
  toggleId,
} from "./selection";
import type { TimelineFilter } from "./types";

export type SelectionController = {
  clear: () => void;
  /** Returns `true` when the click changed the selection (and must not open the item). */
  click: (id: string, modifiers: ClickModifiers) => boolean;
  prune: (ids: Iterable<string>) => void;
  range: (id: string) => void;
  selectAll: () => Promise<void>;
  setDay: (dayIds: readonly string[], checked: boolean) => void;
  state: SelectionState;
  target: () => ReturnType<typeof bulkTarget>;
  toggle: (id: string) => void;
};

export function useSelection(
  api: PhotosApi,
  filter: TimelineFilter,
  orderedIds: readonly string[],
): SelectionController {
  const [state, setState] = useState<SelectionState>(emptySelection);
  /** Grows with every "select all" and whenever the selection is dropped: only the answer to the last one counts. */
  const turn = useRef(0);

  // biome-ignore lint/correctness/useExhaustiveDependencies: filter is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    setState(emptySelection);
    return () => {
      turn.current += 1;
    };
  }, [filter]);

  const click = useCallback(
    (id: string, modifiers: ClickModifiers) => {
      const next = clickSelect(state, id, modifiers, orderedIds);
      if (!next) return false;
      setState(next);
      return true;
    },
    [orderedIds, state],
  );

  const selectEverything = useCallback(async () => {
    turn.current += 1;
    const mine = turn.current;
    const token = await api.createSelection({ filter });
    // Left behind by another filter, a search or "clear": it would select what is not on screen.
    if (mine !== turn.current) return;
    setState((current) => selectAll(current, { count: token.count, selection_id: token.selection_id }));
  }, [api, filter]);

  return {
    clear: useCallback(() => {
      turn.current += 1;
      setState(emptySelection);
    }, []),
    click,
    prune: useCallback((ids: Iterable<string>) => setState((current) => pruneSelection(current, ids)), []),
    range: useCallback((id: string) => setState((current) => selectRange(current, id, orderedIds)), [orderedIds]),
    selectAll: selectEverything,
    setDay: useCallback(
      (dayIds: readonly string[], checked: boolean) =>
        setState((current) => setDay(current, dayIds, checked, orderedIds)),
      [orderedIds],
    ),
    state,
    target: useCallback(() => bulkTarget(state), [state]),
    toggle: useCallback((id: string) => setState((current) => toggleId(current, id, orderedIds)), [orderedIds]),
  };
}
