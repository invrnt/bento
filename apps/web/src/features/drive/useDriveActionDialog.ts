import type { FormEvent } from "react";
import { useCallback, useState } from "react";

import type { Album, AlbumsApi } from "../../api/albums";
import type { DriveApi } from "../../api/drive";
import { t } from "../../i18n/dictionary";
import { dragItemFromEntry } from "./dragMove";
import type { PendingAction } from "./driveBrowserModel";
import { movingEntries } from "./driveBrowserModel";
import type { DriveEntry } from "./driveModel";
import type { FolderPickerTarget } from "./FolderPicker";
import type { DriveMutations } from "./useDriveMutations";

export type UseDriveActionDialogOptions = {
  addToAlbum: (entry: DriveEntry, album: Album) => Promise<void>;
  albumCreated: (album: Album) => void;
  albumsApi: Pick<AlbumsApi, "createAlbum">;
  api: DriveApi;
  /** The open folder: where "Nueva carpeta" creates by default. */
  folderId: string | null;
  moveItems: DriveMutations["moveItems"];
  reload: () => Promise<void>;
};

export type DriveActionDialog = {
  action: PendingAction | null;
  error: string | null;
  moveTarget: FolderPickerTarget | null;
  /** Closing the dialog drops the action and its error. */
  onOpenChange: (open: boolean) => void;
  open: (action: PendingAction) => void;
  /** The header's "Nueva carpeta": a create-folder dialog in the open folder. */
  openCreateFolder: () => void;
  setMoveTarget: (target: FolderPickerTarget) => void;
  setValue: (value: string) => void;
  submit: (event: FormEvent<HTMLFormElement>) => Promise<void>;
  value: string;
};

/** The rename, new folder, new album and move dialogs: which one is open, its fields and its submit. */
export function useDriveActionDialog({
  addToAlbum,
  albumCreated,
  albumsApi,
  api,
  folderId,
  moveItems,
  reload,
}: UseDriveActionDialogOptions): DriveActionDialog {
  const [action, setAction] = useState<PendingAction | null>(null);
  const [value, setValue] = useState("");
  const [moveTarget, setMoveTarget] = useState<FolderPickerTarget | null>(null);
  const [error, setError] = useState<string | null>(null);

  const onOpenChange = useCallback((open: boolean) => {
    if (!open) {
      setAction(null);
      setError(null);
    }
  }, []);

  function open(next: PendingAction) {
    setAction(next);
    setError(null);
    setMoveTarget(null);
    if (next.type === "rename") {
      setValue(next.entry.name);
    } else {
      setValue("");
    }
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();

    if (!action) {
      return;
    }

    const name = value.trim();
    setError(null);

    try {
      if (action.type === "rename") {
        if (!name) {
          setError(t("drive.validation.nameRequired"));
          return;
        }
        if (action.entry.kind === "folder") {
          await api.renameFolder({ folderId: action.entry.id, name });
        } else {
          await api.renameAsset({ assetId: action.entry.id, name });
        }
      }

      if (action.type === "create-folder") {
        if (!name) {
          setError(t("drive.validation.nameRequired"));
          return;
        }
        await api.createFolder({
          name,
          parentId: action.parentId === undefined ? folderId : action.parentId,
        });
      }

      if (action.type === "create-album") {
        if (!name) {
          setError(t("drive.validation.nameRequired"));
          return;
        }
        const album = await albumsApi.createAlbum(name);
        setAction(null);
        albumCreated(album);
        await addToAlbum(action.entry, album);
        return;
      }

      const moving = movingEntries(action);
      if (moving) {
        if (!moveTarget) {
          return;
        }
        // Same path as drag and drop: the result (and "Deshacer") arrives as a toast.
        setAction(null);
        await moveItems(moving.map(dragItemFromEntry), moveTarget);
        return;
      }

      setAction(null);
      await reload();
    } catch (submitError) {
      setError(submitError instanceof Error ? submitError.message : t("drive.error.action"));
    }
  }

  return {
    action,
    error,
    moveTarget,
    onOpenChange,
    open,
    openCreateFolder: () => {
      setValue("");
      setAction({ type: "create-folder" });
    },
    setMoveTarget,
    setValue,
    submit,
    value,
  };
}
