import { Send, Trash2 } from "lucide-react";
import { useMemo, useState } from "react";

import type { AlbumsApi } from "../../api/albums";
import { albumsApi as defaultAlbumsApi } from "../../api/albums";
import type { DriveApi } from "../../api/drive";
import { driveApi } from "../../api/drive";
import type { PhotosApi } from "../../api/photos";
import { photosApi as defaultPhotosApi } from "../../api/photos";
import { restoreTrash } from "../../api/trash";
import { IconButton } from "../../components/IconButton";
import { PageHeader } from "../../components/PageHeader";
import { t } from "../../i18n/dictionary";
import { copyText } from "../../lib/clipboard";
import type { ImportApi } from "../import/ImportFromTelegramDialog";
import { ImportFromTelegramDialog } from "../import/ImportFromTelegramDialog";
import { QuickLook } from "../quicklook/QuickLook";
import type { QuickLookItem } from "../quicklook/quickLookModel";
import { useQuickLook } from "../quicklook/quickLookModel";
import type { ShareApi, ShareTarget } from "../share/ShareToTelegramDialog";
import { ShareToTelegramDialog } from "../share/ShareToTelegramDialog";
import { DriveActionDialog } from "./DriveActionDialog";
import { DriveBreadcrumbs } from "./DriveBreadcrumbs";
import { DriveEntries } from "./DriveEntries";
import { SelectionBar } from "./DriveSelectionBars";
import { DriveAddActions, DriveEmptyActions, DriveToolbar } from "./DriveToolbar";
import { DropOverlay, UploadInputs, UploadStatusPanel } from "./DriveUploadStatus";
import type { LayoutMode } from "./driveBrowserModel";
import { breadcrumbFolderIds, driveQuickLookItem } from "./driveBrowserModel";
import { buildDriveHandlers } from "./driveHandlers";
import { driveBackgroundMenu, supportsBrowserTabs } from "./driveMenus";
import { FolderTree } from "./FolderTree";
import { useDriveActionDialog } from "./useDriveActionDialog";
import { useDriveAlbums } from "./useDriveAlbums";
import { useDriveListing } from "./useDriveListing";
import { useDriveMutations } from "./useDriveMutations";
import { useDriveSelection } from "./useDriveSelection";
import { useDriveUpload } from "./useDriveUpload";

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
  const [layout, setLayout] = useState<LayoutMode>("grid");
  const [shareTarget, setShareTarget] = useState<ShareTarget | null>(null);
  const [importOpen, setImportOpen] = useState(false);

  const listing = useDriveListing(api, initialFolderId, onNavigate);
  const { breadcrumbs, folderId, reload, showingSearch, visibleEntries } = listing;
  const selection = useDriveSelection(visibleEntries, layout);
  const upload = useDriveUpload({ api, folderId, reload });
  const albums = useDriveAlbums(albumsApi);
  const quickLookItems = useMemo(
    () => visibleEntries.filter((entry) => entry.kind === "asset").map((entry) => driveQuickLookItem(api, entry)),
    [api, visibleEntries],
  );
  const quickLook = useQuickLook(quickLookItems);

  function navigate(nextFolderId: string | null) {
    selection.clear();
    listing.navigate(nextFolderId);
  }

  function submitSearch() {
    selection.clear();
    listing.submitSearch();
  }

  function clearSearch() {
    listing.clearSearch();
    selection.clear();
  }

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
  const { entryHandlers, folderMenu, selectionActions } = buildDriveHandlers({
    albums,
    api,
    breadcrumbs,
    browserTabs,
    dialog,
    mutations,
    navigate,
    openQuickLook: quickLook.open,
    selection,
    share: setShareTarget,
    showingSearch,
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

  const backgroundMenu = () =>
    driveBackgroundMenu({
      allSelected: selection.allVisibleSelected,
      createFolder: () => dialog.open({ type: "create-folder" }),
      hasEntries: visibleEntries.length > 0,
      layout,
      pickFiles: upload.pickFiles,
      pickFolder: upload.pickFolder,
      refresh: () => void reload(),
      selectAll: selection.selectAll,
      setLayout,
      uploading: upload.uploading,
    });

  const addActions = {
    onImport: () => setImportOpen(true),
    pickFiles: upload.pickFiles,
    pickFolder: upload.pickFolder,
    uploading: upload.uploading,
  };

  return (
    <section aria-labelledby="drive-title" className="relative flex flex-1 flex-col gap-5" {...upload.dropZoneProps}>
      {upload.dragActive ? <DropOverlay /> : null}

      <PageHeader
        actions={<DriveAddActions {...addActions} />}
        description={
          <DriveBreadcrumbs
            breadcrumbs={breadcrumbs}
            folderId={folderId}
            folderMenu={folderMenu}
            moveItems={moveItems}
            navigate={navigate}
          />
        }
        title={t("drive.title")}
        titleId="drive-title"
      >
        <DriveToolbar
          canSubmitSearch={listing.canSubmitSearch}
          layout={layout}
          onClearSearch={clearSearch}
          onLayoutChange={setLayout}
          onNewFolder={dialog.openCreateFolder}
          onQueryChange={listing.setQuery}
          onSubmitSearch={submitSearch}
          query={listing.query}
          showingSearch={showingSearch}
        />
      </PageHeader>

      <UploadInputs upload={upload} />

      <div className="flex min-h-0 flex-1 gap-5">
        <FolderTree
          api={api}
          breadcrumbs={breadcrumbs}
          currentFolderId={folderId}
          folderMenu={folderMenu}
          onMoveItems={moveItems}
          onNavigate={navigate}
          reloadKey={listing.reloadKey}
        />

        <DriveEntries
          backgroundMenu={backgroundMenu}
          emptyActions={<DriveEmptyActions {...addActions} />}
          handlers={entryHandlers}
          itemsState={listing.itemsState}
          layout={layout}
          onClearSearch={clearSearch}
          searchState={listing.searchState}
          selection={selection}
          showingSearch={showingSearch}
          visibleEntries={visibleEntries}
        />
      </div>

      {selection.selectionMode ? (
        <SelectionBar
          downloadableCount={selection.downloadableEntries.length}
          onBulkDelete={selectionActions.delete}
          onBulkDownload={selectionActions.download}
          onBulkMove={selectionActions.move}
          onClear={selection.clear}
          selectedCount={selection.selectedEntries.length}
        />
      ) : null}

      <UploadStatusPanel
        error={upload.error}
        onDismiss={upload.dismiss}
        progress={upload.progress}
        summary={upload.summary}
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

      <DriveActionDialog api={api} currentPath={breadcrumbFolderIds(breadcrumbs)} dialog={dialog} />
    </section>
  );
}
