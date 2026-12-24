import { Copy, FolderSymlink, Undo2 } from "lucide-react";
import type { ReactNode } from "react";
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { personalSpaceId } from "../../../api/spaces";
import type { MenuItem } from "../../../components/Menu";
import { t } from "../../../i18n/dictionary";
import { formatMessage } from "../../../lib/format";
import { useCurrentSpace } from "../SpaceContext";
import { isMissingKeys, spaceName } from "../spaceModel";
import { spacesStore } from "../spacesStore";
import { RecentTransfersDialog } from "./RecentTransfersDialog";
import type { TransferDraft } from "./TransferDialog";
import { TransferDialog } from "./TransferDialog";
import { TransferTray } from "./TransferTray";
import { canUndo } from "./transferActions";
import type { TransferMode, TransferSelection } from "./transferModel";
import { selectionCount, spaceNames } from "./transferModel";
import type { TransfersStore } from "./transfersStore";
import { transfersStore } from "./transfersStore";

export type { TransferSelection } from "./transferModel";

export type SpaceTransfers = {
  /** The hook's dialogs (who will see it, which folder) and the progress cards; the page renders them once. */
  dialogs: ReactNode;
  /** "Copiar a Familia" and "Mover a Familia" for menus and selection bars, and "Deshacer movimientos…" while there is one. */
  itemsFor: (selection: TransferSelection) => MenuItem[];
};

const subscribeToNothing = () => () => undefined;

/**
 * Copying and moving to another space, for the menus and selection bars of Fotos and Drive. `onDone` runs when a copy, a
 * move or an undo that changed the space on screen ends. What is running lives in `transfersStore`, not in the page.
 */
export function useSpaceTransfers({
  onDone,
  store = transfersStore,
}: {
  onDone: () => void;
  store?: TransfersStore;
}): SpaceTransfers {
  const current = useCurrentSpace();
  const { enabled, id: currentId, shared, sharedSpaces } = current;
  const state = useSyncExternalStore(enabled ? store.subscribe : subscribeToNothing, store.getSnapshot);
  const [draft, setDraft] = useState<TransferDraft | null>(null);
  const [recentOpen, setRecentOpen] = useState(false);
  const [started, setStarted] = useState(0);
  const onDoneRef = useRef(onDone);
  onDoneRef.current = onDone;

  useEffect(() => {
    if (!enabled) return;
    return store.onSettled((transfer) => {
      if (transfer.source_space_id === currentId || transfer.target_space_id === currentId) onDoneRef.current();
    });
  }, [currentId, enabled, store]);

  if (!enabled) return { dialogs: null, itemsFor: () => [] };

  // The ended spaces have a name too, for what was sent to them.
  const nameOf = spaceNames([...sharedSpaces, ...(spacesStore.getSnapshot().data?.spaces ?? [])]);
  const targets = [
    ...(currentId === personalSpaceId ? [] : [{ id: personalSpaceId, label: t("spaces.personal") }]),
    ...sharedSpaces
      .filter((space) => space.id !== currentId && !space.leaving && !space.deleting)
      .map((space) => ({ id: space.id, label: spaceName(space) })),
  ];

  function itemsFor(selection: TransferSelection): MenuItem[] {
    const open = (mode: TransferMode, targetId: string) => () =>
      setDraft({ mode, selection, sourceId: currentId, targetId });
    const icons = { copy: <Copy />, move: <FolderSymlink /> };
    const entry = (mode: TransferMode): MenuItem => {
      // Moving changes this space, and without its keys nothing here can change.
      const disabled = mode === "move" && shared !== null && isMissingKeys(shared);
      const base = { disabled, icon: icons[mode], id: `space-${mode}` };
      if (targets.length > 1) {
        return {
          ...base,
          items: targets.map((target) => ({
            disabled,
            id: target.id,
            label: target.label,
            onSelect: open(mode, target.id),
          })),
          label: t(mode === "move" ? "spaceTransfers.move.elsewhere" : "spaceTransfers.copy.elsewhere"),
        };
      }
      const [target] = targets;
      const label =
        target.id === personalSpaceId
          ? t(mode === "move" ? "spaceTransfers.move.personal" : "spaceTransfers.copy.personal")
          : formatMessage(mode === "move" ? "spaceTransfers.move.to" : "spaceTransfers.copy.to", {
              space: target.label,
            });
      return { ...base, label, onSelect: open(mode, target.id) };
    };
    // A move can be undone also when no other space is left to send anything to.
    const sends = targets.length > 0 && selectionCount(selection) > 0 ? [entry("copy"), entry("move")] : [];
    const undoItem: MenuItem = {
      icon: <Undo2 />,
      id: "space-recent",
      label: t("spaceTransfers.recent.menu"),
      onSelect: () => setRecentOpen(true),
    };
    return [...sends, ...(state.recent.some(canUndo) ? [undoItem] : [])];
  }

  const dialogs = (
    <>
      {draft ? (
        <TransferDialog
          draft={draft}
          nameOf={nameOf}
          onClose={() => setDraft(null)}
          onStarted={() => {
            draft.selection.onStarted?.();
            setStarted((count) => count + 1);
          }}
          store={store}
        />
      ) : null}
      <RecentTransfersDialog
        nameOf={nameOf}
        onClose={() => setRecentOpen(false)}
        open={recentOpen}
        store={store}
        transfers={state.recent}
      />
      <TransferTray
        currentSpaceId={currentId}
        nameOf={nameOf}
        started={started}
        store={store}
        transfers={state.followed}
      />
    </>
  );
  return { dialogs, itemsFor };
}
