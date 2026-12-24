import { ArchiveRestore, Trash2 } from "lucide-react";

import type { MenuItem } from "../../components/Menu";
import { t } from "../../i18n/dictionary";

export type TrashActionHandlers = {
  /** Missing when this person may not delete them forever. */
  onPurge?: () => void;
  onRestore: () => void;
};

/** Entries shared by a trash item's `…` menu and its right-click menu (one item or the whole selection). */
export function trashItemActions({ onPurge, onRestore }: TrashActionHandlers): MenuItem[] {
  return [
    { icon: <ArchiveRestore />, id: "restore", label: t("trash.restore"), onSelect: onRestore },
    ...(onPurge
      ? [
          {
            icon: <Trash2 />,
            id: "purge",
            label: t("trash.purge"),
            onSelect: onPurge,
            separatorBefore: true,
            tone: "danger" as const,
          },
        ]
      : []),
  ];
}

/** Right-click menu of the list background. */
export function trashListActions({ onEmpty }: { onEmpty: () => void }): MenuItem[] {
  return [{ icon: <Trash2 />, id: "empty", label: t("trash.emptyAction"), onSelect: onEmpty, tone: "danger" }];
}
