import {
  Check,
  ClipboardPaste,
  Copy,
  Download,
  ExternalLink,
  Eye,
  FolderInput,
  FolderOpen,
  FolderPlus,
  FolderSearch,
  FolderUp,
  HardDrive,
  Images,
  LayoutGrid,
  Link,
  List,
  ListChecks,
  PencilLine,
  Pin,
  PinOff,
  Plus,
  RefreshCw,
  Scissors,
  Send,
  SquareCheck,
  SquareDashed,
  Star,
  StarOff,
  Trash2,
  Upload,
  X,
} from "lucide-react";

import type { Album } from "../../api/albums";
import { desktopBridge } from "../../api/settingsDesktop";
import type { MenuItem } from "../../components/Menu";
import { t } from "../../i18n/dictionary";
import { formatPlural } from "../../lib/format";
import { formatShortcut } from "../../lib/shortcuts";
import type { ShortcutDefinition } from "../shortcuts/catalog";
import { driveShortcuts } from "../shortcuts/catalog";
import { downloadableDriveEntries } from "./bulkOperations";
import type { DriveEntry } from "./driveModel";
import { getFileTypeKind } from "./fileType";

/** A folder of the tree or the breadcrumb; `id` null is Root. */
export type FolderRef = { id: string | null; name: string };

export type AlbumsMenuState = { status: "error" | "idle" | "loading" } | { albums: Album[]; status: "ready" };

/** What the entry, tree and breadcrumb menus can do; built once per render by `DriveBrowser`. */
export type DriveMenuActions = {
  addToAlbum: (entry: DriveEntry, album: Album) => void;
  albums: AlbumsMenuState;
  /** False in the desktop host, which refuses new windows (so tabs and links to them make no sense). */
  browserTabs: boolean;
  copyLink: (folderId: string) => void;
  copyName: (entry: DriveEntry) => void;
  createAlbum: (entry: DriveEntry) => void;
  createFolder: (parent: FolderRef) => void;
  /** Mod+X: marks the entry to move with Mod+V (or "Pegar aquí") in another folder. */
  cut: (entry: DriveEntry) => void;
  delete: (entry: DriveEntry) => void;
  download: (entry: DriveEntry) => void;
  /** Pinned in "Fijadas" (quick access). */
  isPinned: (folderId: string) => boolean;
  /** A result of another space ("Todos mis espacios"): it cannot be moved to a folder or album of this one. */
  isElsewhere?: (entry: DriveEntry) => boolean;
  isSelected: (entry: DriveEntry) => boolean;
  move: (entry: DriveEntry) => void;
  navigate: (folderId: string | null) => void;
  openInNewTab: (folderId: string) => void;
  /** Search results: opens the folder that holds the entry and selects it there. */
  openLocation: (entry: DriveEntry) => void;
  quickLook: (entry: DriveEntry) => void;
  rename: (entry: DriveEntry) => void;
  share: (entry: DriveEntry) => void;
  toggleFavorite: (entry: DriveEntry) => void;
  togglePin: (folder: { id: string; name: string }) => void;
  toggleSelection: (entry: DriveEntry) => void;
  /** "Copiar a…" and "Mover a…" another space. */
  transferItems?: (entries: DriveEntry[]) => MenuItem[];
};

export type DriveSelectionActions = {
  clear: () => void;
  cut: () => void;
  delete: () => void;
  download: () => void;
  move: () => void;
  transferItems?: (entries: DriveEntry[]) => MenuItem[];
};

export type DriveBackgroundActions = {
  allSelected: boolean;
  createFolder: () => void;
  hasEntries: boolean;
  layout: "grid" | "list";
  /** Entries cut with Mod+X, pasted (moved) into the open folder; null when nothing is cut. */
  paste: { count: number; run: () => void } | null;
  pickFiles: () => void;
  pickFolder: () => void;
  refresh: () => void;
  selectAll: () => void;
  setLayout: (layout: "grid" | "list") => void;
  uploading: boolean;
};

/** Menu hint for a catalog shortcut: its first key combination, as the keyboard prints it. */
export function shortcutHint(shortcut: ShortcutDefinition): string {
  return formatShortcut(shortcut.keys[0], { Delete: t("drive.menu.shortcutDelete") });
}

/** The desktop host exposes `window.bento` and denies `window.open`. */
export function supportsBrowserTabs(): boolean {
  return desktopBridge() === null;
}

/** Menu entries that need a folder or an album of the entry's own space, and so do not apply to another space's. */
const ownSpaceItems: ReadonlySet<string> = new Set(["album", "cut", "move"]);

/** A folder of the tree or the breadcrumb as an entry, so the entry dialogs and handlers apply to it. */
export function folderEntry(folder: { id: string; name: string }): DriveEntry {
  return { id: folder.id, kind: "folder", name: folder.name, updatedAt: "" };
}

/** Photos and videos share their asset id with Photos, so they can be favorites and go into albums. */
export function isMediaEntry(entry: DriveEntry): boolean {
  if (entry.kind !== "asset") {
    return false;
  }
  const kind = getFileTypeKind(entry.kind, entry.name, entry.mimeType);
  return kind === "image" || kind === "video";
}

/** Single-entry menu: the `…` button and the right click on an entry outside a multi-selection. */
export function driveEntryMenu(entry: DriveEntry, actions: DriveMenuActions): MenuItem[] {
  const items = entryMenuItems(entry, actions);
  return actions.isElsewhere?.(entry) ? items.filter((item) => !ownSpaceItems.has(item.id)) : items;
}

function entryMenuItems(entry: DriveEntry, actions: DriveMenuActions): MenuItem[] {
  const isFolder = entry.kind === "folder";
  const opening: MenuItem[] = isFolder
    ? [
        { icon: <FolderOpen />, id: "open", label: t("drive.action.open"), onSelect: () => actions.navigate(entry.id) },
        ...(actions.browserTabs
          ? [
              {
                icon: <ExternalLink />,
                id: "open-tab",
                label: t("drive.menu.openInNewTab"),
                onSelect: () => actions.openInNewTab(entry.id),
              },
            ]
          : []),
      ]
    : [
        { icon: <Eye />, id: "quicklook", label: t("quicklook.action"), onSelect: () => actions.quickLook(entry) },
        { icon: <Send />, id: "share", label: t("share.action"), onSelect: () => actions.share(entry) },
        {
          icon: <Download />,
          id: "download",
          label: t("drive.action.download"),
          onSelect: () => actions.download(entry),
        },
      ];
  // Search results know their folder: "Abrir ubicación" takes the user there, like a file manager.
  const location: MenuItem[] =
    entry.parentId === undefined
      ? []
      : [
          {
            icon: <FolderSearch />,
            id: "open-location",
            label: isFolder ? t("drive.menu.openFolderLocation") : t("drive.menu.openFileLocation"),
            onSelect: () => actions.openLocation(entry),
          },
        ];
  const favorite = entry.asset?.favorite === true;
  const media: MenuItem[] = isFolder
    ? [pinItem({ id: entry.id, name: entry.name }, actions, true)]
    : [
        {
          icon: favorite ? <StarOff /> : <Star />,
          id: "favorite",
          label: favorite ? t("photos.unfavorite") : t("photos.favorite"),
          onSelect: () => actions.toggleFavorite(entry),
          separatorBefore: true,
        },
        ...(isMediaEntry(entry)
          ? [{ icon: <Images />, id: "album", items: albumItems(entry, actions), label: t("photos.bulk.addToAlbum") }]
          : []),
      ];
  const selected = actions.isSelected(entry);

  return [
    ...opening,
    ...location,
    ...media,
    {
      icon: <Copy />,
      id: "copy-name",
      label: t("drive.menu.copyName"),
      onSelect: () => actions.copyName(entry),
      separatorBefore: true,
    },
    ...(isFolder && actions.browserTabs
      ? [
          {
            icon: <Link />,
            id: "copy-link",
            label: t("drive.menu.copyLink"),
            onSelect: () => actions.copyLink(entry.id),
          },
        ]
      : []),
    {
      icon: selected ? <SquareDashed /> : <SquareCheck />,
      id: "select",
      label: selected ? t("drive.menu.unselect") : t("drive.selection.select"),
      onSelect: () => actions.toggleSelection(entry),
    },
    {
      icon: <PencilLine />,
      id: "rename",
      label: t("drive.action.rename"),
      onSelect: () => actions.rename(entry),
      separatorBefore: true,
      shortcut: shortcutHint(driveShortcuts.rename),
    },
    {
      icon: <Scissors />,
      id: "cut",
      label: t("drive.menu.cut"),
      onSelect: () => actions.cut(entry),
      shortcut: shortcutHint(driveShortcuts.cut),
    },
    { icon: <FolderInput />, id: "move", label: t("drive.action.move"), onSelect: () => actions.move(entry) },
    ...(actions.transferItems?.([entry]) ?? []),
    {
      icon: <Trash2 />,
      id: "delete",
      label: t("drive.action.delete"),
      onSelect: () => actions.delete(entry),
      separatorBefore: true,
      shortcut: shortcutHint(driveShortcuts.delete),
      tone: "danger",
    },
  ];
}

function pinItem(folder: { id: string; name: string }, actions: DriveMenuActions, separatorBefore = false): MenuItem {
  const pinned = actions.isPinned(folder.id);
  return {
    icon: pinned ? <PinOff /> : <Pin />,
    id: "pin",
    label: pinned ? t("drive.menu.unpin") : t("drive.menu.pin"),
    onSelect: () => actions.togglePin(folder),
    separatorBefore,
  };
}

function albumItems(entry: DriveEntry, actions: DriveMenuActions): MenuItem[] {
  const state = actions.albums;
  const listed: MenuItem[] =
    state.status !== "ready"
      ? [
          {
            disabled: true,
            id: "albums-status",
            label: state.status === "error" ? t("albums.loadError") : t("albums.loading"),
          },
        ]
      : state.albums.length === 0
        ? [{ disabled: true, id: "albums-none", label: t("photos.bulk.noAlbums") }]
        : state.albums.map((album) => {
            const included = album.asset_ids.includes(entry.id);
            return {
              disabled: included,
              icon: included ? <Check /> : undefined,
              id: `album-${album.id}`,
              label: album.title,
              onSelect: () => actions.addToAlbum(entry, album),
            };
          });

  return [
    ...listed,
    {
      icon: <Plus />,
      id: "new-album",
      label: t("drive.menu.newAlbum"),
      onSelect: () => actions.createAlbum(entry),
      separatorBefore: true,
    },
  ];
}

/** Right click on an entry that is part of a multi-selection: acts on all of it. */
export function driveSelectionMenu(entries: DriveEntry[], actions: DriveSelectionActions): MenuItem[] {
  return [
    ...(downloadableDriveEntries(entries).length > 0
      ? [{ icon: <Download />, id: "download", label: t("drive.action.download"), onSelect: actions.download }]
      : []),
    {
      icon: <Scissors />,
      id: "cut",
      label: t("drive.menu.cut"),
      onSelect: actions.cut,
      shortcut: shortcutHint(driveShortcuts.cut),
    },
    { icon: <FolderInput />, id: "move", label: t("drive.action.move"), onSelect: actions.move },
    ...(actions.transferItems?.(entries) ?? []),
    {
      icon: <Trash2 />,
      id: "delete",
      label: t("drive.action.delete"),
      onSelect: actions.delete,
      shortcut: shortcutHint(driveShortcuts.delete),
      tone: "danger",
    },
    {
      icon: <X />,
      id: "clear",
      label: t("drive.selection.clear"),
      onSelect: actions.clear,
      separatorBefore: true,
      shortcut: shortcutHint(driveShortcuts.clear),
    },
  ];
}

/** Right click on empty space of the open folder. */
export function driveBackgroundMenu(actions: DriveBackgroundActions): MenuItem[] {
  const toList = actions.layout === "grid";
  const paste = actions.paste;
  return [
    ...(paste
      ? [
          {
            icon: <ClipboardPaste />,
            id: "paste",
            label: formatPlural(paste.count, { one: "drive.menu.pasteOne", other: "drive.menu.pasteOther" }),
            onSelect: paste.run,
            shortcut: shortcutHint(driveShortcuts.paste),
          },
        ]
      : []),
    {
      icon: <FolderPlus />,
      id: "new-folder",
      label: t("drive.folder.new"),
      onSelect: actions.createFolder,
      separatorBefore: paste !== null,
      shortcut: shortcutHint(driveShortcuts.newFolder),
    },
    {
      disabled: actions.uploading,
      icon: <Upload />,
      id: "upload-files",
      label: t("drive.upload.pick"),
      onSelect: actions.pickFiles,
      shortcut: shortcutHint(driveShortcuts.upload),
    },
    {
      disabled: actions.uploading,
      icon: <FolderUp />,
      id: "upload-folder",
      label: t("drive.upload.pickFolder"),
      onSelect: actions.pickFolder,
    },
    ...(actions.hasEntries
      ? [
          {
            disabled: actions.allSelected,
            icon: <ListChecks />,
            id: "select-all",
            label: t("drive.selection.all"),
            onSelect: actions.selectAll,
            separatorBefore: true,
            shortcut: shortcutHint(driveShortcuts.selectAll),
          },
        ]
      : []),
    {
      icon: toList ? <List /> : <LayoutGrid />,
      id: "layout",
      label: toList ? t("drive.menu.viewList") : t("drive.menu.viewGrid"),
      onSelect: () => actions.setLayout(toList ? "list" : "grid"),
      separatorBefore: !actions.hasEntries,
      shortcut: shortcutHint(driveShortcuts.view),
    },
    { icon: <RefreshCw />, id: "refresh", label: t("drive.menu.refresh"), onSelect: actions.refresh },
  ];
}

/** Tree rows and breadcrumbs. Root only opens and takes a new folder. */
export function driveFolderMenu(folder: FolderRef, actions: DriveMenuActions): MenuItem[] {
  const open: MenuItem = {
    icon: folder.id === null ? <HardDrive /> : <FolderOpen />,
    id: "open",
    label: t("drive.action.open"),
    onSelect: () => actions.navigate(folder.id),
  };

  if (folder.id === null) {
    return [
      open,
      {
        icon: <FolderPlus />,
        id: "new-folder",
        label: t("drive.folder.new"),
        onSelect: () => actions.createFolder(folder),
      },
    ];
  }

  const folderId = folder.id;
  const entry = folderEntry({ id: folderId, name: folder.name });
  return [
    open,
    ...(actions.browserTabs
      ? [
          {
            icon: <ExternalLink />,
            id: "open-tab",
            label: t("drive.menu.openInNewTab"),
            onSelect: () => actions.openInNewTab(folderId),
          },
        ]
      : []),
    pinItem({ id: folderId, name: folder.name }, actions),
    {
      icon: <FolderPlus />,
      id: "new-subfolder",
      label: t("drive.menu.newSubfolder"),
      onSelect: () => actions.createFolder(folder),
      separatorBefore: true,
    },
    { icon: <PencilLine />, id: "rename", label: t("drive.action.rename"), onSelect: () => actions.rename(entry) },
    { icon: <FolderInput />, id: "move", label: t("drive.action.move"), onSelect: () => actions.move(entry) },
    ...(actions.browserTabs
      ? [
          {
            icon: <Link />,
            id: "copy-link",
            label: t("drive.menu.copyLink"),
            onSelect: () => actions.copyLink(folderId),
          },
        ]
      : []),
    {
      icon: <Trash2 />,
      id: "delete",
      label: t("drive.action.delete"),
      onSelect: () => actions.delete(entry),
      separatorBefore: true,
      tone: "danger",
    },
  ];
}
