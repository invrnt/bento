/**
 * Pure selection model of the photo grid. Explicit ids cover loaded items; a
 * server selection token (`all`) covers the whole filtered timeline, including
 * items not loaded yet.
 */
export type SelectionToken = { count: number; selection_id: string };

export type SelectionState = {
  all: SelectionToken | null;
  anchor: string | null;
  ids: ReadonlySet<string>;
};

export const emptySelection: SelectionState = { all: null, anchor: null, ids: new Set() };

export type ClickModifiers = { ctrl?: boolean; shift?: boolean };

export function isSelected(state: SelectionState, id: string): boolean {
  return state.all !== null || state.ids.has(id);
}

export function selectionCount(state: SelectionState): number {
  return state.all ? state.all.count : state.ids.size;
}

export function hasSelection(state: SelectionState): boolean {
  return selectionCount(state) > 0;
}

export function toggleId(state: SelectionState, id: string, loadedIds: readonly string[]): SelectionState {
  const ids = materialize(state, loadedIds);
  if (ids.has(id)) {
    ids.delete(id);
  } else {
    ids.add(id);
  }
  return { all: null, anchor: id, ids };
}

/** Adds the inclusive range between the anchor and `target` (Shift-click), keeping the anchor. */
export function selectRange(state: SelectionState, target: string, orderedIds: readonly string[]): SelectionState {
  const anchor = state.anchor ?? target;
  const from = orderedIds.indexOf(anchor);
  const to = orderedIds.indexOf(target);
  if (from < 0 || to < 0) {
    return toggleId(state, target, orderedIds);
  }
  const ids = materialize(state, orderedIds);
  const [start, end] = from <= to ? [from, to] : [to, from];
  for (let index = start; index <= end; index += 1) {
    ids.add(orderedIds[index]);
  }
  return { all: null, anchor, ids };
}

/**
 * Tile click: Shift extends a range, Ctrl/⌘ toggles, and a plain click toggles
 * while something is selected. Returns `null` when the click should open the item.
 */
export function clickSelect(
  state: SelectionState,
  id: string,
  modifiers: ClickModifiers,
  orderedIds: readonly string[],
): SelectionState | null {
  if (modifiers.shift) {
    return selectRange(state, id, orderedIds);
  }
  if (modifiers.ctrl || hasSelection(state)) {
    return toggleId(state, id, orderedIds);
  }
  return null;
}

export type DayCheckState = "all" | "none" | "some";

export function dayCheckState(state: SelectionState, dayIds: readonly string[]): DayCheckState {
  if (dayIds.length === 0) return "none";
  if (state.all) return "all";
  let selected = 0;
  for (const id of dayIds) {
    if (state.ids.has(id)) selected += 1;
  }
  return selected === 0 ? "none" : selected === dayIds.length ? "all" : "some";
}

export function setDay(
  state: SelectionState,
  dayIds: readonly string[],
  checked: boolean,
  loadedIds: readonly string[],
): SelectionState {
  const ids = materialize(state, loadedIds);
  for (const id of dayIds) {
    if (checked) ids.add(id);
    else ids.delete(id);
  }
  return { all: null, anchor: dayIds[0] ?? state.anchor, ids };
}

export function selectAll(state: SelectionState, token: SelectionToken): SelectionState {
  return { all: token, anchor: state.anchor, ids: new Set() };
}

/** Drops ids that are no longer loaded (after a trash or a filter change). */
export function pruneSelection(state: SelectionState, removedIds: Iterable<string>): SelectionState {
  if (state.all) return state;
  const ids = new Set(state.ids);
  for (const id of removedIds) ids.delete(id);
  return { ...state, ids };
}

/** Payload for `bulkAction`: the token when selecting everything, ids otherwise. */
export function bulkTarget(state: SelectionState): { asset_ids: string[]; selection_id: string | null } {
  return state.all
    ? { asset_ids: [], selection_id: state.all.selection_id }
    : { asset_ids: Array.from(state.ids), selection_id: null };
}

/** Leaving "select all" by editing it keeps every loaded id selected. */
function materialize(state: SelectionState, loadedIds: readonly string[]): Set<string> {
  return state.all ? new Set(loadedIds) : new Set(state.ids);
}
