import type { RefObject } from "react";
import { useMemo, useRef, useState } from "react";

import { downloadableDriveEntries } from "./bulkOperations";
import type { LayoutMode } from "./driveBrowserModel";
import { entryKey, gridMarqueeLayout, listMarqueeLayout } from "./driveBrowserModel";
import type { DriveEntry } from "./driveModel";
import { useMarqueeSelection } from "./useMarqueeSelection";

export type DriveSelection = {
  allVisibleSelected: boolean;
  /** The wrapper the marquee measures; its first child must be the scroll container. */
  areaRef: RefObject<HTMLDivElement | null>;
  clear: () => void;
  downloadableEntries: DriveEntry[];
  isSelected: (entry: DriveEntry) => boolean;
  marquee: ReturnType<typeof useMarqueeSelection>;
  selectAll: () => void;
  selectedEntries: DriveEntry[];
  selectedKeys: Set<string>;
  /** Some entry is selected: cards show their checkboxes and the selection bar is up. */
  selectionMode: boolean;
  someVisibleSelected: boolean;
  toggle: (entry: DriveEntry) => void;
  toggleAllVisible: () => void;
};

/** Which visible entries are selected: checkboxes, select all and the rubber-band marquee. */
export function useDriveSelection(visibleEntries: DriveEntry[], layout: LayoutMode): DriveSelection {
  const [selectedKeys, setSelectedKeys] = useState<Set<string>>(new Set());
  const areaRef = useRef<HTMLDivElement | null>(null);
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

  function clear() {
    setSelectedKeys(new Set());
  }

  const marquee = useMarqueeSelection(areaRef, {
    count: visibleEntries.length,
    layout: layout === "grid" ? gridMarqueeLayout : listMarqueeLayout,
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
    areaRef,
    clear,
    downloadableEntries,
    isSelected: (entry) => selectedKeys.has(entryKey(entry)),
    marquee,
    selectAll: () => setSelectedKeys(new Set(visibleEntries.map(entryKey))),
    selectedEntries,
    selectedKeys,
    selectionMode: selectedEntries.length > 0,
    someVisibleSelected,
    toggle,
    toggleAllVisible: () => setSelectedKeys(allVisibleSelected ? new Set() : new Set(visibleEntries.map(entryKey))),
  };
}
