import {
  ChevronDown,
  CornerDownLeft,
  Download,
  FolderInput,
  FolderOpen,
  FolderPlus,
  FolderUp,
  HardDrive,
  Images,
  Import,
  LayoutGrid,
  List,
  MoreHorizontal,
  PencilLine,
  Search,
  SearchX,
  Send,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import type { DragEvent, FormEvent, KeyboardEvent as ReactKeyboardEvent, ReactNode } from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { Album, AlbumsApi } from "../../api/albums";
import { albumsApi as defaultAlbumsApi } from "../../api/albums";
import type { DriveApi, DriveBreadcrumb } from "../../api/drive";
import { driveApi } from "../../api/drive";
import type { PhotosApi } from "../../api/photos";
import { photosApi as defaultPhotosApi } from "../../api/photos";
import { restoreTrash } from "../../api/trash";
import { ActionContextMenu } from "../../components/ActionContextMenu";
import { Badge } from "../../components/Badge";
import { Breadcrumb } from "../../components/Breadcrumb";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { CheckboxBox } from "../../components/Checkbox";
import { Dialog } from "../../components/Dialog";
import { IconButton } from "../../components/IconButton";
import { Input } from "../../components/Input";
import type { MenuItem } from "../../components/Menu";
import { Menu } from "../../components/Menu";
import { PageHeader } from "../../components/PageHeader";
import { ProgressBar } from "../../components/ProgressBar";
import { SegmentedControl } from "../../components/SegmentedControl";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { showToast } from "../../components/Toast";
import { VirtualGrid } from "../../components/VirtualGrid";
import { VirtualList } from "../../components/VirtualList";
import type { MessageKey } from "../../i18n/dictionary";
import { t } from "../../i18n/dictionary";
import { copyText } from "../../lib/clipboard";
import { cx } from "../../lib/cx";
import { formatMessage, formatNumber, formatPlural } from "../../lib/format";
import type { ImportApi } from "../import/ImportFromTelegramDialog";
import { ImportFromTelegramDialog } from "../import/ImportFromTelegramDialog";
import { errorCode } from "../onboarding/apiErrors";
import { QuickLook } from "../quicklook/QuickLook";
import type { QuickLookItem } from "../quicklook/quickLookModel";
import { quickLookKeyHandlers, quickLookKind, useQuickLook } from "../quicklook/quickLookModel";
import type { ShareApi, ShareTarget } from "../share/ShareToTelegramDialog";
import { ShareToTelegramDialog } from "../share/ShareToTelegramDialog";
import { deleteWithUndo } from "../trash/undoableDelete";
import { downloadableDriveEntries, downloadDriveEntries, settleMoves, trashDriveEntries } from "./bulkOperations";
import type { DriveDragItem } from "./dragMove";
import {
  dragItemFromEntry,
  endDriveDrag,
  isDriveDragActive,
  movableItems,
  startDriveDrag,
  useFolderDropTarget,
} from "./dragMove";
import type { AlbumsMenuState, DriveMenuActions, DriveSelectionActions, FolderRef } from "./driveMenus";
import {
  driveBackgroundMenu,
  driveEntryMenu,
  driveFolderMenu,
  driveSelectionMenu,
  folderHref,
  isMediaEntry,
  renameShortcut,
  supportsBrowserTabs,
} from "./driveMenus";
import type { DriveEntry } from "./driveModel";
import { entryFromItem, entryFromSearchItem, formatBytes, isIndexingState, isPartialFailureState } from "./driveModel";
import { FileTypeIcon } from "./FileTypeIcon";
import type { FolderPickerTarget } from "./FolderPicker";
import { FolderPicker } from "./FolderPicker";
import { FolderTree } from "./FolderTree";
import type { FileTypeKind } from "./fileType";
import { getFileTypeKind } from "./fileType";
import type { UploadProgress, UploadSummary } from "./folderUpload";
import { selectionFromDataTransfer, selectionFromFiles, uploadSelection } from "./folderUpload";
import type { MarqueeLayout } from "./marquee";
import { useDriveItems, useDriveSearch } from "./useDriveQueries";
import { useMarqueeSelection } from "./useMarqueeSelection";

type LayoutMode = "grid" | "list";

const gridMarqueeLayout = {
  gap: 12,
  kind: "grid",
  minColumnWidth: 168,
  rowHeight: 204,
} as const satisfies MarqueeLayout;
const listMarqueeLayout = { kind: "list", rowHeight: 56 } as const satisfies MarqueeLayout;

type PendingAction =
  /** `parentId` (with its name for the dialog) creates inside another folder than the open one. */
  | { parentId?: string | null; parentName?: string; type: "create-folder" }
  | { entry: DriveEntry; type: "create-album" }
  | { entries: DriveEntry[]; type: "bulk-move" }
  | { entry: DriveEntry; type: "move" }
  | { entry: DriveEntry; type: "rename" };

/** Everything an item card can do; built once per render by `DriveBrowser`. */
type EntryHandlers = DriveMenuActions & {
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
  /** Delete key: the whole selection when `entry` is part of a multi-selection. */
  removeFromKeyboard: (entry: DriveEntry) => void;
};

const kindLabels: Record<FileTypeKind, MessageKey> = {
  archive: "drive.kind.archive",
  audio: "drive.kind.audio",
  docx: "drive.kind.docx",
  folder: "drive.kind.folder",
  image: "drive.kind.image",
  other: "drive.kind.other",
  pdf: "drive.kind.pdf",
  presentation: "drive.kind.presentation",
  spreadsheet: "drive.kind.spreadsheet",
  text: "drive.kind.text",
  video: "drive.kind.video",
};

const listColumns =
  "grid-cols-[1rem_minmax(0,1fr)_2rem] sm:grid-cols-[1rem_minmax(0,1fr)_8.5rem_5.5rem_2rem] lg:grid-cols-[1rem_minmax(0,1fr)_8.5rem_5.5rem_8rem_2rem]";

export type DriveBrowserProps = {
  /** "Añadir a álbum" on photos and videos (Drive and Photos share asset ids). */
  albumsApi?: Pick<AlbumsApi, "addAlbumItem" | "createAlbum" | "listAlbums">;
  api?: DriveApi;
  /** Whether "open in a new tab" and "copy link" apply; the desktop host refuses new windows. */
  browserTabs?: boolean;
  copyToClipboard?: (text: string) => Promise<boolean>;
  importApi?: ImportApi;
  initialFolderId?: string | null;
  onNavigate?: (folderId: string | null) => void;
  photosApi?: Pick<PhotosApi, "toggleFavorite">;
  /** Undo for deletes (`POST /trash/restore`). */
  restoreFromTrash?: (ids: string[]) => Promise<unknown>;
  shareApi?: ShareApi;
};

export function DriveBrowser({
  albumsApi = defaultAlbumsApi,
  api = driveApi,
  browserTabs = supportsBrowserTabs(),
  copyToClipboard = copyText,
  importApi,
  initialFolderId = null,
  onNavigate,
  photosApi = defaultPhotosApi,
  restoreFromTrash = restoreTrash,
  shareApi,
}: DriveBrowserProps) {
  const [folderId, setFolderId] = useState<string | null>(initialFolderId);
  const [layout, setLayout] = useState<LayoutMode>("grid");
  const [reloadKey, setReloadKey] = useState(0);
  const [query, setQuery] = useState("");
  const [submittedQuery, setSubmittedQuery] = useState("");
  const [uploadProgress, setUploadProgress] = useState<UploadProgress | null>(null);
  const [uploadSummary, setUploadSummary] = useState<UploadSummary | null>(null);
  const [uploadError, setUploadError] = useState<string | null>(null);
  const [dragActive, setDragActive] = useState(false);
  const [pendingAction, setPendingAction] = useState<PendingAction | null>(null);
  const [dialogValue, setDialogValue] = useState("");
  const [moveTarget, setMoveTarget] = useState<FolderPickerTarget | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [selectedKeys, setSelectedKeys] = useState<Set<string>>(new Set());
  const [shareTarget, setShareTarget] = useState<ShareTarget | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [albums, setAlbums] = useState<AlbumsMenuState>({ status: "idle" });
  const albumsRequestedRef = useRef(false);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const folderInputRef = useRef<HTMLInputElement | null>(null);
  const dragDepthRef = useRef(0);
  const entriesAreaRef = useRef<HTMLDivElement | null>(null);
  const marqueeBaseRef = useRef<{ before: Set<string>; kept: Set<string> }>({ before: new Set(), kept: new Set() });
  const uploading = uploadProgress !== null;

  const itemsState = useDriveItems(api, folderId, reloadKey);
  const searchState = useDriveSearch(api, folderId, submittedQuery, reloadKey);
  const entries = useMemo(() => (itemsState.data?.items ?? []).map(entryFromItem), [itemsState.data]);
  const searchEntries = useMemo(() => (searchState.data?.items ?? []).map(entryFromSearchItem), [searchState.data]);
  const showingSearch = submittedQuery.trim().length > 0;
  const visibleEntries = showingSearch ? searchEntries : entries;
  const selectedEntries = useMemo(
    () => visibleEntries.filter((entry) => selectedKeys.has(entryKey(entry))),
    [selectedKeys, visibleEntries],
  );
  const downloadableEntries = useMemo(() => downloadableDriveEntries(selectedEntries), [selectedEntries]);
  const allVisibleSelected = visibleEntries.length > 0 && selectedEntries.length === visibleEntries.length;
  const someVisibleSelected = selectedEntries.length > 0 && !allVisibleSelected;
  const selectionMode = selectedEntries.length > 0;
  const canSubmitSearch = query.trim().length > 0 && query.trim() !== submittedQuery.trim();
  const quickLookItems = useMemo(
    () => visibleEntries.filter((entry) => entry.kind === "asset").map((entry) => driveQuickLookItem(api, entry)),
    [api, visibleEntries],
  );
  const quickLook = useQuickLook(quickLookItems);
  const breadcrumbs = useMemo(
    () => normalizeBreadcrumbs(itemsState.data?.breadcrumbs, folderId),
    [folderId, itemsState.data?.breadcrumbs],
  );

  const closeAction = useCallback((open: boolean) => {
    if (!open) {
      setPendingAction(null);
      setActionError(null);
    }
  }, []);

  function navigate(nextFolderId: string | null) {
    setFolderId(nextFolderId);
    setSubmittedQuery("");
    setQuery("");
    setSelectedKeys(new Set());
    onNavigate?.(nextFolderId);
  }

  function toggleSelection(entry: DriveEntry) {
    setSelectedKeys((current) => {
      const next = new Set(current);
      const key = entryKey(entry);
      if (next.has(key)) {
        next.delete(key);
      } else {
        next.add(key);
      }
      return next;
    });
  }

  function toggleAllVisible() {
    setSelectedKeys(allVisibleSelected ? new Set() : new Set(visibleEntries.map(entryKey)));
  }

  function clearSelection() {
    setSelectedKeys(new Set());
  }

  const marquee = useMarqueeSelection(entriesAreaRef, {
    count: visibleEntries.length,
    layout: layout === "grid" ? gridMarqueeLayout : listMarqueeLayout,
    onBegin: (additive) => {
      marqueeBaseRef.current = { before: selectedKeys, kept: additive ? selectedKeys : new Set() };
    },
    onCancel: () => setSelectedKeys(marqueeBaseRef.current.before),
    onChange: (indexes) => {
      const next = new Set(marqueeBaseRef.current.kept);
      for (const index of indexes) {
        next.add(entryKey(visibleEntries[index]));
      }
      setSelectedKeys(next);
    },
    onClickEmpty: clearSelection,
  });

  function submitSearch() {
    clearSelection();
    setSubmittedQuery(query);
  }

  function clearSearch() {
    setQuery("");
    setSubmittedQuery("");
    clearSelection();
  }

  async function reload() {
    setReloadKey((current) => current + 1);
    await itemsState.refetch();
    if (submittedQuery) {
      await searchState.refetch();
    }
  }

  async function startUpload(selection: ReturnType<typeof selectionFromFiles>) {
    if (selection.files.length === 0 && selection.directories.length === 0) {
      return;
    }

    setUploadSummary(null);
    setUploadError(null);
    setUploadProgress({
      completedFiles: 0,
      currentPath: null,
      phase: "preparing",
      totalDirectories: selection.directories.length,
      totalFiles: selection.files.length,
    });
    try {
      const summary = await uploadSelection({
        api,
        destinationFolderId: folderId,
        onProgress: setUploadProgress,
        selection,
      });
      setUploadSummary(summary);
      await reload();
    } catch (error) {
      setUploadError(error instanceof Error ? error.message : t("drive.error.action"));
    } finally {
      setUploadProgress(null);
    }
  }

  async function onDrop(event: DragEvent<HTMLElement>) {
    event.preventDefault();
    dragDepthRef.current = 0;
    setDragActive(false);
    setUploadError(null);
    try {
      const selection = await selectionFromDataTransfer(event.dataTransfer);
      await startUpload(selection);
    } catch (error) {
      setUploadError(error instanceof Error ? error.message : t("drive.upload.readError"));
    }
  }

  function openAction(action: PendingAction) {
    setPendingAction(action);
    setActionError(null);
    setMoveTarget(null);
    if (action.type === "rename") {
      setDialogValue(action.entry.name);
    } else {
      setDialogValue("");
    }
  }

  async function submitAction(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();

    if (!pendingAction) {
      return;
    }

    const value = dialogValue.trim();
    setActionError(null);

    try {
      if (pendingAction.type === "rename") {
        if (!value) {
          setActionError(t("drive.validation.nameRequired"));
          return;
        }
        if (pendingAction.entry.kind === "folder") {
          await api.renameFolder({ folderId: pendingAction.entry.id, name: value });
        } else {
          await api.renameAsset({ assetId: pendingAction.entry.id, name: value });
        }
      }

      if (pendingAction.type === "create-folder") {
        if (!value) {
          setActionError(t("drive.validation.nameRequired"));
          return;
        }
        await api.createFolder({
          name: value,
          parentId: pendingAction.parentId === undefined ? folderId : pendingAction.parentId,
        });
      }

      if (pendingAction.type === "create-album") {
        if (!value) {
          setActionError(t("drive.validation.nameRequired"));
          return;
        }
        const album = await albumsApi.createAlbum(value);
        setPendingAction(null);
        setAlbums((current) =>
          current.status === "ready" ? { albums: [album, ...current.albums], status: "ready" } : current,
        );
        await addToAlbum(pendingAction.entry, album);
        return;
      }

      const moving = movingEntries(pendingAction);
      if (moving) {
        if (!moveTarget) {
          return;
        }
        // Same path as drag and drop: the result (and "Deshacer") arrives as a toast.
        setPendingAction(null);
        await moveItems(moving.map(dragItemFromEntry), moveTarget);
        return;
      }

      setPendingAction(null);
      await reload();
    } catch (error) {
      setActionError(error instanceof Error ? error.message : t("drive.error.action"));
    }
  }

  /** Drag and drop or the Move dialog: runs at once and offers "Deshacer", which puts every item back. */
  async function moveItems(items: DriveDragItem[], target: { id: string | null; name: string }) {
    clearSelection();
    const { errors, moved } = await settleMoves(api, items, target.id);

    if (moved.length > 0) {
      await reload();
      const canUndo = moved.every((item) => item.parentId !== undefined);
      showToast({
        action: canUndo ? { label: t("drive.move.undo"), onAction: () => undoMove(moved), undo: true } : undefined,
        icon: <FolderInput />,
        message: formatPlural(
          moved.length,
          { one: "drive.move.done.one", other: "drive.move.done.other" },
          { folder: target.name, name: moved[0].name },
        ),
      });
    }

    if (errors.length > 0) {
      showToast({
        message: errors.some((error) => errorCode(error) === "invalid_folder_move")
          ? t("drive.move.invalid")
          : moved.length === 0
            ? t("drive.move.failed")
            : formatPlural(errors.length, { one: "drive.move.failedSome.one", other: "drive.move.failedSome.other" }),
        tone: "danger",
      });
    }
  }

  async function undoMove(moved: DriveDragItem[]) {
    const byParent = new Map<string | null, DriveDragItem[]>();
    for (const item of moved) {
      const parentId = item.parentId ?? null;
      byParent.set(parentId, [...(byParent.get(parentId) ?? []), item]);
    }
    const results = await Promise.all(Array.from(byParent, ([parentId, group]) => settleMoves(api, group, parentId)));
    await reload();
    showToast(
      results.some((result) => result.errors.length > 0)
        ? { message: t("drive.move.undoFailed"), tone: "danger" }
        : { message: t("drive.move.undone"), tone: "success" },
    );
  }

  /** Reversible: moves to trash at once and offers "Deshacer" instead of asking first. */
  async function removeEntries(targets: DriveEntry[]) {
    await deleteWithUndo({
      onChange: reload,
      perform: () => trashDriveEntries(api, targets),
      restore: restoreFromTrash,
    });
  }

  function removeFromQuickLook(item: QuickLookItem) {
    const entry = visibleEntries.find((candidate) => candidate.kind === "asset" && candidate.id === item.id);
    const index = quickLook.index ?? -1;
    const neighbor = quickLook.items[index + 1] ?? quickLook.items[index - 1];
    if (neighbor) {
      quickLook.open(neighbor.id);
    } else {
      quickLook.close();
    }
    if (entry) {
      void removeEntries([entry]);
    }
  }

  /** Deleting a folder on the open path (tree or breadcrumb) first steps up to its parent. */
  async function removeEntry(entry: DriveEntry) {
    const pathIndex = entry.kind === "folder" ? breadcrumbs.findIndex((item) => item.folder_id === entry.id) : -1;
    if (pathIndex <= 0) {
      await removeEntries([entry]);
      return;
    }
    navigate(breadcrumbs[pathIndex - 1].folder_id);
    await deleteWithUndo({
      // The listing re-fetches the new folder through the reload key (a refetch here would read the old one).
      onChange: () => setReloadKey((current) => current + 1),
      perform: () => trashDriveEntries(api, [entry]),
      restore: restoreFromTrash,
    });
  }

  function loadAlbums() {
    if (albumsRequestedRef.current) {
      return;
    }
    albumsRequestedRef.current = true;
    setAlbums({ status: "loading" });
    albumsApi.listAlbums({ limit: 100 }).then(
      (response) => setAlbums({ albums: response.albums, status: "ready" }),
      () => {
        albumsRequestedRef.current = false;
        setAlbums({ status: "error" });
      },
    );
  }

  async function addToAlbum(entry: DriveEntry, album: Album) {
    try {
      const updated = await albumsApi.addAlbumItem(album.id, entry.id);
      setAlbums((current) =>
        current.status === "ready"
          ? { albums: current.albums.map((item) => (item.id === updated.id ? updated : item)), status: "ready" }
          : current,
      );
      showToast({
        message: formatMessage("drive.menu.addedToAlbum", { album: album.title, name: entry.name }),
        tone: "success",
      });
    } catch {
      showToast({ message: t("drive.menu.albumFailed"), tone: "danger" });
    }
  }

  async function toggleFavorite(entry: DriveEntry) {
    const favorite = entry.asset?.favorite !== true;
    try {
      await photosApi.toggleFavorite(entry.id, favorite);
      showToast({ message: t(favorite ? "drive.menu.favorited" : "drive.menu.unfavorited"), tone: "success" });
      await reload();
    } catch {
      showToast({ message: t("drive.error.action"), tone: "danger" });
    }
  }

  async function copyWithToast(text: string, successKey: MessageKey) {
    const copied = await copyToClipboard(text);
    showToast(
      copied ? { message: t(successKey), tone: "success" } : { message: t("drive.menu.copyFailed"), tone: "danger" },
    );
  }

  const menuActions: DriveMenuActions = {
    addToAlbum: (entry, album) => void addToAlbum(entry, album),
    albums,
    browserTabs,
    copyLink: (id) => void copyWithToast(`${window.location.origin}${folderHref(id)}`, "drive.menu.linkCopied"),
    copyName: (entry) => void copyWithToast(entry.name, "drive.menu.nameCopied"),
    createAlbum: (entry) => openAction({ entry, type: "create-album" }),
    createFolder: (parent: FolderRef) =>
      openAction({ parentId: parent.id, parentName: parent.name, type: "create-folder" }),
    delete: (entry) => void removeEntry(entry),
    download: (entry) => openInNewTab(api.downloadUrl(entry.id)),
    isSelected: (entry) => selectedKeys.has(entryKey(entry)),
    move: (entry) => openAction({ entry, type: "move" }),
    navigate,
    openInNewTab: (id) => openInNewTab(folderHref(id)),
    quickLook: (entry) => quickLook.open(entry.id),
    rename: (entry) => openAction({ entry, type: "rename" }),
    share: (entry) => setShareTarget({ id: entry.id, name: entry.name }),
    toggleFavorite: (entry) => void toggleFavorite(entry),
    toggleSelection,
  };

  const selectionActions: DriveSelectionActions = {
    clear: clearSelection,
    delete: () => {
      clearSelection();
      void removeEntries(selectedEntries);
    },
    download: () => downloadDriveEntries(api, selectedEntries, openInNewTab),
    move: () => openAction({ entries: selectedEntries, type: "bulk-move" }),
  };

  const inMultiSelection = (entry: DriveEntry) => selectedEntries.length > 1 && selectedKeys.has(entryKey(entry));

  const handlers: EntryHandlers = {
    ...menuActions,
    contextHeading: (entry) =>
      inMultiSelection(entry)
        ? formatMessage("drive.menu.selectionHeading", { count: formatNumber(selectedEntries.length) })
        : undefined,
    contextItems: (entry) =>
      inMultiSelection(entry)
        ? driveSelectionMenu(selectedEntries, selectionActions)
        : driveEntryMenu(entry, menuActions),
    dragItems: (entry) => (selectedKeys.has(entryKey(entry)) ? selectedEntries : [entry]).map(dragItemFromEntry),
    folderPath: showingSearch ? [] : breadcrumbs.flatMap((item) => (item.folder_id ? [item.folder_id] : [])),
    loadAlbums,
    moveInto: (items, target) => void moveItems(items, target),
    onContextOpen: (entry) => {
      if (selectedKeys.size > 0 && !selectedKeys.has(entryKey(entry))) {
        clearSelection();
      }
      if (isMediaEntry(entry)) {
        loadAlbums();
      }
    },
    removeFromKeyboard: (entry) => (inMultiSelection(entry) ? selectionActions.delete() : void removeEntries([entry])),
  };

  const folderMenu = (folder: FolderRef) => driveFolderMenu(folder, menuActions);

  const pickFiles = () => fileInputRef.current?.click();
  const pickFolder = () => folderInputRef.current?.click();

  const backgroundMenu = () =>
    driveBackgroundMenu({
      allSelected: allVisibleSelected,
      createFolder: () => openAction({ type: "create-folder" }),
      hasEntries: visibleEntries.length > 0,
      layout,
      pickFiles,
      pickFolder,
      refresh: () => void reload(),
      selectAll: () => setSelectedKeys(new Set(visibleEntries.map(entryKey))),
      setLayout,
      uploading,
    });

  const headerActions = (
    <div className="flex items-center gap-1">
      <Button disabled={uploading} leadingIcon={<Upload />} onClick={pickFiles} variant="primary">
        {t("drive.upload.pick")}
      </Button>
      <Menu
        items={[
          {
            disabled: uploading,
            icon: <FolderUp />,
            id: "folder",
            label: t("drive.upload.pickFolder"),
            onSelect: pickFolder,
          },
          { icon: <Import />, id: "import", label: t("import.action"), onSelect: () => setImportOpen(true) },
        ]}
        label={t("drive.add.more")}
        trigger={<ChevronDown aria-hidden="true" />}
        triggerClassName="size-9 rounded-md"
      />
    </div>
  );

  const emptyActions = (
    <>
      <Button leadingIcon={<Import />} onClick={() => setImportOpen(true)} variant="ghost">
        {t("import.action")}
      </Button>
      <Button disabled={uploading} leadingIcon={<FolderUp />} onClick={pickFolder} variant="secondary">
        {t("drive.upload.pickFolder")}
      </Button>
      <Button disabled={uploading} leadingIcon={<Upload />} onClick={pickFiles} variant="primary">
        {t("drive.upload.pick")}
      </Button>
    </>
  );

  return (
    <section
      aria-labelledby="drive-title"
      className="relative flex flex-1 flex-col gap-5"
      onDragLeave={(event) => {
        if (isDriveDragActive()) {
          return;
        }
        event.preventDefault();
        dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
        if (dragDepthRef.current === 0) {
          setDragActive(false);
        }
      }}
      onDragEnter={(event) => {
        if (isDriveDragActive()) {
          return;
        }
        event.preventDefault();
        dragDepthRef.current += 1;
        setDragActive(true);
      }}
      onDragOver={(event) => {
        if (isDriveDragActive()) {
          // Moving inside Drive: only folders accept the drop.
          event.dataTransfer.dropEffect = "none";
          return;
        }
        event.preventDefault();
        event.dataTransfer.dropEffect = "copy";
      }}
      onDrop={(event) => {
        if (isDriveDragActive()) {
          endDriveDrag();
          return;
        }
        void onDrop(event);
      }}
    >
      {dragActive ? <DropOverlay /> : null}

      <PageHeader
        actions={headerActions}
        description={
          <Breadcrumb
            className="-ml-1.5"
            items={breadcrumbs.map((item) => ({
              current: item.folder_id === folderId,
              href: item.folder_id ? `/drive/folders/${item.folder_id}` : "/drive",
              icon: item.folder_id === null ? <HardDrive /> : undefined,
              label: item.name,
              onNavigate: () => navigate(item.folder_id),
            }))}
            label={t("drive.breadcrumb.label")}
            wrapItem={(crumb, _item, index) => {
              const target = breadcrumbs[index];
              return target ? (
                <BreadcrumbDropZone
                  menu={() => folderMenu({ id: target.folder_id, name: target.name })}
                  menuLabel={`${t("drive.action.menu")} ${target.name}`}
                  onDrop={(items) => void moveItems(items, { id: target.folder_id, name: target.name })}
                  targetId={target.folder_id}
                  targetPath={breadcrumbs
                    .slice(0, index + 1)
                    .flatMap((item) => (item.folder_id ? [item.folder_id] : []))}
                >
                  {crumb}
                </BreadcrumbDropZone>
              ) : (
                crumb
              );
            }}
          />
        }
        title={t("drive.title")}
        titleId="drive-title"
      >
        <div className="flex flex-wrap items-center gap-2">
          {/* biome-ignore lint/a11y/useSemanticElements: ARIA role on a styled/virtualized div; the native element would change layout, default styles or virtualization */}
          <form
            className="min-w-0 max-w-md flex-1 basis-64"
            onSubmit={(event) => {
              event.preventDefault();
              submitSearch();
            }}
            role="search"
          >
            <Input
              hideLabel
              label={t("drive.search.label")}
              leadingIcon={<Search />}
              onChange={(event) => setQuery(event.currentTarget.value)}
              onKeyDown={(event: ReactKeyboardEvent<HTMLInputElement>) => {
                if (event.key === "Escape" && (query || showingSearch)) {
                  event.preventDefault();
                  clearSearch();
                }
              }}
              placeholder={t("drive.search.placeholder")}
              trailing={
                canSubmitSearch ? (
                  <IconButton
                    icon={<CornerDownLeft />}
                    label={t("drive.search.submit")}
                    onClick={submitSearch}
                    size="sm"
                  />
                ) : showingSearch ? (
                  <IconButton icon={<X />} label={t("drive.search.clear")} onClick={clearSearch} size="sm" />
                ) : null
              }
              type="search"
              value={query}
            />
          </form>
          <div className="ml-auto flex items-center gap-2">
            <Button
              leadingIcon={<FolderPlus />}
              onClick={() => {
                setDialogValue("");
                setPendingAction({ type: "create-folder" });
              }}
              variant="ghost"
            >
              {t("drive.folder.new")}
            </Button>
            <SegmentedControl
              ariaLabel={t("drive.layout.label")}
              iconOnly
              onChange={setLayout}
              options={[
                { icon: <LayoutGrid />, label: t("drive.layout.grid"), value: "grid" },
                { icon: <List />, label: t("drive.layout.list"), value: "list" },
              ]}
              value={layout}
            />
          </div>
        </div>
      </PageHeader>

      <input
        aria-hidden="true"
        className="hidden"
        data-testid="drive-file-input"
        disabled={uploading}
        multiple
        onChange={(event) => {
          const files = Array.from(event.currentTarget.files ?? []);
          event.currentTarget.value = "";
          void startUpload(selectionFromFiles(files));
        }}
        ref={fileInputRef}
        tabIndex={-1}
        type="file"
      />
      <input
        aria-hidden="true"
        className="hidden"
        data-testid="drive-folder-input"
        disabled={uploading}
        multiple
        onChange={(event) => {
          const files = Array.from(event.currentTarget.files ?? []);
          event.currentTarget.value = "";
          void startUpload(selectionFromFiles(files));
        }}
        ref={(element) => {
          folderInputRef.current = element;
          element?.setAttribute("webkitdirectory", "");
          element?.setAttribute("directory", "");
        }}
        tabIndex={-1}
        type="file"
      />

      <div className="flex min-h-0 flex-1 gap-5">
        <FolderTree
          api={api}
          breadcrumbs={breadcrumbs}
          currentFolderId={folderId}
          folderMenu={folderMenu}
          onMoveItems={(items, target) => void moveItems(items, target)}
          onNavigate={navigate}
          reloadKey={reloadKey}
        />

        <div className="flex min-w-0 flex-1 flex-col gap-2">
          {itemsState.loading && !itemsState.data ? <LoadingState label={t("drive.loading")} /> : null}
          {itemsState.error ? (
            <ErrorState
              body={itemsState.error.message}
              onRetry={() => void itemsState.refetch()}
              title={t("drive.error.title")}
            />
          ) : null}
          {searchState.loading ? <LoadingState label={t("drive.search.loading")} /> : null}
          {searchState.error ? (
            <ErrorState
              body={searchState.error.message}
              onRetry={() => void searchState.refetch()}
              title={t("drive.error.title")}
            />
          ) : null}

          {!itemsState.loading && !itemsState.error && visibleEntries.length === 0 ? (
            <ActionContextMenu disabled={showingSearch} items={backgroundMenu} label={t("drive.menu.background")}>
              <div className="flex flex-1 flex-col" data-testid="drive-empty">
                <EmptyState
                  action={
                    showingSearch ? (
                      <Button leadingIcon={<X />} onClick={clearSearch}>
                        {t("drive.search.clear")}
                      </Button>
                    ) : (
                      emptyActions
                    )
                  }
                  body={showingSearch ? t("drive.empty.searchBody") : t("drive.empty.body")}
                  className="flex-1"
                  icon={showingSearch ? <SearchX /> : <FolderOpen />}
                  title={showingSearch ? t("drive.empty.searchTitle") : t("drive.empty.title")}
                />
              </div>
            </ActionContextMenu>
          ) : null}

          {visibleEntries.length > 0 ? (
            <>
              <SelectAllBar
                allVisibleSelected={allVisibleSelected}
                count={visibleEntries.length}
                onToggleAll={toggleAllVisible}
                someVisibleSelected={someVisibleSelected}
              />
              {layout === "list" ? <ListHeader /> : null}
              <ActionContextMenu disabled={showingSearch} items={backgroundMenu} label={t("drive.menu.background")}>
                <div
                  className={cx("relative min-h-[26rem] flex-1", marquee.box && "select-none")}
                  data-testid="drive-entries"
                  onPointerDown={marquee.onPointerDown}
                  ref={entriesAreaRef}
                >
                  {layout === "grid" ? (
                    <VirtualGrid
                      fill
                      gap={gridMarqueeLayout.gap}
                      getKey={(entry) => `${entry.kind}-${entry.id}`}
                      items={visibleEntries}
                      minColumnWidth={gridMarqueeLayout.minColumnWidth}
                      renderItem={(entry) => (
                        <DriveGridCard
                          entry={entry}
                          handlers={handlers}
                          onToggleSelection={toggleSelection}
                          searchMode={showingSearch}
                          selected={selectedKeys.has(entryKey(entry))}
                          selectionMode={selectionMode}
                        />
                      )}
                      rowHeight={gridMarqueeLayout.rowHeight}
                    />
                  ) : (
                    <VirtualList
                      estimateSize={listMarqueeLayout.rowHeight}
                      fill
                      getKey={(entry) => `${entry.kind}-${entry.id}`}
                      items={visibleEntries}
                      renderItem={(entry) => (
                        <DriveListRow
                          entry={entry}
                          handlers={handlers}
                          onToggleSelection={toggleSelection}
                          searchMode={showingSearch}
                          selected={selectedKeys.has(entryKey(entry))}
                          selectionMode={selectionMode}
                        />
                      )}
                    />
                  )}
                  {marquee.box ? (
                    <div
                      aria-hidden="true"
                      className="pointer-events-none absolute z-20 rounded-sm border border-accent bg-accent/15"
                      data-testid="drive-marquee"
                      style={marquee.box}
                    />
                  ) : null}
                </div>
              </ActionContextMenu>
            </>
          ) : null}
        </div>
      </div>

      {selectionMode ? (
        <SelectionBar
          downloadableCount={downloadableEntries.length}
          onBulkDelete={selectionActions.delete}
          onBulkDownload={selectionActions.download}
          onBulkMove={selectionActions.move}
          onClear={clearSelection}
          selectedCount={selectedEntries.length}
        />
      ) : null}

      <UploadStatusPanel
        error={uploadError}
        onDismiss={() => {
          setUploadError(null);
          setUploadSummary(null);
        }}
        progress={uploadProgress}
        summary={uploadSummary}
      />

      <QuickLook
        actions={(item) => (
          <>
            <IconButton
              icon={<Send />}
              label={t("share.action")}
              onClick={() => setShareTarget({ id: item.id, name: item.name })}
              size="lg"
              tooltipSide="bottom"
              variant="overlay"
            />
            <IconButton
              icon={<Trash2 />}
              label={t("drive.action.delete")}
              onClick={() => removeFromQuickLook(item)}
              size="lg"
              tooltipSide="bottom"
              variant="overlay"
            />
          </>
        )}
        controller={quickLook}
      />
      <ShareToTelegramDialog api={shareApi} onClose={() => setShareTarget(null)} target={shareTarget} />
      <ImportFromTelegramDialog api={importApi} onClose={() => setImportOpen(false)} open={importOpen} />

      <ActionDialog
        action={pendingAction}
        api={api}
        currentPath={breadcrumbs.flatMap((item) => (item.folder_id ? [item.folder_id] : []))}
        error={actionError}
        moveTarget={moveTarget}
        onMoveTargetChange={setMoveTarget}
        onOpenChange={closeAction}
        onSubmit={submitAction}
        setValue={setDialogValue}
        value={dialogValue}
      />
    </section>
  );
}

/** A breadcrumb that takes drops (moving up the path works even where the folder tree is hidden) and has a menu. */
function BreadcrumbDropZone({
  children,
  menu,
  menuLabel,
  onDrop,
  targetId,
  targetPath,
}: {
  children: ReactNode;
  menu: () => MenuItem[];
  menuLabel: string;
  onDrop: (items: DriveDragItem[]) => void;
  targetId: string | null;
  targetPath: readonly string[];
}) {
  const drop = useFolderDropTarget({ onDrop, targetId, targetPath });

  return (
    <ActionContextMenu items={menu} label={menuLabel}>
      <span
        {...drop.props}
        className={cx(
          "inline-flex min-w-0 rounded-xs transition-[background-color,box-shadow] duration-150",
          drop.over ? "bg-accent-soft text-ink ring-2 ring-inset ring-accent" : undefined,
        )}
        data-drop-target={drop.over ? "" : undefined}
      >
        {children}
      </span>
    </ActionContextMenu>
  );
}

function DropOverlay() {
  return (
    <div
      aria-live="assertive"
      className="pointer-events-none absolute inset-0 z-40 grid animate-fade-in place-items-center rounded-xl border-2 border-dashed border-accent bg-accent-soft/90 p-8 text-center backdrop-blur-sm"
      role="status"
    >
      <div className="flex max-w-sm animate-pop-in flex-col items-center">
        <span className="grid size-16 place-items-center rounded-xl bg-accent text-on-accent shadow-lg">
          <Upload aria-hidden="true" className="size-7" />
        </span>
        <p className="mt-5 text-xl font-semibold tracking-tight text-ink">{t("drive.upload.dropTitle")}</p>
        <p className="mt-1.5 text-base text-ink-muted">{t("drive.upload.dropBody")}</p>
      </div>
    </div>
  );
}

function UploadStatusPanel({
  error,
  onDismiss,
  progress,
  summary,
}: {
  error: string | null;
  onDismiss: () => void;
  progress: UploadProgress | null;
  summary: UploadSummary | null;
}) {
  if (!progress && !summary && !error) {
    return null;
  }

  const percent = progress
    ? progress.phase === "preparing"
      ? 8
      : progress.totalFiles > 0
        ? Math.round((progress.completedFiles / progress.totalFiles) * 100)
        : 100
    : 100;
  const failed = Boolean(error || summary?.failures.length);
  const title = progress
    ? progress.phase === "preparing"
      ? t("drive.upload.preparing")
      : t("drive.upload.uploading")
    : error
      ? t("drive.upload.failed")
      : t("drive.upload.complete");

  return (
    <section
      aria-live="polite"
      className="fixed inset-x-3 bottom-3 z-30 animate-slide-up rounded-xl border border-line bg-raised p-4 shadow-lg sm:inset-x-auto sm:bottom-5 sm:right-5 sm:w-80"
      role={error ? "alert" : "status"}
    >
      <div className="flex items-start gap-3">
        <span
          aria-hidden="true"
          className={cx(
            "grid size-8 shrink-0 place-items-center rounded-md [&_svg]:size-4",
            failed
              ? "bg-danger-soft text-danger-ink"
              : progress
                ? "bg-accent-soft text-accent-ink"
                : "bg-success-soft text-success-ink",
          )}
        >
          <Upload />
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex items-center justify-between gap-3">
            <h2 className="truncate text-base font-semibold text-ink">{title}</h2>
            {progress ? <span className="text-sm font-medium tabular-nums text-accent-ink">{percent}%</span> : null}
          </div>
          {progress ? (
            <>
              <ProgressBar className="mt-2.5" label={t("drive.upload.progressLabel")} value={percent} />
              <p className="mt-2 truncate font-mono text-xs text-ink-subtle">
                {progress.phase === "preparing"
                  ? `${progress.totalDirectories} ${t("drive.upload.foldersToCreate")}`
                  : `${progress.completedFiles} ${t("drive.upload.of")} ${progress.totalFiles} · ${progress.currentPath ?? ""}`}
              </p>
            </>
          ) : null}
          {summary ? (
            <p className="mt-1 text-sm text-ink-muted">
              {summary.uploaded} {t("drive.upload.uploadedCount")} · {summary.skippedDuplicates}{" "}
              {t("drive.upload.duplicateCount")} · {summary.failures.length} {t("drive.upload.failedCount")}
            </p>
          ) : null}
          {error ? <p className="mt-1 text-sm text-danger-ink">{error}</p> : null}
          {summary?.failures.slice(0, 3).map((failure) => (
            <p className="mt-1 truncate font-mono text-xs text-danger-ink" key={failure.relativePath}>
              {failure.relativePath}: {failure.error.message}
            </p>
          ))}
        </div>
        {!progress ? (
          <IconButton className="-mr-1.5 -mt-1" icon={<X />} label={t("common.close")} onClick={onDismiss} size="sm" />
        ) : null}
      </div>
    </section>
  );
}

function SelectAllBar({
  allVisibleSelected,
  count,
  onToggleAll,
  someVisibleSelected,
}: {
  allVisibleSelected: boolean;
  count: number;
  onToggleAll: () => void;
  someVisibleSelected: boolean;
}) {
  const selectAllRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (selectAllRef.current) {
      selectAllRef.current.indeterminate = someVisibleSelected;
    }
  }, [someVisibleSelected]);

  return (
    <div className="flex h-8 items-center justify-between gap-3 px-3">
      {/* biome-ignore lint/a11y/noLabelWithoutControl: the label wraps CheckboxBox, which renders the native input */}
      <label className="inline-flex cursor-pointer select-none items-center gap-2.5 text-sm font-medium text-ink-muted transition-colors hover:text-ink">
        <CheckboxBox
          aria-label={t("drive.selection.all")}
          checked={allVisibleSelected}
          onChange={onToggleAll}
          ref={selectAllRef}
        />
        <span>{t("drive.selection.all")}</span>
      </label>
      <span className="text-sm tabular-nums text-ink-subtle">
        {count} {t(count === 1 ? "drive.count.one" : "drive.count.many")}
      </span>
    </div>
  );
}

function ListHeader() {
  return (
    <div
      aria-hidden="true"
      className={cx(
        "hidden h-9 items-center gap-3 border-b border-line px-3 text-xs font-medium text-ink-subtle sm:grid",
        listColumns,
      )}
    >
      <span />
      <span className="pl-12">{t("drive.column.name")}</span>
      <span className="hidden sm:block">{t("drive.column.kind")}</span>
      <span className="hidden text-right sm:block">{t("drive.column.size")}</span>
      <span className="hidden lg:block">{t("drive.column.modified")}</span>
      <span />
    </div>
  );
}

function SelectionBar({
  downloadableCount,
  onBulkDelete,
  onBulkDownload,
  onBulkMove,
  onClear,
  selectedCount,
}: {
  downloadableCount: number;
  onBulkDelete: () => void;
  onBulkDownload: () => void;
  onBulkMove: () => void;
  onClear: () => void;
  selectedCount: number;
}) {
  return (
    <section
      aria-label={t("drive.selection.label")}
      className="fixed bottom-5 left-1/2 z-30 flex max-w-[calc(100vw-1.5rem)] -translate-x-1/2 animate-slide-up items-center gap-1 rounded-xl border border-line bg-raised p-1.5 pl-4 shadow-lg md:left-[calc(50%+7.5rem)]"
    >
      <span className="whitespace-nowrap text-base font-medium tabular-nums text-ink">
        {`${selectedCount} ${t(selectedCount === 1 ? "drive.selection.countOne" : "drive.selection.count")}`}
      </span>
      <span aria-hidden="true" className="mx-2 h-5 w-px shrink-0 bg-line" />
      <Button
        aria-label={t("drive.action.bulkMove")}
        leadingIcon={<FolderInput />}
        onClick={onBulkMove}
        size="sm"
        variant="ghost"
      >
        {t("drive.action.move")}
      </Button>
      {downloadableCount > 0 ? (
        <Button
          aria-label={t("drive.action.bulkDownload")}
          leadingIcon={<Download />}
          onClick={onBulkDownload}
          size="sm"
          variant="ghost"
        >
          {t("drive.action.download")}
        </Button>
      ) : null}
      <Button
        aria-label={t("drive.action.bulkDelete")}
        leadingIcon={<Trash2 />}
        onClick={onBulkDelete}
        size="sm"
        variant="danger-ghost"
      >
        {t("drive.action.delete")}
      </Button>
      <IconButton icon={<X />} label={t("drive.selection.clear")} onClick={onClear} />
    </section>
  );
}

type EntryCardProps = {
  entry: DriveEntry;
  handlers: EntryHandlers;
  onToggleSelection: (entry: DriveEntry) => void;
  searchMode: boolean;
  selected: boolean;
  selectionMode: boolean;
};

/** Every entry can be dragged; folders also take drops. */
function useEntryDragAndDrop(entry: DriveEntry, handlers: EntryHandlers) {
  const isFolder = entry.kind === "folder";
  const drop = useFolderDropTarget({
    disabled: !isFolder,
    onDrop: (items) => handlers.moveInto(items, { id: entry.id, name: entry.name }),
    targetId: entry.id,
    targetPath: [...handlers.folderPath, entry.id],
  });

  return {
    over: drop.over,
    props: {
      ...(isFolder ? drop.props : {}),
      "data-drop-target": drop.over ? "" : undefined,
      draggable: true,
      onDragEnd: endDriveDrag,
      onDragStart: (event: DragEvent<HTMLElement>) => {
        const items = handlers.dragItems(entry);
        startDriveDrag(event, items, formatMessage("drive.move.dragCount", { count: items.length }));
      },
    },
  };
}

function DriveGridCard({ entry, handlers, onToggleSelection, searchMode, selected, selectionMode }: EntryCardProps) {
  const dnd = useEntryDragAndDrop(entry, handlers);

  return (
    <ActionContextMenu
      heading={handlers.contextHeading(entry)}
      items={() => handlers.contextItems(entry)}
      label={`${t("drive.action.menu")} ${entry.name}`}
      onOpenChange={(open) => {
        if (open) {
          handlers.onContextOpen(entry);
        }
      }}
    >
      <article
        {...dnd.props}
        className={cx(
          "group/card relative flex h-full min-h-0 flex-col rounded-lg p-1.5 transition-colors duration-150",
          selected || dnd.over ? "bg-accent-soft ring-2 ring-inset ring-accent" : "hover:bg-hover",
        )}
      >
        <button
          aria-label={`${t("drive.action.open")} ${entry.name}`}
          className="focus-ring flex min-h-0 min-w-0 flex-1 flex-col rounded-md text-left"
          onClick={() => openEntry(entry, handlers)}
          type="button"
          {...entryKeyHandlers(entry, handlers)}
        >
          <span className="relative grid min-h-0 w-full flex-1 place-items-center overflow-hidden rounded-md bg-sunken">
            <FileTypeIcon
              mimeType={entry.mimeType}
              name={entry.name}
              previewSrc={entry.thumbnailUrl}
              type={entry.kind}
            />
            <EntryStateBadge className="absolute bottom-2 left-2" entry={entry} />
          </span>
          <span className="grid min-w-0 gap-0.5 px-1 pb-0.5 pr-9 pt-2">
            <span className="truncate text-sm font-medium text-ink">{entry.name}</span>
            <span className="truncate text-xs text-ink-subtle">
              {searchMode && entry.reason ? entry.reason : entryMeta(entry)}
            </span>
          </span>
        </button>
        <EntrySelectionCheckbox
          className={cx(
            "absolute left-3 top-3 transition-opacity duration-150",
            selected || selectionMode
              ? "opacity-100"
              : "opacity-0 focus-within:opacity-100 group-hover/card:opacity-100 [@media(hover:none)]:opacity-100",
          )}
          entry={entry}
          onToggle={onToggleSelection}
          selected={selected}
        />
        <div className="absolute bottom-2 right-1.5">
          <DriveEntryMenu entry={entry} handlers={handlers} />
        </div>
      </article>
    </ActionContextMenu>
  );
}

function DriveListRow({ entry, handlers, onToggleSelection, searchMode, selected }: EntryCardProps) {
  const meta = [entryKindLabel(entry), formatBytes(entry.sizeBytes)].filter(Boolean).join(" · ");
  const dnd = useEntryDragAndDrop(entry, handlers);

  return (
    <ActionContextMenu
      heading={handlers.contextHeading(entry)}
      items={() => handlers.contextItems(entry)}
      label={`${t("drive.action.menu")} ${entry.name}`}
      onOpenChange={(open) => {
        if (open) {
          handlers.onContextOpen(entry);
        }
      }}
    >
      <article
        {...dnd.props}
        className={cx(
          "grid h-full items-center gap-3 border-b border-line px-3 transition-colors duration-150",
          listColumns,
          dnd.over ? "bg-accent-soft ring-2 ring-inset ring-accent" : selected ? "bg-accent-soft" : "hover:bg-hover",
        )}
      >
        <EntrySelectionCheckbox entry={entry} onToggle={onToggleSelection} selected={selected} />
        <button
          aria-label={`${t("drive.action.open")} ${entry.name}`}
          className="focus-ring flex h-11 min-w-0 items-center gap-3 rounded-sm text-left"
          onClick={() => openEntry(entry, handlers)}
          type="button"
          {...entryKeyHandlers(entry, handlers)}
        >
          <FileTypeIcon
            mimeType={entry.mimeType}
            name={entry.name}
            previewSrc={entry.thumbnailUrl}
            size="list"
            type={entry.kind}
          />
          <span className="grid min-w-0 gap-0.5">
            <span className="truncate text-base font-medium text-ink">{entry.name}</span>
            <span className="flex min-w-0 items-center gap-2 text-xs text-ink-subtle">
              {searchMode && entry.reason ? <span className="truncate">{entry.reason}</span> : null}
              {!searchMode || !entry.reason ? <span className="truncate sm:hidden">{meta}</span> : null}
              <EntryStateBadge entry={entry} />
            </span>
          </span>
        </button>
        <span className="hidden truncate text-sm text-ink-muted sm:block">{entryKindLabel(entry)}</span>
        <span className="hidden text-right text-sm tabular-nums text-ink-muted sm:block">
          {formatBytes(entry.sizeBytes) || "—"}
        </span>
        <span className="hidden truncate text-sm text-ink-muted lg:block">{formatDate(entry.updatedAt)}</span>
        <DriveEntryMenu entry={entry} handlers={handlers} />
      </article>
    </ActionContextMenu>
  );
}

function EntrySelectionCheckbox({
  className,
  entry,
  onToggle,
  selected,
}: {
  className?: string;
  entry: DriveEntry;
  onToggle: (entry: DriveEntry) => void;
  selected: boolean;
}) {
  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents: pointer-only helper (backdrop/propagation guard)
    // biome-ignore lint/a11y/noStaticElementInteractions: pointer-only helper (backdrop/propagation guard); keyboard has its own path
    <span className={cx("z-10 inline-flex", className)} onClick={(event) => event.stopPropagation()}>
      <CheckboxBox
        aria-label={`${selected ? t("drive.selection.unselect") : t("drive.selection.select")} ${entry.name}`}
        boxClassName="rounded-[5px] shadow-sm"
        checked={selected}
        onChange={() => onToggle(entry)}
      />
    </span>
  );
}

function EntryStateBadge({ className, entry }: { className?: string; entry: DriveEntry }) {
  if (isPartialFailureState(entry.processingState)) {
    return (
      <Badge className={className} dot tone="warning">
        {t("drive.state.partialFailure")}
      </Badge>
    );
  }

  if (isIndexingState(entry.processingState)) {
    return (
      <Badge className={className} dot pulse tone="warning">
        {t("drive.state.indexing")}
      </Badge>
    );
  }

  return null;
}

function entryKindLabel(entry: DriveEntry): string {
  return t(kindLabels[getFileTypeKind(entry.kind, entry.name, entry.mimeType)]);
}

function entryMeta(entry: DriveEntry): string {
  if (entry.kind === "folder") {
    return t("drive.item.folder");
  }

  return [entryKindLabel(entry), formatBytes(entry.sizeBytes)].filter(Boolean).join(" · ");
}

function formatDate(value: string): string {
  const date = new Date(value);

  if (!value || Number.isNaN(date.getTime())) {
    return "—";
  }

  return new Intl.DateTimeFormat(t("app.locale"), { dateStyle: "medium" }).format(date);
}

function entryKey(entry: DriveEntry): string {
  return `${entry.kind}:${entry.id}`;
}

/** Folders open on click; files open in Quick Look (click, Enter or Space). */
function openEntry(entry: DriveEntry, handlers: EntryHandlers) {
  if (entry.kind === "folder") {
    handlers.navigate(entry.id);
  } else {
    handlers.quickLook(entry);
  }
}

/** Space is Quick Look for files and does nothing for folders (Enter opens them); F2 renames, Delete trashes. */
function entryKeyHandlers(entry: DriveEntry, handlers: EntryHandlers) {
  const quickLookKeys = quickLookKeyHandlers(() => {
    if (entry.kind === "asset") {
      handlers.quickLook(entry);
    }
  });

  return {
    ...quickLookKeys,
    onKeyDown(event: ReactKeyboardEvent<HTMLElement>) {
      const plain = !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey;
      if (plain && event.key === renameShortcut) {
        event.preventDefault();
        handlers.rename(entry);
      } else if (plain && event.key === "Delete") {
        event.preventDefault();
        handlers.removeFromKeyboard(entry);
      } else {
        quickLookKeys.onKeyDown(event);
      }
    },
  };
}

function driveQuickLookItem(api: DriveApi, entry: DriveEntry): QuickLookItem {
  return {
    downloadUrl: api.downloadUrl(entry.id),
    id: entry.id,
    kind: quickLookKind(entry.name, entry.mimeType),
    name: entry.name,
    posterUrl: entry.thumbnailUrl,
    previewUrl: api.previewUrl(entry.id),
    sizeBytes: entry.sizeBytes ?? null,
  };
}

function openInNewTab(url: string) {
  window.open(url, "_blank", "noopener,noreferrer");
}

/** The `…` button: always the single-entry menu. Hovering or focusing it fetches the albums for media entries. */
function DriveEntryMenu({ entry, handlers }: { entry: DriveEntry; handlers: EntryHandlers }) {
  const prefetch = isMediaEntry(entry) ? handlers.loadAlbums : undefined;
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: prefetch only; the button inside is the control
    <span className="inline-flex" onFocus={prefetch} onPointerEnter={prefetch}>
      <Menu
        items={driveEntryMenu(entry, handlers)}
        label={`${t("drive.action.menu")} ${entry.name}`}
        trigger={<MoreHorizontal aria-hidden="true" />}
        triggerVariant="ghost"
      />
    </span>
  );
}

type ActionDialogProps = {
  action: PendingAction | null;
  api: DriveApi;
  /** Ancestors of the open folder, opened in the folder picker. */
  currentPath: string[];
  error: string | null;
  moveTarget: FolderPickerTarget | null;
  onMoveTargetChange: (target: FolderPickerTarget) => void;
  onOpenChange: (open: boolean) => void;
  onSubmit: (event: FormEvent<HTMLFormElement>) => void;
  setValue: (value: string) => void;
  value: string;
};

function ActionDialog({
  action,
  api,
  currentPath,
  error,
  moveTarget,
  onMoveTargetChange,
  onOpenChange,
  onSubmit,
  setValue,
  value,
}: ActionDialogProps) {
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
      <form className="grid gap-3" id="drive-action-form" onSubmit={onSubmit}>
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
            onChange={onMoveTargetChange}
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

function movingEntries(action: PendingAction): DriveEntry[] | null {
  if (action.type === "move") {
    return [action.entry];
  }
  return action.type === "bulk-move" ? action.entries : null;
}

function normalizeBreadcrumbs(items: DriveBreadcrumb[] | undefined, folderId: string | null): DriveBreadcrumb[] {
  if (items && items.length > 0) {
    return [{ folder_id: null, name: t("drive.root") }, ...items.filter((item) => item.folder_id !== null)];
  }

  return [
    { folder_id: null, name: t("drive.root") },
    ...(folderId ? [{ folder_id: folderId, name: t("drive.currentFolder") }] : []),
  ];
}
