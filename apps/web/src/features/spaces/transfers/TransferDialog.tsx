import { Copy, Eye, FolderSymlink } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { personalSpaceId } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { Checkbox } from "../../../components/Checkbox";
import { Dialog } from "../../../components/Dialog";
import { showToast } from "../../../components/Toast";
import { t } from "../../../i18n/dictionary";
import { useBusyFocus } from "../../../lib/focus";
import { formatMessage, formatPlural } from "../../../lib/format";
import { splitSpacePath } from "../../../lib/spacePath";
import { drivePath } from "../../drive/driveLocation";
import { FolderPicker } from "../../drive/FolderPicker";
import { spaceApis } from "../spaceApis";
import type { NameOf, TransferMode, TransferSelection } from "./transferModel";
import { selectionFolders, selectionRequest, selectionText, transferErrorText } from "./transferModel";
import type { TransfersStore } from "./transfersStore";

/** What was asked for from a menu. The spaces are fixed here: a later change of space does not move them. */
export type TransferDraft = {
  mode: TransferMode;
  selection: TransferSelection;
  sourceId: string;
  targetId: string;
};

const noFolders: ReadonlySet<string> = new Set();

/** Says who will see it and where it goes before a copy or a move to another space starts. */
export function TransferDialog({
  draft,
  nameOf,
  onClose,
  onStarted,
  store,
}: {
  draft: TransferDraft;
  nameOf: NameOf;
  onClose: () => void;
  onStarted: () => void;
  store: TransfersStore;
}) {
  const { mode, selection, sourceId, targetId } = draft;
  const [choosing, setChoosing] = useState(false);
  /** The top of Drive is not a folder: with it the photos would go to their month, as with none. */
  const [folderId, setFolderId] = useState<string | undefined>(undefined);
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const open = useRef(true);
  const noteId = useId();
  const folderNoteId = useId();
  const { buttonRef, statusRef } = useBusyFocus(sending);

  useEffect(() => {
    open.current = true;
    return () => {
      open.current = false;
    };
  }, []);

  const move = mode === "move";
  const folders = selectionFolders(selection);
  // Files are what an undo puts back, and nobody knows here whether a folder has any.
  const onlyFolders = !("selectionId" in selection) && selection.assetIds.length === 0;
  // "El original" is for one file: a folder may have many inside.
  const count = !("selectionId" in selection) && folders === 0 && selection.assetIds.length === 1 ? 1 : 2;
  const needsFolder = choosing && folderId === undefined;
  const names = { source: nameOf(sourceId), space: nameOf(targetId) };

  async function send() {
    if (sending || needsFolder) return;
    setSending(true);
    setError(null);
    const target = choosing ? folderId : undefined;
    // Back to the section it was sent from; with a folder, to that folder.
    const section = splitSpacePath(window.location.pathname).pathname.startsWith("/drive") ? "/drive" : "/photos";
    try {
      await store.start(
        {
          ...selectionRequest(selection),
          mode,
          ...(target ? { target_folder_id: target } : {}),
          target_space_id: targetId,
        },
        { href: target ? drivePath(target, targetId) : section, sourceSpaceId: sourceId },
      );
      if (!open.current) return;
      onStarted();
      onClose();
    } catch (caught) {
      const message = transferErrorText(caught);
      if (!open.current) {
        showToast({ message, tone: "danger" });
        return;
      }
      setError(message);
      setSending(false);
    }
  }

  // Once it is sent, closing would look like cancelling: it waits for the answer, and the card offers the rest.
  function close() {
    if (!sending) onClose();
  }

  return (
    <Dialog
      actions={
        <>
          <Button disabled={sending} onClick={close} variant="ghost">
            {t("spaceTransfers.cancel")}
          </Button>
          <Button
            aria-describedby={needsFolder ? `${noteId} ${folderNoteId}` : noteId}
            data-autofocus
            disabled={needsFolder}
            loading={sending}
            onClick={() => void send()}
            ref={buttonRef}
            variant="primary"
          >
            {t(move ? "spaceTransfers.dialog.startMove" : "spaceTransfers.dialog.startCopy")}
          </Button>
        </>
      }
      icon={move ? <FolderSymlink /> : <Copy />}
      onOpenChange={(next) => !next && close()}
      open
      title={formatMessage(move ? "spaceTransfers.dialog.moveTitle" : "spaceTransfers.dialog.copyTitle", {
        space: names.space,
        what: selectionText(selection),
      })}
    >
      <div className="grid gap-4">
        <div className="grid gap-3" id={noteId}>
          {targetId === personalSpaceId ? null : (
            <Callout icon={<Eye />} tone="info">
              {formatPlural(
                count,
                { one: "spaceTransfers.dialog.visible.one", other: "spaceTransfers.dialog.visible.other" },
                { space: names.space },
              )}
            </Callout>
          )}
          {folders > 0 ? (
            <p>{t(folders === 1 ? "spaceTransfers.dialog.contents.one" : "spaceTransfers.dialog.contents.other")}</p>
          ) : null}
          <p>
            {move
              ? formatPlural(
                  count,
                  { one: "spaceTransfers.dialog.moveBody.one", other: "spaceTransfers.dialog.moveBody.other" },
                  names,
                )
              : formatMessage("spaceTransfers.dialog.copyBody", names)}
            {move
              ? ` ${t(onlyFolders ? "spaceTransfers.dialog.undoFolders" : "spaceTransfers.dialog.undoDays")}`
              : null}
            {move && sourceId !== personalSpaceId
              ? ` ${formatPlural(
                  count,
                  {
                    one: "spaceTransfers.dialog.moveFromShared.one",
                    other: "spaceTransfers.dialog.moveFromShared.other",
                  },
                  { source: names.source },
                )}`
              : null}
          </p>
        </div>
        <Checkbox
          checked={choosing}
          description={t("spaceTransfers.dialog.folderHint")}
          disabled={sending}
          label={t("spaceTransfers.dialog.folder")}
          onChange={(event) => setChoosing(event.target.checked)}
        />
        {choosing ? (
          <div className="grid gap-2">
            <FolderPicker
              api={spaceApis(targetId).drive}
              disabledIds={noFolders}
              initialOpenIds={[]}
              label={formatMessage("spaceTransfers.dialog.folderLabel", { space: names.space })}
              onChange={(target) => !sending && setFolderId(target.id ?? undefined)}
              selectedId={folderId}
            />
            <p className="text-sm" id={folderNoteId} role="status">
              {needsFolder ? t("spaceTransfers.dialog.folderNeeded") : null}
            </p>
          </div>
        ) : null}
        <div aria-live="polite">
          {sending ? (
            <p className="text-ink outline-none" ref={statusRef} tabIndex={-1}>
              {t("spaceTransfers.dialog.preparing")}
            </p>
          ) : null}
        </div>
        {error ? (
          <Callout role="alert" tone="danger">
            {error}
          </Callout>
        ) : null}
      </div>
    </Dialog>
  );
}
