import { Search, Send, Trash2 } from "lucide-react";
import { useMemo, useRef, useState } from "react";

import type { AlbumsApi } from "../../api/albums";
import type { DriveApi, DriveAsset } from "../../api/drive";
import { absoluteApiPath } from "../../api/drive";
import type { PhotosApi } from "../../api/photos";
import { restoreTrash } from "../../api/trash";
import { IconButton } from "../../components/IconButton";
import { PageHeader } from "../../components/PageHeader";
import { EmptyState } from "../../components/States";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { copyText } from "../../lib/clipboard";
import { formatMessage } from "../../lib/format";
import type { ImportApi } from "../import/ImportFromTelegramDialog";
import { ImportFromTelegramDialog } from "../import/ImportFromTelegramDialog";
import { QuickLook } from "../quicklook/QuickLook";
import type { QuickLookItem } from "../quicklook/quickLookModel";
import { useQuickLook } from "../quicklook/quickLookModel";
import type { ShareApi, ShareTarget } from "../share/ShareToTelegramDialog";
import { ShareToTelegramDialog } from "../share/ShareToTelegramDialog";
import { AllSpacesChip } from "../spaces/AllSpacesChip";
import { useCurrentSpace, useDestinationText, useSpaceApis } from "../spaces/SpaceContext";
import { spaceName } from "../spaces/spaceModel";
import { useSpaceTransfers } from "../spaces/transfers/useSpaceTransfers";
import { AlbumResults } from "./AlbumResults";
import { DriveActionDialog } from "./DriveActionDialog";
import { DriveAddActions, DriveEmptyActions } from "./DriveAddActions";
import { driveCrumbRenderer } from "./DriveCrumbs";
import { DriveEntries } from "./DriveEntries";
import { openEntry } from "./DriveEntryCards";
import { SelectionBar } from "./DriveSelectionBars";
import { DropOverlay, UploadInputs, UploadStatusPanel } from "./DriveUploadStatus";
import { breadcrumbFolderIds, driveQuickLookItem, entryKey } from "./driveBrowserModel";
import { buildDriveHandlers } from "./driveHandlers";
import { driveBackgroundMenu, supportsBrowserTabs } from "./driveMenus";
import type { DriveEntry } from "./driveModel";
import { albumsFromSearchItems } from "./driveModel";
import { DriveDetailsPane } from "./explorer/DriveDetailsPane";
import { DriveNavPane } from "./explorer/DriveNavPane";
import { DriveQuickAccess } from "./explorer/DriveQuickAccess";
import { DriveStatusBar } from "./explorer/DriveStatusBar";
import { DriveToolbar, DriveViewControls } from "./explorer/DriveToolbar";
import type { DriveLayout, DriveSortState } from "./explorer/types";
import { emptyDriveFilters, gridLayoutFor, listRowHeightFor } from "./explorer/types";
import { useDrivePreferences } from "./explorer/useDrivePreferences";
import { useFolderHistory } from "./explorer/useFolderHistory";
import { useQuickAccess } from "./explorer/useQuickAccess";
import { FolderTree } from "./FolderTree";
import { useDriveActionDialog } from "./useDriveActionDialog";
import { useDriveAlbums } from "./useDriveAlbums";
import { useDriveClipboard } from "./useDriveClipboard";
import { useDriveFocus } from "./useDriveFocus";
import { useDriveKeyboard } from "./useDriveKeyboard";
import { useDriveListing } from "./useDriveListing";
import { useDriveMutations } from "./useDriveMutations";
import { useDriveSelection } from "./useDriveSelection";
import { useDriveUpload } from "./useDriveUpload";
import { useInlineRename } from "./useInlineRename";

export type DriveBrowserProps = {
  /** "Añadir a álbum" on photos and videos (Drive and Photos share asset ids). */
  albumsApi?: Pick<AlbumsApi, "addAlbumItem" | "createAlbum" | "listAlbums">;
  /** The results page searches every space of the person, not only the one on screen. */
  allSpaces?: boolean;
  api?: DriveApi;
  /** Whether "open in a new tab" and "copy link" apply; the desktop host refuses new windows. */
  browserTabs?: boolean;
  copyToClipboard?: (text: string) => Promise<boolean>;
  /**
   * The results page of the app's search box (`/search?q=`): the listing is what this query finds in all of Drive,
   * with the explorer's views, menus and Quick Look but no folder around it (no tree, path, uploads or details pane).
   */
  globalSearch?: string;
  importApi?: ImportApi;
  initialFolderId?: string | null;
  /** "Todos mis espacios" was pressed on the results page. */
  onAllSpacesChange?: (allSpaces: boolean) => void;
  /**
   * Another folder opens; `revealKey` is an entry to focus and select there ("Abrir ubicación" on a search result) and
   * `spaceId` the space of a result found in another one.
   */
  onNavigate?: (folderId: string | null, revealKey?: string, spaceId?: string) => void;
  photosApi?: Pick<PhotosApi, "toggleFavorite">;
  /** Undo for deletes (`POST /trash/restore`). */
  restoreFromTrash?: (ids: string[]) => Promise<unknown>;
  /** An entry (`asset:<id>` or `folder:<id>`) to focus and select once the folder lists it. */
  revealKey?: string | null;
  shareApi?: ShareApi;
};

/** The Drive explorer (`docs/design/drive-explorer.md`): composes the panes and hooks and owns the wiring. */
export function DriveBrowser({
  albumsApi: givenAlbumsApi,
  allSpaces: allSpacesWanted = false,
  api: givenApi,
  browserTabs = supportsBrowserTabs(),
  copyToClipboard = copyText,
  globalSearch,
  importApi,
  initialFolderId = null,
  onAllSpacesChange,
  onNavigate,
  photosApi: givenPhotosApi,
  restoreFromTrash: givenRestore,
  revealKey = null,
  shareApi,
}: DriveBrowserProps) {
  const space = useCurrentSpace();
  const spaceApis = useSpaceApis();
  const albumsApi = givenAlbumsApi ?? spaceApis.albums;
  const api = givenApi ?? spaceApis.drive;
  const photosApi = givenPhotosApi ?? spaceApis.photos;
  const destination = useDestinationText();
  const allSpaces = allSpacesWanted && globalSearch !== undefined && space.sharedSpaces.length > 0;
  const restoreFromTrash = givenRestore ?? (allSpaces ? restoreOneByOne : restoreTrash);
  const { sharedSpaces } = space;
  const allSpacesLabel = useMemo(() => {
    if (!allSpaces) return undefined;
    const names = new Map(sharedSpaces.map((item) => [item.id, spaceName(item)]));
    return (spaceId: string) => names.get(spaceId) ?? t("spaces.personal");
  }, [allSpaces, sharedSpaces]);
  const { preferences, update: updatePreference } = useDrivePreferences();
  const { density, detailsOpen, layout } = preferences;
  const gridLayout = gridLayoutFor(density);
  const listRowHeight = listRowHeightFor(density);
  const setLayout = (next: DriveLayout) => updatePreference("layout", next);
  const [shareTarget, setShareTarget] = useState<ShareTarget | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [pathEditRequest, setPathEditRequest] = useState(0);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const sectionRef = useRef<HTMLElement | null>(null);
  /** Calls into hooks created after the listing (it resets them when another folder is shown). */
  const folderShownRef = useRef(() => {});

  const isGlobalSearch = globalSearch !== undefined;
  const globalQuery = globalSearch?.trim() ?? "";
  const listing = useDriveListing({
    allSpacesLabel,
    api,
    globalSearch: isGlobalSearch ? globalQuery : undefined,
    initialFolderId,
    onFolderShown: () => folderShownRef.current(),
    onNavigate,
    sort: preferences.sort,
  });
  const { breadcrumbs, folderId, reload, showingSearch, visibleEntries } = listing;
  const selection = useDriveSelection(
    visibleEntries,
    layout === "grid" ? gridLayout : { kind: "list", rowHeight: listRowHeight },
  );
  const upload = useDriveUpload({ api, folderId, reload });
  const albums = useDriveAlbums(albumsApi);
  const quickAccess = useQuickAccess(api, listing.reloadKey);
  const quickLookItems = useMemo(
    () => visibleEntries.filter((entry) => entry.kind === "asset").map((entry) => driveQuickLookItem(api, entry)),
    [api, visibleEntries],
  );
  const quickLook = useQuickLook(quickLookItems);
  const focus = useDriveFocus({
    areaRef: selection.areaRef,
    gridLayout,
    initialReveal: revealKey,
    layout,
    listRowHeight,
    openQuickLook: quickLook.open,
    select: selection.selectOnly,
    visibleEntries,
  });
  // The results page shows no folder: opening one leaves it for the explorer.
  const navigate = isGlobalSearch
    ? (nextFolderId: string | null, key?: string, spaceId = spaceOfFolder(nextFolderId)) =>
        spaceId ? onNavigate?.(nextFolderId, key, spaceId) : onNavigate?.(nextFolderId, key)
    : listing.navigate;
  const history = useFolderHistory(folderId, navigate);

  /** With results of every space, a folder opens in its own. */
  function spaceOfFolder(id: string | null): string | undefined {
    return allSpaces ? visibleEntries.find((entry) => entry.kind === "folder" && entry.id === id)?.spaceId : undefined;
  }

  const isElsewhere = (entry: DriveEntry) => allSpaces && entry.spaceId !== undefined && entry.spaceId !== space.id;

  function submitSearch() {
    selection.clear();
    listing.submitSearch();
  }

  function clearSearch() {
    listing.clearSearch();
    selection.clear();
  }

  const setSort = (next: DriveSortState) =>
    showingSearch ? listing.setSearchSort(next) : updatePreference("sort", next);

  const mutations = useDriveMutations({
    api,
    breadcrumbs,
    bumpReloadKey: listing.bumpReloadKey,
    clearSelection: selection.clear,
    copyToClipboard,
    navigate,
    photosApi,
    reload,
    restoreFromTrash,
  });
  const dialog = useDriveActionDialog({
    addToAlbum: albums.addToAlbum,
    albumCreated: albums.albumCreated,
    albumsApi,
    api,
    folderId,
    moveItems: mutations.moveItems,
    reload,
  });
  const clipboard = useDriveClipboard({ breadcrumbs, folderId, moveItems: mutations.moveItems, showingSearch });
  const rename = useInlineRename({
    api,
    openDialog: (entry) => dialog.open({ entry, type: "rename" }),
    refocus: (key) => focus.focusWhenListed(key),
    reload,
    visibleEntries,
  });
  folderShownRef.current = () => {
    selection.anchorRef.current = -1;
    selection.clear();
    rename.reset();
  };
  const transfers = useSpaceTransfers({ onDone: () => void reload() });
  const transferItems = (entries: DriveEntry[]) =>
    entries.some(isElsewhere)
      ? []
      : transfers.itemsFor({
          assetIds: entries.filter((entry) => entry.kind === "asset").map((entry) => entry.id),
          folderIds: entries.filter((entry) => entry.kind === "folder").map((entry) => entry.id),
        });
  const { entryHandlers, folderMenu, menuActions, selectionActions } = buildDriveHandlers({
    albums,
    api,
    breadcrumbs,
    browserTabs,
    currentSpaceId: space.id,
    currentSpaceName: space.name,
    cut: clipboard.cut,
    dialog,
    isElsewhere,
    mutations,
    navigate,
    openLocation,
    openQuickLook: quickLook.open,
    quickAccess,
    rename: rename.start,
    selection,
    share: setShareTarget,
    showingSearch,
    spaceOfFolder,
    transferItems,
  });
  const moveItems = entryHandlers.moveInto;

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
      void mutations.removeEntries([entry]);
    }
  }

  /** A recent or starred file: open its folder, focus it and show it in Quick Look. */
  function openAsset(asset: DriveAsset) {
    const key = `asset:${asset.id}`;
    if (asset.folder_id === folderId && !showingSearch) {
      const index = visibleEntries.findIndex((entry) => entryKey(entry) === key);
      if (index >= 0) {
        focus.focusAt(index);
      }
      quickLook.open(asset.id);
      return;
    }
    focus.focusWhenListed(key, { quickLookAssetId: asset.id });
    navigate(asset.folder_id);
  }

  /** A search result's "Abrir ubicación": open the folder that holds it, then focus and select it there. */
  function openLocation(entry: DriveEntry) {
    if (entry.parentId === undefined) {
      return;
    }
    const key = entryKey(entry);
    focus.focusWhenListed(key, { select: true });
    if (!isGlobalSearch && entry.parentId === folderId) {
      // A search over the open folder: its listing is loaded, so only the search and the filters go.
      clearSearch();
      listing.setFilters(emptyDriveFilters);
    } else if (isGlobalSearch && allSpaces && entry.spaceId) {
      onNavigate?.(entry.parentId, key, entry.spaceId);
    } else {
      navigate(entry.parentId, key);
    }
  }

  function goUp(): boolean {
    if (showingSearch || folderId === null) {
      return false;
    }
    focus.focusWhenListed(`folder:${folderId}`);
    navigate(breadcrumbs[breadcrumbs.length - 2]?.folder_id ?? null);
    return true;
  }

  /** The selection when `index` is part of it (or nothing is focused), else the focused entry. */
  function keyboardTargets(index: number): DriveEntry[] {
    const focused = visibleEntries[index];
    if (selection.selectedEntries.length > 0 && (!focused || selection.isSelected(focused))) {
      return selection.selectedEntries;
    }
    return focused ? [focused] : [];
  }

  useDriveKeyboard({
    anchorRef: selection.anchorRef,
    areaRef: selection.areaRef,
    back: () => {
      if (browserTabs || !history.canBack) return false;
      history.back();
      return true;
    },
    clearSelection: () => {
      const hadSelection = selection.selectedKeys.size > 0;
      selection.clear();
      return clipboard.clear() || hadSelection;
    },
    columns: focus.columns,
    count: visibleEntries.length,
    cut: (index) => {
      const targets = keyboardTargets(index);
      if (targets.some(isElsewhere)) showToast({ message: formatMessage("spaces.mixed", { name: space.name }) });
      else clipboard.cut(targets);
    },
    editPath: () => {
      if (browserTabs || isGlobalSearch) return false;
      setPathEditRequest((current) => current + 1);
      return true;
    },
    focusIndex: focus.focusAt,
    focusSearch: () => searchInputRef.current?.focus(),
    focusedIndex: focus.focusedIndex,
    forward: () => {
      if (browserTabs || !history.canForward) return false;
      history.forward();
      return true;
    },
    nameAt: (index) => visibleEntries[index]?.name ?? "",
    newFolder: isGlobalSearch ? () => {} : dialog.openCreateFolder,
    parent: goUp,
    paste: clipboard.paste,
    remove: (index) => {
      const targets = keyboardTargets(index);
      if (targets === selection.selectedEntries) {
        selectionActions.delete();
      } else if (targets.length > 0) {
        void mutations.removeEntries(targets);
      }
    },
    rename: (index) => {
      const selected = selection.selectedEntries;
      const target = visibleEntries[index] ?? (selected.length === 1 ? selected[0] : undefined);
      if (target) {
        rename.start(target);
      }
    },
    rootRef: sectionRef,
    selectAll: selection.selectAll,
    selectRange: selection.selectRange,
    toggleAt: (index) => {
      const entry = visibleEntries[index];
      if (entry) {
        selection.toggle(entry);
      }
    },
    toggleDetails: () => {
      if (!isGlobalSearch) updatePreference("detailsOpen", !detailsOpen);
    },
    toggleView: () => setLayout(layout === "grid" ? "list" : "grid"),
    upload: () => {
      if (!upload.uploading && !isGlobalSearch) {
        upload.pickFiles();
      }
    },
  });

  const backgroundMenu = () =>
    driveBackgroundMenu({
      allSelected: selection.allVisibleSelected,
      createFolder: dialog.openCreateFolder,
      hasEntries: visibleEntries.length > 0,
      layout,
      paste:
        clipboard.cutItems.length > 0 ? { count: clipboard.cutItems.length, run: () => void clipboard.paste() } : null,
      pickFiles: upload.pickFiles,
      pickFolder: upload.pickFolder,
      refresh: () => void reload(),
      selectAll: selection.selectAll,
      setLayout,
      uploading: upload.uploading,
    });

  async function resolvePath(path: string): Promise<string | null> {
    const resolved = await api.resolvePath(path);
    if (resolved.kind === "asset") {
      throw new Error("not_a_folder");
    }
    return resolved.folder?.id ?? null;
  }

  const addActions = {
    onImport: () => setImportOpen(true),
    pickFiles: upload.pickFiles,
    pickFolder: upload.pickFolder,
    uploading: upload.uploading,
  };
  const { selectedEntries } = selection;
  const paneEntries =
    selectedEntries.length > 0
      ? selectedEntries
      : visibleEntries.filter((entry) => entryKey(entry) === focus.focusedKey);
  const currentName = breadcrumbs[breadcrumbs.length - 1]?.name ?? t("drive.root");

  return (
    <section
      aria-labelledby="drive-title"
      className="relative flex flex-1 flex-col gap-5"
      {...(isGlobalSearch ? {} : upload.dropZoneProps)}
      ref={sectionRef}
    >
      {upload.dragActive && !isGlobalSearch ? <DropOverlay destination={destination} /> : null}

      {isGlobalSearch ? (
        <PageHeader
          actions={showingSearch ? <DriveViewControls layout={layout} onLayoutChange={setLayout} /> : null}
          title={showingSearch ? formatMessage("search.results.title", { query: globalQuery }) : t("search.title")}
          titleId="drive-title"
          variant="toolbar"
        >
          {onAllSpacesChange && space.sharedSpaces.length > 0 ? (
            <AllSpacesChip active={allSpaces} onChange={onAllSpacesChange} />
          ) : null}
        </PageHeader>
      ) : (
        <PageHeader
          actions={<DriveAddActions {...addActions} destination={destination} onNewFolder={dialog.openCreateFolder} />}
          title={t("drive.title")}
          titleId="drive-title"
        >
          <DriveToolbar
            breadcrumbs={breadcrumbs}
            canGoUp={!showingSearch && folderId !== null}
            currentFolderId={folderId}
            detailsOpen={detailsOpen}
            history={history}
            layout={layout}
            onDetailsToggle={() => updatePreference("detailsOpen", !detailsOpen)}
            onLayoutChange={setLayout}
            onNavigate={navigate}
            onSortChange={setSort}
            onUp={() => void goUp()}
            pathEditRequest={pathEditRequest}
            renderCrumb={driveCrumbRenderer({ breadcrumbs, folderMenu, moveItems })}
            resolvePath={resolvePath}
            search={{
              inputRef: searchInputRef,
              onClear: clearSearch,
              onQueryChange: listing.setQuery,
              onScopeChange: listing.setSearchScope,
              onSubmit: submitSearch,
              query: listing.query,
              scope: listing.searchScope,
              showing: showingSearch,
            }}
            sort={listing.activeSort}
          />
        </PageHeader>
      )}

      {isGlobalSearch ? null : <UploadInputs upload={upload} />}

      {isGlobalSearch && !showingSearch ? (
        <EmptyState
          body={t("search.prompt.body")}
          className="flex-1"
          icon={<Search />}
          title={t("search.prompt.title")}
        />
      ) : (
        <div className="flex min-h-0 flex-1 gap-5">
          {isGlobalSearch ? null : (
            <DriveNavPane
              currentFolderId={folderId}
              folderMenu={folderMenu}
              onNavigate={navigate}
              onOpenAsset={openAsset}
              quickAccess={quickAccess}
              tree={
                <FolderTree
                  api={api}
                  breadcrumbs={breadcrumbs}
                  currentFolderId={folderId}
                  embedded
                  folderMenu={folderMenu}
                  onMoveItems={moveItems}
                  onNavigate={navigate}
                  reloadKey={listing.reloadKey}
                />
              }
            />
          )}

          <DriveEntries
            backgroundMenu={backgroundMenu}
            cutKeys={clipboard.cutKeys}
            density={density}
            emptyActions={<DriveEmptyActions {...addActions} />}
            focus={focus}
            footer={
              <DriveStatusBar
                cutCount={clipboard.cutItems.length}
                density={density}
                hiddenByFilters={listing.hiddenByFilters}
                onDensityChange={(next) => updatePreference("density", next)}
                selectedBytes={selectedEntries.reduce((total, entry) => total + (entry.sizeBytes ?? 0), 0)}
                selectedCount={selectedEntries.length}
                total={visibleEntries.length}
              />
            }
            globalSearch={isGlobalSearch}
            gridLayout={gridLayout}
            handlers={entryHandlers}
            header={
              isGlobalSearch ? (
                <AlbumResults
                  albums={albumsFromSearchItems(listing.searchState.data?.items ?? [])}
                  spaceLabel={allSpacesLabel}
                />
              ) : folderId === null && !showingSearch ? (
                // From lg up the nav pane already shows recents and pinned folders (brand.md §12).
                <div className="lg:hidden">
                  <DriveQuickAccess
                    collapsed={preferences.quickAccessCollapsed}
                    onCollapsedChange={(collapsed) => updatePreference("quickAccessCollapsed", collapsed)}
                    onNavigate={navigate}
                    onOpenAsset={openAsset}
                    onUnpin={(id) => menuActions.togglePin({ id, name: "" })}
                    quickAccess={quickAccess}
                    thumbnailUrl={(asset) => (asset.thumbnail_url ? absoluteApiPath(asset.thumbnail_url) : null)}
                  />
                </div>
              ) : null
            }
            isPinned={quickAccess.isPinned}
            layout={layout}
            listRowHeight={listRowHeight}
            listing={listing}
            onClearSearch={clearSearch}
            onSortChange={setSort}
            rename={rename}
            selection={selection}
          />

          {detailsOpen && !isGlobalSearch ? (
            <DriveDetailsPane
              actions={{
                download: menuActions.download,
                isPinned: (entry) => entry.kind === "folder" && quickAccess.isPinned(entry.id),
                open: (entry) => openEntry(entry, entryHandlers),
                rename: rename.start,
                share: menuActions.share,
                toggleFavorite: menuActions.toggleFavorite,
                togglePin: (entry) => menuActions.togglePin({ id: entry.id, name: entry.name }),
              }}
              entries={paneEntries}
              folderSummary={{
                itemCount: listing.entries.length,
                name: currentName,
                totalBytes: listing.entries.reduce((total, entry) => total + (entry.sizeBytes ?? 0), 0),
              }}
              location={breadcrumbs.map((item) => item.name).join(" › ")}
              onClose={() => updatePreference("detailsOpen", false)}
            />
          ) : null}
        </div>
      )}

      {selection.selectionMode ? (
        <SelectionBar
          downloadableCount={selection.downloadableEntries.length}
          onBulkDelete={selectionActions.delete}
          onBulkDownload={selectionActions.download}
          onBulkMove={selectionActions.move}
          onClear={selection.clear}
          selectedCount={selectedEntries.length}
          transferItems={transferItems(selectedEntries)}
        />
      ) : null}

      {isGlobalSearch ? null : (
        <UploadStatusPanel
          destination={destination}
          error={upload.error}
          onDismiss={upload.dismiss}
          progress={upload.progress}
          summary={upload.summary}
        />
      )}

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

      {transfers.dialogs}
      <DriveActionDialog api={api} currentPath={breadcrumbFolderIds(breadcrumbs)} dialog={dialog} />
    </section>
  );
}

/** One request restores items of one space only; results of every space are mixed. */
function restoreOneByOne(ids: string[]): Promise<unknown> {
  return Promise.all(ids.map((id) => restoreTrash([id])));
}
