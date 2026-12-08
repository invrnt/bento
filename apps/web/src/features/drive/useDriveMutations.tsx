import { FolderInput } from "lucide-react";

import type { DriveApi, DriveBreadcrumb } from "../../api/drive";
import type { PhotosApi } from "../../api/photos";
import { showToast } from "../../components/Toast";
import type { MessageKey } from "../../i18n/dictionary";
import { t } from "../../i18n/dictionary";
import { formatPlural } from "../../lib/format";
import { errorCode } from "../onboarding/apiErrors";
import { deleteWithUndo } from "../trash/undoableDelete";
import { settleMoves, trashDriveEntries } from "./bulkOperations";
import type { DriveDragItem } from "./dragMove";
import type { DriveEntry } from "./driveModel";

export type UseDriveMutationsOptions = {
  api: DriveApi;
  breadcrumbs: DriveBreadcrumb[];
  /** Re-runs the listing through the reload key only. */
  bumpReloadKey: () => void;
  clearSelection: () => void;
  copyToClipboard: (text: string) => Promise<boolean>;
  navigate: (folderId: string | null) => void;
  photosApi: Pick<PhotosApi, "toggleFavorite">;
  reload: () => Promise<void>;
  restoreFromTrash: (ids: string[]) => Promise<unknown>;
};

export type DriveMutations = {
  copyWithToast: (text: string, successKey: MessageKey) => Promise<void>;
  /** Drag and drop or the Move dialog: runs at once and offers "Deshacer", which puts every item back. */
  moveItems: (items: DriveDragItem[], target: { id: string | null; name: string }) => Promise<void>;
  /** Deleting a folder on the open path (tree or breadcrumb) first steps up to its parent. */
  removeEntry: (entry: DriveEntry) => Promise<void>;
  /** Reversible: moves to trash at once and offers "Deshacer" instead of asking first. */
  removeEntries: (targets: DriveEntry[]) => Promise<void>;
  toggleFavorite: (entry: DriveEntry) => Promise<void>;
};

/** Moves, deletes, favorites and copies, each confirmed (and, where possible, undone) through a toast. */
export function useDriveMutations({
  api,
  breadcrumbs,
  bumpReloadKey,
  clearSelection,
  copyToClipboard,
  navigate,
  photosApi,
  reload,
  restoreFromTrash,
}: UseDriveMutationsOptions): DriveMutations {
  async function moveItems(items: DriveDragItem[], target: { id: string | null; name: string }) {
    clearSelection();
    const { errors, moved } = await settleMoves(api, items, target.id);

    if (moved.length > 0) {
      await reload();
      const canUndo = moved.every((item) => item.parentId !== undefined);
      showToast({
        action: canUndo ? { label: t("drive.move.undo"), onAction: () => undoMove(moved), undo: true } : undefined,
        icon: <FolderInput />,
        message: formatPlural(
          moved.length,
          { one: "drive.move.done.one", other: "drive.move.done.other" },
          { folder: target.name, name: moved[0].name },
        ),
      });
    }

    if (errors.length > 0) {
      showToast({
        message: errors.some((error) => errorCode(error) === "invalid_folder_move")
          ? t("drive.move.invalid")
          : moved.length === 0
            ? t("drive.move.failed")
            : formatPlural(errors.length, { one: "drive.move.failedSome.one", other: "drive.move.failedSome.other" }),
        tone: "danger",
      });
    }
  }

  async function undoMove(moved: DriveDragItem[]) {
    const byParent = new Map<string | null, DriveDragItem[]>();
    for (const item of moved) {
      const parentId = item.parentId ?? null;
      byParent.set(parentId, [...(byParent.get(parentId) ?? []), item]);
    }
    const results = await Promise.all(Array.from(byParent, ([parentId, group]) => settleMoves(api, group, parentId)));
    await reload();
    showToast(
      results.some((result) => result.errors.length > 0)
        ? { message: t("drive.move.undoFailed"), tone: "danger" }
        : { message: t("drive.move.undone"), tone: "success" },
    );
  }

  async function removeEntries(targets: DriveEntry[]) {
    await deleteWithUndo({
      onChange: reload,
      perform: () => trashDriveEntries(api, targets),
      restore: restoreFromTrash,
    });
  }

  async function removeEntry(entry: DriveEntry) {
    const pathIndex = entry.kind === "folder" ? breadcrumbs.findIndex((item) => item.folder_id === entry.id) : -1;
    if (pathIndex <= 0) {
      await removeEntries([entry]);
      return;
    }
    navigate(breadcrumbs[pathIndex - 1].folder_id);
    await deleteWithUndo({
      // The listing re-fetches the new folder through the reload key (a refetch here would read the old one).
      onChange: bumpReloadKey,
      perform: () => trashDriveEntries(api, [entry]),
      restore: restoreFromTrash,
    });
  }

  async function toggleFavorite(entry: DriveEntry) {
    const favorite = entry.asset?.favorite !== true;
    try {
      await photosApi.toggleFavorite(entry.id, favorite);
      showToast({ message: t(favorite ? "drive.menu.favorited" : "drive.menu.unfavorited"), tone: "success" });
      await reload();
    } catch {
      showToast({ message: t("drive.error.action"), tone: "danger" });
    }
  }

  async function copyWithToast(text: string, successKey: MessageKey) {
    const copied = await copyToClipboard(text);
    showToast(
      copied ? { message: t(successKey), tone: "success" } : { message: t("drive.menu.copyFailed"), tone: "danger" },
    );
  }

  return { copyWithToast, moveItems, removeEntries, removeEntry, toggleFavorite };
}
