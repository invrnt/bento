import { Heart, Images, Import, Search, SquareLibrary, X } from "lucide-react";
import type { ReactNode } from "react";
import { useCallback, useMemo, useState } from "react";
import type { AlbumsApi } from "../../api/albums";
import { albumsApi as defaultAlbumsApi } from "../../api/albums";
import type { PhotoAsset, PhotosApi, TimelineFilter } from "../../api/photos";
import { assetDownloadUrl, photosApi } from "../../api/photos";
import { restoreTrash } from "../../api/trash";
import { Button } from "../../components/Button";
import { IconButton } from "../../components/IconButton";
import { Input } from "../../components/Input";
import { PageHeader } from "../../components/PageHeader";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { t } from "../../i18n/dictionary";
import { formatPlural } from "../../lib/format";
import type { ImportApi } from "../import/ImportFromTelegramDialog";
import { ImportFromTelegramDialog } from "../import/ImportFromTelegramDialog";
import type { ShareApi, ShareTarget } from "../share/ShareToTelegramDialog";
import { ShareToTelegramDialog } from "../share/ShareToTelegramDialog";
import { assetLocalDate, localDateString, monthOf } from "./dateGrouping";
import type { PhotoContextMenu } from "./PhotoCard";
import { PhotoLightbox } from "./PhotoLightbox";
import { PhotoSearchResults } from "./PhotoSearchResults";
import { PhotoTimeline } from "./PhotoTimeline";
import { PhotoUploadButton } from "./PhotoUploadButton";
import { photoMenuItems, selectionMenuItems } from "./photoMenus";
import { albumIdOf, timelineEmptyCopy } from "./photosPageModel";
import { BulkBar } from "./timeline/BulkBar";
import { FilterChips } from "./timeline/FilterChips";
import { MemoriesCard, memoriesEnabled } from "./timeline/MemoriesCard";
import { isSelected } from "./timeline/selection";
import type { MemoryItem } from "./timeline/types";
import { UploadDropZone } from "./timeline/UploadDropZone";
import { UploadTray } from "./timeline/UploadTray";
import { useAlbumList } from "./timeline/useAlbumList";
import { useSelection } from "./timeline/useSelection";
import { useMemories, useTimeline, useTimelineIndex } from "./timeline/useTimeline";
import { useUploadQueue } from "./timeline/useUploadQueue";
import { usePhotoActions } from "./usePhotoActions";
import { usePhotoSearch } from "./usePhotoSearch";
import { neighborsToPreload } from "./viewer/usePreloadNeighbors";

export type PhotosPageProps = {
  albumsApi?: AlbumsApi;
  api?: PhotosApi;
  /** Replaces the page header's context line (an album shows its item count). */
  description?: ReactNode;
  /** Shown above the title (an album shows the way back to Álbumes). */
  eyebrow?: ReactNode;
  /** A fixed server-side view (Favoritos, an album…); hides the filter chips, uploads and Recuerdos. */
  fixedFilter?: TimelineFilter;
  importApi?: ImportApi;
  initialQuery?: string;
  /** Called after assets are taken out of the album shown by an `album:<id>` filter. */
  onRemovedFromAlbum?: (assetIds: string[]) => void;
  restoreFromTrash?: (ids: string[]) => Promise<unknown>;
  shareApi?: ShareApi;
  /** Replaces the page title (an album shows its name). */
  title?: ReactNode;
};

export function PhotosPage({
  albumsApi = defaultAlbumsApi,
  api = photosApi,
  description,
  eyebrow,
  fixedFilter,
  importApi,
  initialQuery = "",
  onRemovedFromAlbum,
  restoreFromTrash = restoreTrash,
  shareApi,
  title,
}: PhotosPageProps) {
  const [chosenFilter, setChosenFilter] = useState<TimelineFilter>("all");
  const filter = fixedFilter ?? chosenFilter;
  const isFavorites = fixedFilter === "favorites";
  const main = fixedFilter === undefined;
  const albumId = albumIdOf(filter);
  const today = localDateString();

  const timeline = useTimeline(api, filter);
  const index = useTimelineIndex(api, filter);
  const memories = useMemories(api, today, main && filter === "all" && memoriesEnabled());
  const assets = useMemo(() => timeline.days.flatMap((day) => day.assets), [timeline.days]);
  const orderedIds = useMemo(() => assets.map((asset) => asset.id), [assets]);
  const selection = useSelection(api, filter, orderedIds);
  const albumList = useAlbumList(albumsApi);

  const [scrollToDate, setScrollToDate] = useState<string | null>(null);
  const [query, setQuery] = useState(initialQuery);
  const [shareTarget, setShareTarget] = useState<ShareTarget | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const search = usePhotoSearch(api, query);

  const { refresh: refreshTimeline } = timeline;
  const { reload: reloadIndex } = index;
  const refreshAll = useCallback(async () => {
    reloadIndex();
    await refreshTimeline();
  }, [refreshTimeline, reloadIndex]);

  const uploads = useUploadQueue(api, () => void refreshAll());
  const actions = usePhotoActions({
    albumId,
    albumsApi,
    api,
    assets,
    isFavorites,
    onRemovedFromAlbum,
    refreshAll,
    reloadIndex,
    restoreFromTrash,
    selection,
    timeline,
  });
  const { bulkBusy, nextAsset, previousAsset, selectedAsset, selectedIndex, setSelectedAsset } = actions;

  function openMemory(item: MemoryItem) {
    timeline.jumpTo(item.cursor);
    setScrollToDate(item.day);
  }

  function showUploaded(asset: PhotoAsset) {
    const day = assetLocalDate(asset);
    if (filter !== "all") {
      setChosenFilter("all");
      setScrollToDate(day);
      return;
    }
    const month = index.months.find((entry) => entry.month === monthOf(day));
    timeline.jumpTo(month && index.months[0]?.month !== month.month ? month.first_cursor : null);
    setScrollToDate(day);
  }

  function downloadAsset(asset: PhotoAsset) {
    window.open(assetDownloadUrl(asset), "_blank", "noopener,noreferrer");
  }

  const selectionCount = selection.state.all ? selection.state.all.count : selection.state.ids.size;

  function menuFor(asset: PhotoAsset): PhotoContextMenu {
    const inSelection = isSelected(selection.state, asset.id);
    if (inSelection && (selection.state.all !== null || selectionCount > 1)) {
      return {
        heading: formatPlural(selectionCount, { one: "photos.bulk.count.one", other: "photos.bulk.count.other" }),
        items: () =>
          selectionMenuItems({
            albums: albumList.albums,
            busy: bulkBusy,
            currentAlbumId: albumId,
            onAddToAlbum: (album) => void actions.addToAlbum(album),
            onClear: selection.clear,
            onFavorite: (favorite) => void actions.bulkFavorite(favorite),
            onTrash: () => void actions.trashSelection(),
          }),
        onOpenChange: (open) => {
          if (open) albumList.load();
        },
      };
    }
    return {
      items: () =>
        photoMenuItems(asset, {
          albums: albumList.albums,
          currentAlbumId: albumId,
          onAddToAlbum: (album) => void actions.addToAlbum(album, [asset.id]),
          onDownload: () => downloadAsset(asset),
          onOpen: () => setSelectedAsset(asset),
          onRemoveFromAlbum: () => void actions.removeFromAlbum(asset),
          onSelect: inSelection ? undefined : () => selection.toggle(asset.id),
          onShare: () => setShareTarget({ id: asset.id, name: asset.filename }),
          onToggleFavorite: () => void actions.toggleFavoriteFromMenu(asset),
          onTrash: () => void actions.trashIds([asset.id]),
        }),
      onOpenChange: (open) => {
        if (!open) return;
        albumList.load();
        // Right-clicking outside the selection drops it; the menu then acts on this photo alone.
        if (!inSelection && selectionCount > 0) selection.clear();
      },
    };
  }

  const ready = timeline.status === "ready";
  const empty = ready && timeline.days.length === 0 && timeline.startCursor === null;
  const emptyCopy = timelineEmptyCopy(filter, isFavorites);

  const content = (
    <>
      {timeline.status === "loading" ? <LoadingState label={t("photos.loading")} /> : null}
      {timeline.status === "error" ? (
        <ErrorState
          body={timeline.error ?? t("photos.loadError")}
          onRetry={() => timeline.jumpTo(timeline.startCursor)}
        />
      ) : null}
      {empty ? (
        <EmptyState
          action={
            main && filter === "all" ? (
              <PhotoUploadButton label={t("photos.uploadFirst")} onFiles={uploads.add} variant="secondary" />
            ) : null
          }
          body={t(emptyCopy.body)}
          icon={isFavorites || filter === "favorites" ? <Heart /> : albumId ? <SquareLibrary /> : <Images />}
          title={t(emptyCopy.title)}
        />
      ) : null}
      {ready && !empty ? (
        <PhotoTimeline
          header={main ? <MemoriesCard items={memories} onOpen={openMemory} today={today} /> : null}
          menuFor={menuFor}
          months={index.months}
          onOpen={setSelectedAsset}
          onScrollTargetDone={() => setScrollToDate(null)}
          onSelectDay={actions.onSelectDay}
          onTrash={actions.trashFromGrid}
          resetKey={filter}
          scrollToDate={timeline.reloading ? null : scrollToDate}
          selection={selection}
          showFavoriteMarkers={!isFavorites && filter !== "favorites"}
          timeline={timeline}
        />
      ) : null}
    </>
  );

  return (
    <div className="relative flex w-full flex-1 flex-col gap-3">
      <PageHeader
        actions={
          <>
            <Input
              hideLabel
              label={t("photos.searchLabel")}
              leadingIcon={<Search />}
              onChange={(event) => setQuery(event.currentTarget.value)}
              placeholder={t("photos.searchPlaceholder")}
              trailing={
                query ? (
                  <IconButton icon={<X />} label={t("photos.searchClear")} onClick={() => setQuery("")} size="sm" />
                ) : null
              }
              type="search"
              value={query}
              wrapperClassName="w-full sm:w-72"
            />
            {main ? (
              <>
                <Button leadingIcon={<Import />} onClick={() => setImportOpen(true)}>
                  {t("import.action")}
                </Button>
                <PhotoUploadButton onFiles={uploads.add} />
              </>
            ) : null}
          </>
        }
        description={
          description ?? (
            // The default context line stays for screen readers only; the photos start right under the toolbar.
            <span className="sr-only">{isFavorites ? t("favorites.subtitle") : t("photos.subtitle")}</span>
          )
        }
        eyebrow={eyebrow}
        title={title ?? (isFavorites ? t("favorites.title") : t("photos.title"))}
        variant="toolbar"
      >
        {/* Same height with chips, the selection bar or nothing, so selecting never shifts the grid. */}
        <div className="flex min-h-12 w-full min-w-0 items-center">
          {selectionCount > 0 ? (
            <div className="w-full min-w-0">
              <BulkBar
                albums={albumList.albums}
                busy={bulkBusy}
                count={selectionCount}
                currentAlbumId={albumId}
                onAddToAlbum={(album) => void actions.addToAlbum(album)}
                onClear={selection.clear}
                onFavorite={(favorite) => void actions.bulkFavorite(favorite)}
                onLoadAlbums={albumList.load}
                onTrash={() => void actions.trashSelection()}
              />
            </div>
          ) : main ? (
            <FilterChips onChange={setChosenFilter} value={chosenFilter} />
          ) : null}
        </div>
      </PageHeader>

      {query.trim() ? (
        <PhotoSearchResults items={search.results} onOpen={actions.openSearchResult} state={search.state} />
      ) : null}

      {main ? (
        <UploadDropZone onFiles={uploads.add}>{content}</UploadDropZone>
      ) : (
        <div className="relative flex min-h-0 flex-1 flex-col">{content}</div>
      )}

      <UploadTray items={uploads.items} onClose={uploads.clear} onRetry={uploads.retryFailed} onShow={showUploaded} />
      <PhotoLightbox
        api={api}
        asset={selectedAsset}
        onAssetChange={(updated) => {
          actions.replaceAsset(updated);
          void refreshAll();
        }}
        onClose={() => setSelectedAsset(null)}
        onDelete={(asset) => void actions.trashIds([asset.id])}
        onNext={nextAsset ? () => setSelectedAsset(nextAsset) : undefined}
        onPrevious={previousAsset ? () => setSelectedAsset(previousAsset) : undefined}
        onShare={(asset) => setShareTarget({ id: asset.id, name: asset.filename })}
        onToggleFavorite={(asset) => void actions.toggleFavorite(asset)}
        position={selectedIndex >= 0 ? { index: selectedIndex, total: assets.length } : undefined}
        preload={neighborsToPreload(assets, selectedIndex)}
      />
      <ShareToTelegramDialog api={shareApi} onClose={() => setShareTarget(null)} target={shareTarget} />
      <ImportFromTelegramDialog api={importApi} onClose={() => setImportOpen(false)} open={importOpen} />
    </div>
  );
}
