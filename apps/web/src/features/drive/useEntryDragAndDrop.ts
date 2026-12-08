import type { DragEvent } from "react";

import { formatMessage } from "../../lib/format";
import { endDriveDrag, startDriveDrag, useFolderDropTarget } from "./dragMove";
import type { EntryHandlers } from "./driveHandlers";
import type { DriveEntry } from "./driveModel";

/** Every entry can be dragged; folders also take drops. */
export function useEntryDragAndDrop(entry: DriveEntry, handlers: EntryHandlers) {
  const isFolder = entry.kind === "folder";
  const drop = useFolderDropTarget({
    disabled: !isFolder,
    onDrop: (items) => handlers.moveInto(items, { id: entry.id, name: entry.name }),
    targetId: entry.id,
    targetPath: [...handlers.folderPath, entry.id],
  });

  return {
    over: drop.over,
    props: {
      ...(isFolder ? drop.props : {}),
      "data-drop-target": drop.over ? "" : undefined,
      draggable: true,
      onDragEnd: endDriveDrag,
      onDragStart: (event: DragEvent<HTMLElement>) => {
        const items = handlers.dragItems(entry);
        startDriveDrag(event, items, formatMessage("drive.move.dragCount", { count: items.length }));
      },
    },
  };
}
