import { Scissors } from "lucide-react";
import { useMemo, useState } from "react";

import type { DriveBreadcrumb } from "../../api/drive";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { formatPlural } from "../../lib/format";
import { formatShortcut } from "../../lib/shortcuts";
import { driveShortcuts } from "../shortcuts/catalog";
import type { DriveDragItem } from "./dragMove";
import { dragItemFromEntry } from "./dragMove";
import type { DriveEntry } from "./driveModel";
import type { DriveMutations } from "./useDriveMutations";

export type UseDriveClipboardOptions = {
  breadcrumbs: DriveBreadcrumb[];
  folderId: string | null;
  moveItems: DriveMutations["moveItems"];
  showingSearch: boolean;
};

export type DriveClipboard = {
  /** Drops what was cut; false when nothing was. */
  clear: () => boolean;
  /** Mod+X: remembers the entries (shown dimmed) until they are pasted somewhere. */
  cut: (entries: DriveEntry[]) => void;
  cutItems: DriveDragItem[];
  /** `entryKey`s of the cut entries. */
  cutKeys: Set<string>;
  /** Mod+V or "Pegar aquí": moves what was cut into the open folder. False when there is nothing to paste. */
  paste: () => boolean;
};

/** Cut and paste between folders: a move that runs when pasted, with the move's own toast and "Deshacer". */
export function useDriveClipboard({
  breadcrumbs,
  folderId,
  moveItems,
  showingSearch,
}: UseDriveClipboardOptions): DriveClipboard {
  const [cutItems, setCutItems] = useState<DriveDragItem[]>([]);
  const cutKeys = useMemo(() => new Set(cutItems.map((item) => `${item.kind}:${item.id}`)), [cutItems]);

  function cut(entries: DriveEntry[]) {
    if (entries.length === 0) {
      return;
    }
    setCutItems(entries.map(dragItemFromEntry));
    showToast({
      icon: <Scissors />,
      message: formatPlural(
        entries.length,
        { one: "drive.cut.done.one", other: "drive.cut.done.other" },
        { name: entries[0].name, shortcut: formatShortcut(driveShortcuts.paste.keys[0]) },
      ),
    });
  }

  function paste(): boolean {
    if (cutItems.length === 0) {
      return false;
    }
    if (showingSearch) {
      showToast({ message: t("drive.paste.openFolder") });
      return true;
    }
    const items = cutItems.filter((item) => (item.parentId ?? null) !== folderId);
    setCutItems([]);
    if (items.length === 0) {
      showToast({ message: t("drive.paste.sameFolder") });
      return true;
    }
    const current = breadcrumbs[breadcrumbs.length - 1];
    void moveItems(items, { id: folderId, name: current?.name ?? t("drive.root") });
    return true;
  }

  return {
    clear: () => {
      if (cutItems.length === 0) {
        return false;
      }
      setCutItems([]);
      return true;
    },
    cut,
    cutItems,
    cutKeys,
    paste,
  };
}
