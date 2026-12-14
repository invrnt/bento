import type { FocusEvent, RefObject } from "react";
import { useEffect, useRef, useState } from "react";

import { gridMetrics } from "../../components/VirtualGrid";
import { entryKey } from "./driveBrowserModel";
import type { DriveEntry } from "./driveModel";
import type { DriveLayout } from "./explorer/types";

export type UseDriveFocusOptions = {
  /** The entries wrapper; its first child is the virtualized scroll container. */
  areaRef: RefObject<HTMLDivElement | null>;
  gridLayout: { gap: number; minColumnWidth: number; rowHeight: number };
  /** An entry key to reveal (focus and select) once the first listing holds it. */
  initialReveal?: string | null;
  layout: DriveLayout;
  listRowHeight: number;
  /** An entry focused after it arrived through `focusWhenListed` with a Quick Look id. */
  openQuickLook: (assetId: string) => void;
  /** Selects an entry that arrived through `focusWhenListed` with `select`. */
  select: (entry: DriveEntry, index: number) => void;
  visibleEntries: DriveEntry[];
};

export type DriveFocus = {
  /** Grid columns at the current width (1 in the details view). */
  columns: () => number;
  /** Scrolls the virtualized listing so `index` renders, then focuses its open button. */
  focusAt: (index: number) => void;
  /** The entry the keyboard last focused (the details pane shows it when nothing is selected). */
  focusedKey: string | null;
  /** The entry `target` belongs to (else the focused element's); -1 for none. */
  focusedIndex: (target: EventTarget | null) => number;
  /**
   * Focuses `key` once a listing that holds it arrives (the folder we came from, a recent file, a search result's
   * location), and may open it in Quick Look or select it.
   */
  focusWhenListed: (key: string, then?: PendingAction) => void;
  /** `onFocusCapture` for the entries wrapper: remembers the focused entry. */
  onFocusCapture: (event: FocusEvent<HTMLElement>) => void;
};

type PendingAction = { quickLookAssetId?: string; select?: boolean };

/** Keyboard focus inside the virtualized grid or details list (`data-entry-index` buttons). */
export function useDriveFocus({
  areaRef,
  gridLayout,
  initialReveal,
  layout,
  listRowHeight,
  openQuickLook,
  select,
  visibleEntries,
}: UseDriveFocusOptions): DriveFocus {
  const [focusedKey, setFocusedKey] = useState<string | null>(null);
  const pendingRef = useRef<({ key: string } & PendingAction) | null>(
    initialReveal ? { key: initialReveal, select: true } : null,
  );

  function scroller(): HTMLElement | null {
    const first = areaRef.current?.firstElementChild;
    return first instanceof HTMLElement ? first : null;
  }

  function columns(): number {
    const element = scroller();
    if (layout === "list" || !element) {
      return 1;
    }
    return gridMetrics(element.clientWidth, gridLayout.gap, gridLayout.minColumnWidth).columns;
  }

  function focusAt(index: number) {
    const element = scroller();
    if (element) {
      const top =
        layout === "grid"
          ? Math.floor(index / columns()) * (gridLayout.rowHeight + gridLayout.gap)
          : index * listRowHeight;
      const height = layout === "grid" ? gridLayout.rowHeight : listRowHeight;
      if (top < element.scrollTop) {
        element.scrollTop = top;
      } else if (top + height > element.scrollTop + element.clientHeight) {
        element.scrollTop = top + height - element.clientHeight;
      }
    }
    let attempts = 0;
    const tryFocus = () => {
      const button = areaRef.current?.querySelector<HTMLElement>(`[data-entry-index="${index}"]`);
      if (button) {
        button.focus();
      } else if (attempts < 10) {
        attempts += 1;
        window.requestAnimationFrame(tryFocus);
      }
    };
    tryFocus();
  }

  function focusedIndex(target: EventTarget | null): number {
    const origin = target instanceof Element && target !== document.body ? target : document.activeElement;
    const button = origin instanceof Element ? origin.closest<HTMLElement>("[data-entry-index]") : null;
    return button && areaRef.current?.contains(button) ? Number(button.dataset.entryIndex) : -1;
  }

  // A pending entry (after going up a level, a recent file or a search result's location) gets focus once it is listed.
  useEffect(() => {
    const pending = pendingRef.current;
    if (!pending) {
      return;
    }
    const index = visibleEntries.findIndex((entry) => entryKey(entry) === pending.key);
    if (index >= 0) {
      pendingRef.current = null;
      if (pending.select) {
        select(visibleEntries[index], index);
      }
      focusAt(index);
      if (pending.quickLookAssetId) {
        openQuickLook(pending.quickLookAssetId);
      }
    }
  });

  return {
    columns,
    focusAt,
    focusedIndex,
    focusedKey,
    focusWhenListed: (key, then) => {
      pendingRef.current = { key, ...then };
    },
    onFocusCapture: (event) => {
      const button = event.target instanceof Element ? event.target.closest<HTMLElement>("[data-entry-index]") : null;
      const entry = button ? visibleEntries[Number(button.dataset.entryIndex)] : undefined;
      if (entry) {
        setFocusedKey(entryKey(entry));
      }
    },
  };
}
