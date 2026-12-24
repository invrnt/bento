import type { SpaceTransfer } from "../../../api/spaces";
import type { ToastAction } from "../../../components/Toast";
import { showToast } from "../../../components/Toast";
import { t } from "../../../i18n/dictionary";
import { navigateToSpace } from "../../../lib/navigation";
import { spacesStore } from "../spacesStore";
import { spaceNames, transferErrorText, transferPhase, transferProblems, transferTitle } from "./transferModel";
import type { TransfersStore } from "./transfersStore";

export async function undoTransfer(store: TransfersStore, id: string): Promise<void> {
  try {
    await store.undo(id);
  } catch (error) {
    showToast({ message: transferErrorText(error), tone: "danger" });
  }
}

export async function cancelTransfer(store: TransfersStore, id: string): Promise<void> {
  try {
    await store.cancel(id);
  } catch (error) {
    showToast({ message: transferErrorText(error), tone: "danger" });
  }
}

export function openTransfer(store: TransfersStore, transfer: SpaceTransfer): void {
  navigateToSpace(transfer.target_space_id, store.hrefOf(transfer.id));
}

/** Only a move offers it: undoing a copy would be deleting it. While files are being copied there is "Cancelar". */
export function canUndo(transfer: SpaceTransfer): boolean {
  const phase = transferPhase(transfer);
  return transfer.mode === "move" && transfer.undoable && phase !== "copying" && phase !== "cancelling";
}

/** Something of it is in the target space. */
export function canOpen(transfer: SpaceTransfer): boolean {
  return transfer.done > 0 && (transferPhase(transfer) === "completed" || transferPhase(transfer) === "cancelled");
}

/** Tells how a transfer ended on a page that has no card for it. */
export function announceTransfer(transfer: SpaceTransfer, store: TransfersStore): void {
  const title = transferTitle(transfer, spaceNames(spacesStore.getSnapshot().data?.spaces ?? []));
  const { summary } = transferProblems(transfer);
  let action: ToastAction | undefined;
  if (canUndo(transfer)) {
    action = { label: t("spaceTransfers.undo"), onAction: () => undoTransfer(store, transfer.id), undo: true };
  } else if (canOpen(transfer)) {
    action = { label: t("spaceTransfers.open"), onAction: () => openTransfer(store, transfer) };
  }
  showToast({
    action,
    message: summary.length > 0 ? `${title.replace(/\.$/, "")}. ${summary.join(" ")}` : title,
    tone: transferPhase(transfer) === "failed" ? "danger" : summary.length > 0 ? "neutral" : "success",
  });
}
