import type { ReactNode } from "react";
import type { MenuItem } from "../../../components/Menu";

/** What to copy or move, all of it from the space on screen. */
export type TransferSelection = { assetIds: string[]; folderIds: string[] };

export type SpaceTransfers = {
  /** The hook's dialogs (who will see it, which folder); the page renders them once. */
  dialogs: ReactNode;
  /**
   * "Copiar a Familia" and "Mover a Familia" for menus and selection bars. Empty when there is nowhere to send it, or
   * when `selection` is null: "select all" of a timeline is a server-side selection, with no list of ids.
   */
  itemsFor: (selection: TransferSelection | null) => MenuItem[];
};

const nothing: SpaceTransfers = { dialogs: null, itemsFor: () => [] };

/**
 * Copying and moving to another space, for the menus and selection bars of Fotos and Drive. `onDone` runs when items
 * left this space or came back (a move, its undo). Placeholder of the frame (Stage 37): it offers nothing yet.
 */
export function useSpaceTransfers(_options: { onDone: () => void }): SpaceTransfers {
  return nothing;
}
