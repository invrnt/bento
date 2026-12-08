import { useState } from "react";

import type { DriveApi } from "../../api/drive";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { entryKey } from "./driveBrowserModel";
import type { DriveEntry } from "./driveModel";

export type UseInlineRenameOptions = {
  api: Pick<DriveApi, "renameAsset" | "renameFolder">;
  /** Entries not in the listing (tree and breadcrumb folders) rename in the dialog. */
  openDialog: (entry: DriveEntry) => void;
  /** Gives focus back to the renamed entry once it is listed again. */
  refocus: (key: string) => void;
  reload: () => Promise<void>;
  visibleEntries: DriveEntry[];
};

export type InlineRename = {
  cancel: (entry: DriveEntry) => void;
  /** `entryKey` of the entry whose name is an editor, if any. */
  renamingKey: string | null;
  /** Leaves the editor without saving (another folder is shown). */
  reset: () => void;
  start: (entry: DriveEntry) => void;
  submit: (entry: DriveEntry, name: string) => Promise<void>;
};

/** F2 or "Cambiar nombre" on a listed entry: its name becomes an editor in the grid or details view. */
export function useInlineRename({
  api,
  openDialog,
  refocus,
  reload,
  visibleEntries,
}: UseInlineRenameOptions): InlineRename {
  const [renamingKey, setRenamingKey] = useState<string | null>(null);

  return {
    cancel: (entry) => {
      refocus(entryKey(entry));
      setRenamingKey(null);
    },
    renamingKey,
    reset: () => setRenamingKey(null),
    start: (entry) => {
      const key = entryKey(entry);
      if (visibleEntries.some((candidate) => entryKey(candidate) === key)) {
        setRenamingKey(key);
      } else {
        openDialog(entry);
      }
    },
    submit: async (entry, name) => {
      setRenamingKey(null);
      refocus(entryKey(entry));
      try {
        if (entry.kind === "folder") {
          await api.renameFolder({ folderId: entry.id, name });
        } else {
          await api.renameAsset({ assetId: entry.id, name });
        }
        await reload();
      } catch (error) {
        showToast({ message: error instanceof Error ? error.message : t("drive.error.action"), tone: "danger" });
      }
    },
  };
}
