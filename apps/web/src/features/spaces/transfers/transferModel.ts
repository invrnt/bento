import type { Space, SpaceTransfer, SpaceTransferRequest } from "../../../api/spaces";
import { personalSpaceId } from "../../../api/spaces";
import type { MessageKey } from "../../../i18n/dictionary";
import { t } from "../../../i18n/dictionary";
import { formatCount, formatMessage, formatPlural } from "../../../lib/format";
import { apiErrorBody } from "../../onboarding/apiErrors";
import { spaceName } from "../spaceModel";

export type TransferMode = SpaceTransfer["mode"];

/** What to copy or move, all of it from the space on screen: what was picked, or a selection the engine holds. */
export type TransferSelection = {
  /** The transfer was accepted; the page may let the selection go. */
  onStarted?: () => void;
} & ({ assetIds: string[]; folderIds: string[] } | { count: number; selectionId: string });

/** The most ids one request may name, and the most items of a selection. The engine says them again when it refuses. */
const maxIds = 2_000;
const maxItems = 50_000;

export function selectionCount(selection: TransferSelection): number {
  return "selectionId" in selection ? selection.count : selection.assetIds.length + selection.folderIds.length;
}

/** "2 elementos y 1 carpeta". Only the folders are known as such: a selection the engine holds has none. */
export function selectionText(selection: TransferSelection): string {
  const folders = selectionFolders(selection);
  const items = selectionCount(selection) - folders;
  const itemsText = formatPlural(
    items,
    { one: "spaceTransfers.what.items.one", other: "spaceTransfers.what.items.other" },
    { count: formatCount(items) },
  );
  if (folders === 0) return itemsText;
  const foldersText = formatPlural(
    folders,
    { one: "spaceTransfers.what.folders.one", other: "spaceTransfers.what.folders.other" },
    { count: formatCount(folders) },
  );
  if (items === 0) return foldersText;
  return formatMessage("spaceTransfers.what.both", { folders: foldersText, items: itemsText });
}

export function selectionFolders(selection: TransferSelection): number {
  return "selectionId" in selection ? 0 : selection.folderIds.length;
}

/** The engine takes ids or a selection, never both. */
export function selectionRequest(
  selection: TransferSelection,
): Pick<SpaceTransferRequest, "asset_ids" | "folder_ids" | "selection_id"> {
  if ("selectionId" in selection) return { selection_id: selection.selectionId };
  return { asset_ids: selection.assetIds, folder_ids: selection.folderIds };
}

export type NameOf = (spaceId: string) => string;

/** How the texts call each space: "tu espacio" for the personal one, in the middle of a sentence. */
export function spaceNames(spaces: Space[]): NameOf {
  return (spaceId) => {
    if (spaceId === personalSpaceId) return t("spaceTransfers.personalName");
    const space = spaces.find((candidate) => candidate.id === spaceId);
    return space ? spaceName(space) : t("spaces.unnamed");
  };
}

export type TransferPhase =
  | "copying"
  /** A move whose copies are all there: the originals wait for the upload to end. */
  | "uploading"
  | "cancelling"
  | "undoing"
  | "completed"
  | "failed"
  | "cancelled"
  | "undone";

export function transferPhase(transfer: SpaceTransfer): TransferPhase {
  const { cancelled, copied, failed, mode, state, total, undone_at } = transfer;
  if (state !== "running") {
    if (undone_at) return "undone";
    return cancelled > 0 ? "cancelled" : state;
  }
  if (undone_at) return "undoing";
  if (cancelled > 0) return "cancelling";
  return mode === "move" && copied > 0 && copied + failed >= total ? "uploading" : "copying";
}

/** How many an undo put back. What had not left and what stayed in the target are not among them. */
export function returnedCount(transfer: SpaceTransfer): number {
  return Math.max(0, transfer.total - transfer.failed - transfer.cancelled);
}

export type TransferOutcome = "running" | "good" | "partial" | "bad";

/** How it went, for the icon of the card and the tone of the toast. */
export function transferOutcome(transfer: SpaceTransfer): TransferOutcome {
  const phase = transferPhase(transfer);
  if (transfer.state === "running") return "running";
  if (phase === "failed") return "bad";
  if (transfer.failed === 0) return phase === "cancelled" ? "partial" : "good";
  return phase === "undone" && returnedCount(transfer) === 0 ? "bad" : "partial";
}

export function transferTitle(transfer: SpaceTransfer, nameOf: NameOf): string {
  const names = { source: nameOf(transfer.source_space_id), space: nameOf(transfer.target_space_id) };
  const move = transfer.mode === "move";
  switch (transferPhase(transfer)) {
    case "copying":
      if (transfer.total === 0) {
        return formatMessage(move ? "spaceTransfers.title.moving.empty" : "spaceTransfers.title.copying.empty", {
          space: names.space,
        });
      }
      return formatPlural(
        transfer.total,
        move
          ? { one: "spaceTransfers.title.moving.one", other: "spaceTransfers.title.moving.other" }
          : { one: "spaceTransfers.title.copying.one", other: "spaceTransfers.title.copying.other" },
        { count: formatCount(transfer.total), space: names.space },
      );
    case "uploading":
      return formatMessage("spaceTransfers.title.uploading", { space: names.space });
    case "cancelling":
      return t("spaceTransfers.title.cancelling");
    case "undoing":
      return t("spaceTransfers.title.undoing");
    case "undone":
      return undoneTitle(transfer, names.source);
    case "failed":
      return formatMessage(move ? "spaceTransfers.title.failed.move" : "spaceTransfers.title.failed.copy", {
        space: names.space,
      });
    case "cancelled":
      if (transfer.done === 0) return formatMessage("spaceTransfers.title.cancelled.none", { space: names.space });
      return formatPlural(
        transfer.done,
        { one: "spaceTransfers.title.cancelled.one", other: "spaceTransfers.title.cancelled.other" },
        { count: formatCount(transfer.done), space: names.space },
      );
    case "completed":
      // Folders with nothing in them: they went, but there is no file to count nor to put back.
      if (transfer.total === 0) {
        return formatMessage(move ? "spaceTransfers.title.moved.empty" : "spaceTransfers.title.copied.empty", {
          space: names.space,
        });
      }
      return formatPlural(
        transfer.done,
        move
          ? { one: "spaceTransfers.title.moved.one", other: "spaceTransfers.title.moved.other" }
          : { one: "spaceTransfers.title.copied.one", other: "spaceTransfers.title.copied.other" },
        { count: formatCount(transfer.done), space: names.space },
      );
  }
}

function undoneTitle(transfer: SpaceTransfer, source: string): string {
  const returned = returnedCount(transfer);
  if (transfer.failed === 0) {
    return returned > 0
      ? formatMessage("spaceTransfers.title.undone", { source })
      : formatMessage("spaceTransfers.title.undone.untouched", { source });
  }
  if (returned === 0) return formatMessage("spaceTransfers.title.undone.none", { source });
  return formatPlural(
    returned,
    { one: "spaceTransfers.title.undone.some.one", other: "spaceTransfers.title.undone.some.other" },
    { count: formatCount(returned), source },
  );
}

/** What to expect while it runs; null once it ended. */
export function transferHint(transfer: SpaceTransfer, nameOf: NameOf): string | null {
  const hints: Partial<Record<TransferPhase, MessageKey>> = {
    cancelling: "spaceTransfers.detail.cancelling",
    copying: transfer.mode === "move" ? "spaceTransfers.detail.backgroundMove" : "spaceTransfers.detail.background",
    undoing: "spaceTransfers.detail.undoing",
    uploading: "spaceTransfers.detail.uploading",
  };
  const hint = hints[transferPhase(transfer)];
  return hint ? formatMessage(hint, { space: nameOf(transfer.target_space_id) }) : null;
}

/** 0–100 while files are being copied or uploaded; null when nothing honest can be said (an undo, a cancel). */
export function transferPercent(transfer: SpaceTransfer): number | null {
  const phase = transferPhase(transfer);
  if (transfer.total <= 0 || (phase !== "copying" && phase !== "uploading")) return null;
  const passed = phase === "copying" ? transfer.copied : transfer.done;
  return Math.min(100, ((passed + transfer.failed) / transfer.total) * 100);
}

/** What did not go through: counts first, then why. Empty when all of it did. */
export function transferProblems(transfer: SpaceTransfer): { reasons: string[]; summary: string[] } {
  const summary: string[] = [];
  const undone = transfer.undone_at !== null;
  if (transfer.failed > 0) {
    summary.push(
      formatPlural(
        transfer.failed,
        undone
          ? { one: "spaceTransfers.detail.undoFailed.one", other: "spaceTransfers.detail.undoFailed.other" }
          : { one: "spaceTransfers.detail.failed.one", other: "spaceTransfers.detail.failed.other" },
        { count: formatCount(transfer.failed) },
      ),
    );
    if (!undone && originalsStay(transfer)) {
      summary.push(
        t(
          transfer.failed === 1
            ? "spaceTransfers.detail.originalStays.one"
            : "spaceTransfers.detail.originalStays.other",
        ),
      );
    }
  }
  if (transfer.cancelled > 0 && transfer.state !== "running" && !undone) {
    summary.push(
      formatPlural(
        transfer.cancelled,
        { one: "spaceTransfers.detail.skipped.one", other: "spaceTransfers.detail.skipped.other" },
        { count: formatCount(transfer.cancelled) },
      ),
    );
  }
  const counts = new Map<string, number>();
  for (const { code } of transfer.failures) {
    const reason = failureText(code);
    counts.set(reason, (counts.get(reason) ?? 0) + 1);
  }
  // The engine lists the first failures only: with more of them the numbers of each reason would be wrong.
  const all = transfer.failures.length >= transfer.failed;
  const reasons = [...counts].map(([reason, count]) =>
    all && counts.size > 1
      ? formatMessage("spaceTransfers.failure.counted", { count: formatCount(count), reason })
      : reason,
  );
  return { reasons, summary };
}

/** The failures after which nobody can say that the original is where it was. */
const originalLost: ReadonlySet<string> = new Set(["asset_not_found", "space_not_found"]);

function originalsStay({ failed, failures }: SpaceTransfer): boolean {
  // With more failures than the engine lists, the others could be anything.
  return failures.length >= failed && !failures.some(({ code }) => originalLost.has(code));
}

const failureKeys: Record<string, MessageKey> = {
  asset_not_found: "spaceTransfers.failure.notFound",
  disk_full: "spaceTransfers.failure.diskFull",
  integrity_failed: "spaceTransfers.failure.unreadable",
  space_not_found: "spaceTransfers.failure.spaceGone",
  space_not_ready: "spaceTransfers.failure.notReady",
  space_transfer_copy_gone: "spaceTransfers.failure.copyGone",
  space_transfer_copy_unverified: "spaceTransfers.failure.copyUnverified",
  space_transfer_upload_failed: "spaceTransfers.failure.upload",
  storage_unavailable: "spaceTransfers.failure.unreadable",
};

function failureText(code: string): string {
  return t(failureKeys[code] ?? "spaceTransfers.failure.generic");
}

const errorKeys: Record<string, MessageKey> = {
  asset_not_found: "spaceTransfers.error.assetGone",
  disk_full: "spaceTransfers.error.diskFull",
  folder_not_found: "spaceTransfers.error.folderGone",
  network_error: "spaceTransfers.error.network",
  selection_not_found: "spaceTransfers.error.expired",
  space_mismatch: "spaceTransfers.error.mismatch",
  space_not_found: "spaceTransfers.error.spaceGone",
  space_not_ready: "spaceTransfers.error.notReady",
  space_purge_not_allowed: "spaceTransfers.error.notAllowed",
  space_transfer_not_found: "spaceTransfers.error.forgotten",
  spaces_disabled: "spaceTransfers.error.spaceGone",
};

/** Why a transfer, its cancel or its undo was refused. */
export function transferErrorText(error: unknown): string {
  const body = apiErrorBody(error);
  const details: Record<string, unknown> = { ...body?.details };
  const max = (fallback: number) => formatCount(typeof details.max === "number" ? details.max : fallback);
  if (body?.code === "validation_failed") {
    switch (details.reason) {
      case "too_many_items":
        return formatMessage("spaceTransfers.error.tooManyItems", { max: max(maxItems) });
      case "too_many_ids":
        return formatMessage("spaceTransfers.error.tooManyIds", { max: max(maxIds) });
      case "selection_and_ids":
        return t("spaceTransfers.error.mixedSelection");
      case "nothing_selected":
        return t("spaceTransfers.error.nothing");
      case "same_space":
        return t("spaceTransfers.error.sameSpace");
    }
  }
  return t(errorKeys[body?.code ?? ""] ?? "spaceTransfers.error.generic");
}
