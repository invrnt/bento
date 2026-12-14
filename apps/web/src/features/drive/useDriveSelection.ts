import type { RefObject } from "react";
import { useMemo, useRef, useState } from "react";

import { checkRange } from "../../lib/checkRange";
import { downloadableDriveEntries } from "./bulkOperations";
import { entryKey } from "./driveBrowserModel";
import type { DriveEntry } from "./driveModel";
import type { MarqueeLayout } from "./marquee";
import { useMarqueeSelection } from "./useMarqueeSelection";

export type DriveSelection = {
  allVisibleSelected: boolean;
  /** Shift+click and Shift+arrows extend from here; -1 until an entry is focused, clicked or toggled. */
  anchorRef: RefObject<number>;
  /**
   * Checkbox click: toggles `entry` and anchors Shift ranges at `index`. With Shift (and an anchor) the visible
   * entries from the anchor to `index` all take the clicked box's new state; the rest of the selection stays.
   */
  check: (entry: DriveEntry, index: number, shift: boolean) => void;
  /** The wrapper the marquee measures; its first child must be the scroll container. */
  areaRef: RefObject<HTMLDivElement | null>;
  clear: () => void;
  downloadableEntries: DriveEntry[];
  isSelected: (entry: DriveEntry) => boolean;
  marquee: ReturnType<typeof useMarqueeSelection>;
  selectAll: () => void;
  /** Selects the visible entries from `from` to `to` (either order), replacing the selection. */
  selectRange: (from: number, to: number) => void;
  selectedEntries: DriveEntry[];
  /** Selects `entry` alone and anchors Shift ranges at `index`. */
  selectOnly: (entry: DriveEntry, index: number) => void;
  selectedKeys: Set<string>;
  /** Some entry is selected: cards show their checkboxes and the selection bar is up. */
  selectionMode: boolean;
  someVisibleSelected: boolean;
  toggle: (entry: DriveEntry) => void;
  toggleAllVisible: () => void;
};

/** Which visible entries are selected: checkboxes, Mod/Shift+click, select all and the rubber-band marquee. */
export function useDriveSelection(visibleEntries: DriveEntry[], layout: MarqueeLayout): DriveSelection {
  const [selectedKeys, setSelectedKeys] = useState<Set<string>>(new Set());
  const areaRef = useRef<HTMLDivElement | null>(null);
  const anchorRef = useRef(-1);
  const marqueeBaseRef = useRef<{ before: Set<string>; kept: Set<string> }>({ before: new Set(), kept: new Set() });

  const selectedEntries = useMemo(
    () => visibleEntries.filter((entry) => selectedKeys.has(entryKey(entry))),
    [selectedKeys, visibleEntries],
  );
  const downloadableEntries = useMemo(() => downloadableDriveEntries(selectedEntries), [selectedEntries]);
  const allVisibleSelected = visibleEntries.length > 0 && selectedEntries.length === visibleEntries.length;
  const someVisibleSelected = selectedEntries.length > 0 && !allVisibleSelected;

  function toggle(entry: DriveEntry) {
    setSelectedKeys((current) => {
      const next = new Set(current);
      const key = entryKey(entry);
      if (next.has(key)) {
        next.delete(key);
      } else {
        next.add(key);
      }
      return next;
    });
  }

  function check(entry: DriveEntry, index: number, shift: boolean) {
    const anchor = anchorRef.current;
    if (!shift || anchor < 0 || anchor >= visibleEntries.length || anchor === index) {
      anchorRef.current = index;
      toggle(entry);
      return;
    }
    setSelectedKeys((current) => checkRange(current, visibleEntries.map(entryKey), anchor, index));
  }

  function clear() {
    setSelectedKeys(new Set());
  }

  const marquee = useMarqueeSelection(areaRef, {
    count: visibleEntries.length,
    layout,
    onBegin: (additive) => {
      marqueeBaseRef.current = { before: selectedKeys, kept: additive ? selectedKeys : new Set() };
    },
    onCancel: () => setSelectedKeys(marqueeBaseRef.current.before),
    onChange: (indexes) => {
      const next = new Set(marqueeBaseRef.current.kept);
      for (const index of indexes) {
        next.add(entryKey(visibleEntries[index]));
      }
      setSelectedKeys(next);
    },
    onClickEmpty: clear,
  });

  return {
    allVisibleSelected,
    anchorRef,
    areaRef,
    check,
    clear,
    downloadableEntries,
    isSelected: (entry) => selectedKeys.has(entryKey(entry)),
    marquee,
    selectAll: () => setSelectedKeys(new Set(visibleEntries.map(entryKey))),
    selectRange: (from, to) => {
      const [start, end] = from <= to ? [from, to] : [to, from];
      setSelectedKeys(new Set(visibleEntries.slice(start, end + 1).map(entryKey)));
    },
    selectedEntries,
    selectOnly: (entry, index) => {
      anchorRef.current = index;
      setSelectedKeys(new Set([entryKey(entry)]));
    },
    selectedKeys,
    selectionMode: selectedEntries.length > 0,
    someVisibleSelected,
    toggle,
    toggleAllVisible: () => setSelectedKeys(allVisibleSelected ? new Set() : new Set(visibleEntries.map(entryKey))),
  };
}
