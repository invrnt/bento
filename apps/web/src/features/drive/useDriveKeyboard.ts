import type { RefObject } from "react";
import { useEffect, useRef } from "react";

import { hasModifier, isOverlayOpen, matchesShortcut, shouldIgnoreShortcut } from "../../lib/shortcuts";
import type { ShortcutDefinition } from "../shortcuts/catalog";
import { driveShortcuts } from "../shortcuts/catalog";

/** What the Drive keyboard can do. `index` is the focused entry, or -1 when focus is not on an entry. */
export type DriveKeyboardCommands = {
  /** Alt+← / Alt+→: false lets the key through (the browser's own history handles it). */
  back: () => boolean;
  forward: () => boolean;
  /** Mod+L: false lets the key through. */
  editPath: () => boolean;
  toggleDetails: () => void;
  /** Shift+click and Shift+arrows extend from here; -1 until an entry is focused, clicked or toggled. */
  anchorRef: RefObject<number>;
  /** The open-entry buttons live here; arrows, letters and entry commands only act when focus is inside (or nowhere). */
  areaRef: RefObject<HTMLElement | null>;
  clearSelection: () => boolean;
  columns: () => number;
  count: number;
  cut: (index: number) => void;
  focusIndex: (index: number) => void;
  focusSearch: () => void;
  /** The entry `target` belongs to (the event's target, else the focused element); -1 for none. */
  focusedIndex: (target: EventTarget | null) => number;
  nameAt: (index: number) => string;
  newFolder: () => void;
  parent: () => boolean;
  paste: () => boolean;
  remove: (index: number) => void;
  rename: (index: number) => void;
  /** Every Drive shortcut stays inside this element (or applies when focus is nowhere). */
  rootRef: RefObject<HTMLElement | null>;
  selectAll: () => void;
  selectRange: (from: number, to: number) => void;
  toggleAt: (index: number) => void;
  toggleView: () => void;
  upload: () => void;
};

const typeAheadResetMs = 900;

/** File-explorer keys for the Drive listing. See docs/design/keyboard-shortcuts.md. */
export function useDriveKeyboard(commands: DriveKeyboardCommands) {
  const commandsRef = useRef(commands);
  commandsRef.current = commands;
  const typeAheadRef = useRef({ at: 0, text: "" });

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      const c = commandsRef.current;
      if (shouldIgnoreShortcut(event) || isOverlayOpen()) {
        return;
      }
      const target = event.target;
      const nowhere = target === document.body || target === document.documentElement || target === null;
      const inRoot = nowhere || (target instanceof Node && c.rootRef.current?.contains(target) === true);
      if (!inRoot) {
        return;
      }
      const onEntries = nowhere || (target instanceof Node && c.areaRef.current?.contains(target) === true);
      const focused = c.focusedIndex(target);
      const is = (shortcut: ShortcutDefinition) => shortcut.keys.some((keys) => matchesShortcut(event, keys));
      const handled = () => event.preventDefault();

      if (is(driveShortcuts.selectAll)) {
        handled();
        c.selectAll();
      } else if (is(driveShortcuts.clear)) {
        if (c.clearSelection()) handled();
      } else if (is(driveShortcuts.newFolder)) {
        handled();
        c.newFolder();
      } else if (is(driveShortcuts.upload)) {
        handled();
        c.upload();
      } else if (is(driveShortcuts.view)) {
        handled();
        c.toggleView();
      } else if (is(driveShortcuts.search)) {
        handled();
        c.focusSearch();
      } else if (is(driveShortcuts.back)) {
        if (c.back()) handled();
      } else if (is(driveShortcuts.forward)) {
        if (c.forward()) handled();
      } else if (is(driveShortcuts.editPath)) {
        if (c.editPath()) handled();
      } else if (is(driveShortcuts.details)) {
        handled();
        c.toggleDetails();
      } else if (is(driveShortcuts.paste)) {
        if (c.paste()) handled();
      } else if (is(driveShortcuts.parent) && (onEntries || event.altKey)) {
        if (c.parent()) handled();
      } else if (!onEntries) {
        return;
      } else if (is(driveShortcuts.rename)) {
        handled();
        c.rename(focused);
      } else if (is(driveShortcuts.delete)) {
        handled();
        c.remove(focused);
      } else if (is(driveShortcuts.cut)) {
        handled();
        c.cut(focused);
      } else if (matchesShortcut(event, "Mod+Space")) {
        if (focused >= 0) {
          handled();
          c.anchorRef.current = focused;
          c.toggleAt(focused);
        }
      } else if (!event.altKey && !hasModifier(event) && isNavigationKey(event.key)) {
        handled();
        moveFocus(c, event.key, focused, event.shiftKey);
      } else if (!event.altKey && !hasModifier(event) && !event.shiftKey && isTypeAheadKey(event.key)) {
        handled();
        typeAhead(c, typeAheadRef.current, event.key, focused);
      }
    }

    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, []);
}

function isNavigationKey(key: string): boolean {
  return ["ArrowDown", "ArrowLeft", "ArrowRight", "ArrowUp", "End", "Home"].includes(key);
}

function isTypeAheadKey(key: string): boolean {
  return key.length === 1 && /[\p{L}\p{N}]/u.test(key);
}

/** Next index for a navigation key in a grid of `columns` (1 for the list); -1 when there is nothing to focus. */
export function nextIndex(key: string, index: number, count: number, columns: number): number {
  if (count === 0) return -1;
  if (index < 0) return key === "End" ? count - 1 : 0;
  const last = count - 1;
  switch (key) {
    case "Home":
      return 0;
    case "End":
      return last;
    case "ArrowLeft":
      return Math.max(0, index - 1);
    case "ArrowRight":
      return Math.min(last, index + 1);
    case "ArrowUp":
      return index - columns >= 0 ? index - columns : index;
    case "ArrowDown": {
      if (index + columns <= last) return index + columns;
      // A shorter last row: go to its last entry, unless already on the last row.
      const nextRowStart = (Math.floor(index / columns) + 1) * columns;
      return nextRowStart <= last ? last : index;
    }
    default:
      return index;
  }
}

function moveFocus(c: DriveKeyboardCommands, key: string, focused: number, extend: boolean) {
  const next = nextIndex(key, focused, c.count, c.columns());
  if (next < 0) return;
  if (extend) {
    if (c.anchorRef.current < 0) c.anchorRef.current = focused >= 0 ? focused : next;
    c.selectRange(c.anchorRef.current, next);
  } else {
    c.anchorRef.current = next;
  }
  c.focusIndex(next);
}

/** Explorer type-ahead: letters typed quickly form a prefix; repeating one letter cycles through its matches. */
function typeAhead(c: DriveKeyboardCommands, state: { at: number; text: string }, key: string, focused: number) {
  const now = Date.now();
  const typed = now - state.at > typeAheadResetMs ? key : state.text + key;
  state.at = now;
  state.text = typed;
  const needle = normalizeName(typed);
  const cycling = [...needle].every((character) => character === needle[0]);
  const prefix = cycling ? needle[0] : needle;
  const start = cycling ? focused + 1 : Math.max(focused, 0);
  for (let step = 0; step < c.count; step += 1) {
    const index = (start + step) % c.count;
    if (normalizeName(c.nameAt(index)).startsWith(prefix)) {
      c.anchorRef.current = index;
      c.focusIndex(index);
      return;
    }
  }
}

function normalizeName(value: string): string {
  return value.normalize("NFD").replace(/\p{M}/gu, "").toLocaleLowerCase();
}
