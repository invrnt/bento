import type { DragEvent } from "react";
import { useEffect, useRef, useState } from "react";

import type { DriveEntry, DriveEntryKind } from "./driveModel";

/** An entry being dragged to another folder. `parentId` is `undefined` when its location is unknown (search). */
export type DriveDragItem = {
  /** It is a result of another space than the one on screen. */
  elsewhere?: true;
  id: string;
  kind: DriveEntryKind;
  name: string;
  parentId?: string | null;
};

/** Marks Bento's own drags so the upload drop zone ignores them. */
export const driveDragType = "application/x-bento-drive-items";

const springOpenDelayMs = 700;

// One drag runs at a time; `dragover` cannot read `dataTransfer` data, so the items live here.
let activeItems: DriveDragItem[] | null = null;

export function dragItemFromEntry(entry: DriveEntry): DriveDragItem {
  const parentId = entry.kind === "folder" ? entry.folder?.parent_id : entry.asset?.folder_id;
  return { id: entry.id, kind: entry.kind, name: entry.name, parentId };
}

export function startDriveDrag(event: DragEvent<HTMLElement>, items: DriveDragItem[], label?: string): void {
  activeItems = items;
  event.dataTransfer.effectAllowed = "move";
  // Firefox only starts a drag that carries data.
  event.dataTransfer.setData(driveDragType, items.map((item) => item.id).join("\n"));
  if (label && items.length > 1) {
    setCountDragImage(event.dataTransfer, label);
  }
}

export function endDriveDrag(): void {
  activeItems = null;
}

export function isDriveDragActive(): boolean {
  return activeItems !== null;
}

/**
 * Items that can actually move into `targetId`: not already there, and no folder into itself or its
 * descendants. `targetPath` is the target plus every known ancestor.
 */
export function movableItems(
  items: DriveDragItem[],
  targetId: string | null,
  targetPath: readonly string[],
): DriveDragItem[] {
  return items.filter(
    (item) => item.parentId !== targetId && !(item.kind === "folder" && targetPath.includes(item.id)),
  );
}

type FolderDropTargetOptions = {
  /** Disables the target (e.g. while it represents the folder being dragged). */
  disabled?: boolean;
  onDrop: (items: DriveDragItem[]) => void;
  /** Called after hovering a moment, to expand a collapsed tree node. */
  onSpringOpen?: () => void;
  targetId: string | null;
  targetPath: readonly string[];
};

export function useFolderDropTarget({ disabled, onDrop, onSpringOpen, targetId, targetPath }: FolderDropTargetOptions) {
  const [over, setOver] = useState(false);
  const timerRef = useRef<number | null>(null);

  function clearTimer() {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }

  useEffect(
    () => () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
    },
    [],
  );

  function leave() {
    clearTimer();
    setOver(false);
  }

  return {
    over,
    props: {
      onDragLeave: (event: DragEvent<HTMLElement>) => {
        if (!activeItems || event.currentTarget.contains(event.relatedTarget as Node | null)) {
          return;
        }
        leave();
      },
      onDragOver: (event: DragEvent<HTMLElement>) => {
        if (!activeItems) {
          return;
        }
        event.stopPropagation();
        if (disabled || movableItems(activeItems, targetId, targetPath).length === 0) {
          event.dataTransfer.dropEffect = "none";
          if (over) {
            leave();
          }
          return;
        }
        event.preventDefault();
        event.dataTransfer.dropEffect = "move";
        if (!over) {
          setOver(true);
        }
        if (onSpringOpen && timerRef.current === null) {
          timerRef.current = window.setTimeout(() => {
            timerRef.current = null;
            onSpringOpen();
          }, springOpenDelayMs);
        }
      },
      onDrop: (event: DragEvent<HTMLElement>) => {
        const items = activeItems;
        if (!items) {
          return;
        }
        event.preventDefault();
        event.stopPropagation();
        leave();
        endDriveDrag();
        const movable = disabled ? [] : movableItems(items, targetId, targetPath);
        if (movable.length > 0) {
          onDrop(movable);
        }
      },
    },
  };
}

function setCountDragImage(dataTransfer: DataTransfer, label: string) {
  if (typeof dataTransfer.setDragImage !== "function") {
    return;
  }
  const badge = document.createElement("div");
  badge.textContent = label;
  badge.style.cssText =
    "position:fixed;top:-1000px;left:-1000px;padding:6px 12px;border-radius:9999px;font:500 13px system-ui,sans-serif;" +
    "background:var(--color-accent,#2563eb);color:var(--color-on-accent,#fff);box-shadow:0 4px 12px rgb(0 0 0/.25)";
  document.body.append(badge);
  dataTransfer.setDragImage(badge, -8, -8);
  window.setTimeout(() => badge.remove(), 0);
}

/** The entries of the drag in progress, if it is one of Bento's own Drive drags (`dragover` cannot read them). */
export function activeDriveDragItems(): readonly DriveDragItem[] | null {
  return activeItems;
}
