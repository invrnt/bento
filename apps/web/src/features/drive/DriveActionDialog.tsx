import { FolderInput, FolderPlus, Images, PencilLine } from "lucide-react";

import type { DriveApi } from "../../api/drive";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Dialog } from "../../components/Dialog";
import { Input } from "../../components/Input";
import type { MessageKey } from "../../i18n/dictionary";
import { t } from "../../i18n/dictionary";
import { dragItemFromEntry, movableItems } from "./dragMove";
import { movingEntries } from "./driveBrowserModel";
import { FolderPicker } from "./FolderPicker";
import type { DriveActionDialog as DriveActionDialogState } from "./useDriveActionDialog";

type DriveActionDialogProps = {
  api: DriveApi;
  /** Ancestors of the open folder, opened in the folder picker. */
  currentPath: string[];
  dialog: DriveActionDialogState;
};

/** Rename, new folder, new album, move and bulk move: one dialog whose fields follow the pending action. */
export function DriveActionDialog({ api, currentPath, dialog }: DriveActionDialogProps) {
  const { action, error, moveTarget, onOpenChange, setMoveTarget, setValue, submit, value } = dialog;
  if (!action) {
    return null;
  }

  const isBulkMove = action.type === "bulk-move";
  const moving = movingEntries(action);
  const movingItems = moving?.map(dragItemFromEntry) ?? [];
  const canMove = moveTarget !== null && movableItems(movingItems, moveTarget.id, moveTarget.path).length > 0;
  const titleKey: MessageKey =
    action.type === "create-folder"
      ? "drive.dialog.createFolderTitle"
      : action.type === "create-album"
        ? "albums.createLabel"
        : action.type === "rename"
          ? "drive.dialog.renameTitle"
          : isBulkMove
            ? "drive.dialog.bulkMoveTitle"
            : "drive.dialog.moveTitle";
  const icon =
    action.type === "create-folder" ? (
      <FolderPlus />
    ) : action.type === "create-album" ? (
      <Images />
    ) : action.type === "rename" ? (
      <PencilLine />
    ) : (
      <FolderInput />
    );
  const description =
    action.type === "bulk-move"
      ? `${action.entries.length} ${t(action.entries.length === 1 ? "drive.count.one" : "drive.count.many")}`
      : action.type === "move" || action.type === "create-album"
        ? action.entry.name
        : action.type === "create-folder"
          ? action.parentName
          : undefined;
  const namesItem = action.type === "rename" || action.type === "create-folder" || action.type === "create-album";

  return (
    <Dialog
      actions={
        <>
          <Button onClick={() => onOpenChange(false)} variant="ghost">
            {t("drive.dialog.cancel")}
          </Button>
          <Button disabled={moving ? !canMove : false} form="drive-action-form" type="submit" variant="primary">
            {moving ? t("drive.dialog.moveHere") : t("drive.dialog.save")}
          </Button>
        </>
      }
      description={description}
      icon={icon}
      onOpenChange={onOpenChange}
      open
      title={t(titleKey)}
    >
      <form className="grid gap-3" id="drive-action-form" onSubmit={(event) => void submit(event)}>
        {namesItem ? (
          <Input
            data-autofocus
            label={t("drive.dialog.nameLabel")}
            onChange={(event) => setValue(event.currentTarget.value)}
            onFocus={(event) => {
              const input = event.currentTarget;
              const dot = action.type === "rename" && action.entry.kind === "asset" ? input.value.lastIndexOf(".") : -1;
              input.setSelectionRange(0, dot > 0 ? dot : input.value.length);
            }}
            value={value}
          />
        ) : null}
        {moving ? (
          <FolderPicker
            api={api}
            disabledIds={new Set(movingItems.filter((item) => item.kind === "folder").map((item) => item.id))}
            initialOpenIds={currentPath}
            label={t("drive.dialog.moveDestination")}
            onChange={setMoveTarget}
            onConfirm={() => (document.getElementById("drive-action-form") as HTMLFormElement | null)?.requestSubmit()}
            selectedId={moveTarget?.id}
          />
        ) : null}
        {error ? (
          <Callout role="alert" tone="danger">
            {error}
          </Callout>
        ) : null}
      </form>
    </Dialog>
  );
}
