import type { MouseEvent } from "react";

import type { DriveApi, DriveBreadcrumb } from "../../api/drive";
import type { MenuItem } from "../../components/Menu";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { formatMessage, formatNumber } from "../../lib/format";
import type { ShareTarget } from "../share/ShareToTelegramDialog";
import { downloadDriveEntries } from "./bulkOperations";
import { openEntry } from "./DriveEntryCards";
import type { DriveDragItem } from "./dragMove";
import { dragItemFromEntry } from "./dragMove";
import { breadcrumbFolderIds, entryKey, openInNewTab } from "./driveBrowserModel";
import { drivePath } from "./driveLocation";
import type { DriveMenuActions, DriveSelectionActions, FolderRef } from "./driveMenus";
import { driveEntryMenu, driveFolderMenu, driveSelectionMenu, isMediaEntry } from "./driveMenus";
import type { DriveEntry } from "./driveModel";
import type { QuickAccessState } from "./explorer/useQuickAccess";
import type { DriveActionDialog } from "./useDriveActionDialog";
import type { DriveAlbums } from "./useDriveAlbums";
import type { DriveMutations } from "./useDriveMutations";
import type { DriveSelection } from "./useDriveSelection";

/** Everything an item card can do; built once per render by `DriveBrowser`. */
export type EntryHandlers = DriveMenuActions & {
  /** Click: plain opens; Mod toggles the entry in the selection; Shift selects the range from the anchor. */
  activate: (entry: DriveEntry, index: number, event: MouseEvent<HTMLElement>) => void;
  /** Right-click title: the selection count when `entry` is part of a multi-selection. */
  contextHeading: (entry: DriveEntry) => string | undefined;
  /** Right-click entries: the whole selection when `entry` is part of a multi-selection. */
  contextItems: (entry: DriveEntry) => MenuItem[];
  /** What dragging `entry` carries: the whole selection when it is selected. */
  dragItems: (entry: DriveEntry) => DriveDragItem[];
  /** Ancestors of the listed folders, for refusing a drop of a folder into its own subtree. */
  folderPath: readonly string[];
  /** Fetches the albums once, for the "Añadir a álbum" submenu. */
  loadAlbums: () => void;
  moveInto: (items: DriveDragItem[], target: { id: string | null; name: string }) => void;
  /** Right-click outside the selection drops the selection; media entries also fetch the albums. */
  onContextOpen: (entry: DriveEntry) => void;
};

export type DriveHandlersInput = {
  albums: DriveAlbums;
  api: DriveApi;
  breadcrumbs: DriveBreadcrumb[];
  browserTabs: boolean;
  currentSpaceId?: string;
  /** The space on screen, for messages. */
  currentSpaceName?: string;
  /** Mod+X: marks entries to move with Mod+V into another folder. */
  cut: (entries: DriveEntry[]) => void;
  dialog: DriveActionDialog;
  /** A result of another space than the one on screen ("Todos mis espacios"). */
  isElsewhere?: (entry: DriveEntry) => boolean;
  mutations: DriveMutations;
  navigate: (folderId: string | null) => void;
  /** A search result's "Abrir ubicación": its folder opens with the entry focused and selected. */
  openLocation: (entry: DriveEntry) => void;
  openQuickLook: (id: string) => void;
  quickAccess: Pick<QuickAccessState, "isPinned" | "pin" | "unpin">;
  /** Inline in the listing when the entry is listed, else the rename dialog. */
  rename: (entry: DriveEntry) => void;
  selection: DriveSelection;
  share: (target: ShareTarget) => void;
  /** Search results come from many folders, so drops on them skip the ancestor check. */
  showingSearch: boolean;
  /** The space of a folder among the results of every space. */
  spaceOfFolder?: (folderId: string) => string | undefined;
  /** "Copiar a…" and "Mover a…" another space, for one entry or the selection. */
  transferItems?: (entries: DriveEntry[]) => MenuItem[];
};

export type DriveHandlers = {
  entryHandlers: EntryHandlers;
  folderMenu: (folder: FolderRef) => MenuItem[];
  menuActions: DriveMenuActions;
  selectionActions: DriveSelectionActions;
};

/** Wires the entry, selection, tree and breadcrumb menus (and the item cards) to the Drive hooks. */
export function buildDriveHandlers({
  albums,
  api,
  breadcrumbs,
  browserTabs,
  currentSpaceId,
  currentSpaceName,
  cut,
  dialog,
  isElsewhere,
  mutations,
  navigate,
  openLocation,
  openQuickLook,
  quickAccess,
  rename,
  selection,
  share,
  showingSearch,
  spaceOfFolder,
  transferItems,
}: DriveHandlersInput): DriveHandlers {
  const { selectedEntries, selectedKeys } = selection;
  const folderPath = (id: string) => drivePath(id, spaceOfFolder?.(id));

  /** Moving needs one space: a selection with results of others says so instead of failing halfway. */
  function inThisSpace(entries: DriveEntry[], run: () => void) {
    if (entries.some((entry) => isElsewhere?.(entry))) sayMixed();
    else run();
  }

  function sayMixed() {
    showToast({ message: formatMessage("spaces.mixed", { name: currentSpaceName ?? t("spaces.personal") }) });
  }

  function dragItem(entry: DriveEntry): DriveDragItem {
    return isElsewhere?.(entry) ? { ...dragItemFromEntry(entry), elsewhere: true } : dragItemFromEntry(entry);
  }

  const menuActions: DriveMenuActions = {
    addToAlbum: (entry, album) => void albums.addToAlbum(entry, album),
    albums: albums.albums,
    browserTabs,
    copyLink: (id) =>
      void mutations.copyWithToast(`${window.location.origin}${folderPath(id)}`, "drive.menu.linkCopied"),
    copyName: (entry) => void mutations.copyWithToast(entry.name, "drive.menu.nameCopied"),
    createAlbum: (entry) => dialog.open({ entry, type: "create-album" }),
    cut: (entry) => cut([entry]),
    createFolder: (parent: FolderRef) =>
      dialog.open({ parentId: parent.id, parentName: parent.name, type: "create-folder" }),
    delete: (entry) => void mutations.removeEntry(entry),
    download: (entry) => downloadDriveEntries(api, [entry]),
    isElsewhere,
    isPinned: quickAccess.isPinned,
    isSelected: selection.isSelected,
    move: (entry) => dialog.open({ entry, type: "move" }),
    navigate,
    openInNewTab: (id) => openInNewTab(folderPath(id)),
    openLocation,
    quickLook: (entry) => openQuickLook(entry.id),
    rename,
    share: (entry) => share({ id: entry.id, name: entry.name }),
    toggleFavorite: (entry) => void mutations.toggleFavorite(entry),
    togglePin: (folder) => void togglePin(quickAccess, folder),
    toggleSelection: selection.toggle,
    transferItems,
  };

  const selectionActions: DriveSelectionActions = {
    clear: selection.clear,
    cut: () => inThisSpace(selectedEntries, () => cut(selectedEntries)),
    delete: () => {
      selection.clear();
      void mutations.removeEntries(selectedEntries);
    },
    download: () => downloadDriveEntries(api, selectedEntries),
    move: () => inThisSpace(selectedEntries, () => dialog.open({ entries: selectedEntries, type: "bulk-move" })),
    transferItems,
  };

  const inMultiSelection = (entry: DriveEntry) => selectedEntries.length > 1 && selectedKeys.has(entryKey(entry));

  const entryHandlers: EntryHandlers = {
    ...menuActions,
    activate: (entry, index, event) => {
      if (event.metaKey || event.ctrlKey) {
        event.preventDefault();
        selection.anchorRef.current = index;
        selection.toggle(entry);
      } else if (event.shiftKey) {
        event.preventDefault();
        selection.selectRange(selection.anchorRef.current < 0 ? index : selection.anchorRef.current, index);
      } else {
        selection.anchorRef.current = index;
        openEntry(entry, entryHandlers);
      }
    },
    contextHeading: (entry) =>
      inMultiSelection(entry)
        ? formatMessage("drive.menu.selectionHeading", { count: formatNumber(selectedEntries.length) })
        : undefined,
    contextItems: (entry) =>
      inMultiSelection(entry)
        ? driveSelectionMenu(selectedEntries, selectionActions)
        : driveEntryMenu(entry, menuActions),
    dragItems: (entry) => (selectedKeys.has(entryKey(entry)) ? selectedEntries : [entry]).map(dragItem),
    folderPath: showingSearch ? [] : breadcrumbFolderIds(breadcrumbs),
    loadAlbums: albums.loadAlbums,
    moveInto: (items, target) => {
      const targetSpace = target.id === null ? undefined : spaceOfFolder?.(target.id);
      const otherSpace = targetSpace !== undefined && targetSpace !== currentSpaceId;
      if (otherSpace || items.some((item) => item.elsewhere)) sayMixed();
      else void mutations.moveItems(items, target);
    },
    onContextOpen: (entry) => {
      if (selectedKeys.size > 0 && !selectedKeys.has(entryKey(entry))) {
        selection.clear();
      }
      if (isMediaEntry(entry)) {
        albums.loadAlbums();
      }
    },
  };

  return {
    entryHandlers,
    folderMenu: (folder) => driveFolderMenu(folder, menuActions),
    menuActions,
    selectionActions,
  };
}

/** Pins or unpins a folder in "Fijadas"; a failure is a toast (the optimistic change rolls back). */
async function togglePin(
  quickAccess: Pick<QuickAccessState, "isPinned" | "pin" | "unpin">,
  folder: { id: string; name: string },
) {
  try {
    if (quickAccess.isPinned(folder.id)) {
      await quickAccess.unpin(folder.id);
    } else {
      await quickAccess.pin(folder);
    }
  } catch {
    showToast({ message: t("drive.error.action"), tone: "danger" });
  }
}
