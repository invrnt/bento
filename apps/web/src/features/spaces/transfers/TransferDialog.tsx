import { Copy, Eye, FolderSymlink } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { personalSpaceId } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { Checkbox } from "../../../components/Checkbox";
import { Dialog } from "../../../components/Dialog";
import { showToast } from "../../../components/Toast";
import { t } from "../../../i18n/dictionary";
import { formatCount, formatMessage, formatPlural } from "../../../lib/format";
import { splitSpacePath } from "../../../lib/spacePath";
import { drivePath } from "../../drive/driveLocation";
import { FolderPicker } from "../../drive/FolderPicker";
import { spaceApis } from "../spaceApis";
import type { NameOf, TransferMode, TransferSelection } from "./transferModel";
import { selectionCount, selectionRequest, transferErrorText } from "./transferModel";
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
  const [folderId, setFolderId] = useState<string | null>(null);
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const open = useRef(true);
  const noteId = useId();

  useEffect(() => {
    open.current = true;
    return () => {
      open.current = false;
    };
  }, []);

  const move = mode === "move";
  const count = selectionCount(selection);
  const names = { source: nameOf(sourceId), space: nameOf(targetId) };

  async function send() {
    if (sending) return;
    setSending(true);
    setError(null);
    const target = choosing ? folderId : null;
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

  return (
    <Dialog
      actions={
        <>
          <Button onClick={onClose} variant="ghost">
            {t("spaceTransfers.cancel")}
          </Button>
          <Button
            aria-describedby={noteId}
            data-autofocus
            loading={sending}
            onClick={() => void send()}
            variant="primary"
          >
            {t(move ? "spaceTransfers.dialog.startMove" : "spaceTransfers.dialog.startCopy")}
          </Button>
        </>
      }
      icon={move ? <FolderSymlink /> : <Copy />}
      onOpenChange={(next) => !next && onClose()}
      open
      title={formatPlural(
        count,
        move
          ? { one: "spaceTransfers.dialog.moveTitle.one", other: "spaceTransfers.dialog.moveTitle.other" }
          : { one: "spaceTransfers.dialog.copyTitle.one", other: "spaceTransfers.dialog.copyTitle.other" },
        { count: formatCount(count), space: names.space },
      )}
    >
      <div className="grid gap-4">
        <div className="grid gap-3" id={noteId}>
          {targetId === personalSpaceId ? null : (
            <Callout icon={<Eye />} tone="info">
              {formatMessage("spaceTransfers.dialog.visible", { space: names.space })}
            </Callout>
          )}
          <p>
            {formatMessage(move ? "spaceTransfers.dialog.moveBody" : "spaceTransfers.dialog.copyBody", names)}
            {move && sourceId !== personalSpaceId
              ? ` ${formatMessage("spaceTransfers.dialog.moveFromShared", { source: names.source })}`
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
          <FolderPicker
            api={spaceApis(targetId).drive}
            disabledIds={noFolders}
            initialOpenIds={[]}
            label={formatMessage("spaceTransfers.dialog.folderLabel", { space: names.space })}
            onChange={(target) => setFolderId(target.id)}
            selectedId={folderId}
          />
        ) : null}
        {error ? (
          <Callout role="alert" tone="danger">
            {error}
          </Callout>
        ) : null}
      </div>
    </Dialog>
  );
}
