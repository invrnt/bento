import {
  BrushCleaning,
  ChevronDown,
  Heart,
  ImageDown,
  Images,
  Import,
  Link2,
  Play,
  Search,
  Send,
  SquareLibrary,
  X,
} from "lucide-react";
import type { ReactElement, ReactNode } from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { AlbumsApi } from "../../api/albums";
import type { PhotoAsset, PhotosApi, TimelineFilter } from "../../api/photos";
import { assetDownloadUrl, assetThumbnailUrl } from "../../api/photos";
import type { TakeoutApi } from "../../api/takeout";
import { restoreTrash } from "../../api/trash";
import { Button } from "../../components/Button";
import type { MenuItem } from "../../components/Menu";
import { Menu } from "../../components/Menu";
import { PageHeader } from "../../components/PageHeader";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { formatMessage, formatPlural } from "../../lib/format";
import { downloadAssets } from "../downloads/assetDownloads";
import type { ImportApi } from "../import/ImportFromTelegramDialog";
import { ImportFromTelegramDialog } from "../import/ImportFromTelegramDialog";
import type { PublicLinkApi, PublicLinkTarget } from "../share/PublicLinkDialog";
import { PublicLinkDialog } from "../share/PublicLinkDialog";
import type { ShareApi, ShareTarget } from "../share/ShareToTelegramDialog";
import { ShareToTelegramDialog } from "../share/ShareToTelegramDialog";
import { usePublicLinksAvailable } from "../share/usePublicLinks";
import { AllSpacesChip } from "../spaces/AllSpacesChip";
import { SpaceNewsStrip } from "../spaces/news/SpaceNewsStrip";
import { useCurrentSpace, useDestinationText, useSpaceApis } from "../spaces/SpaceContext";
import { useSpaceTransfers } from "../spaces/transfers/useSpaceTransfers";
import { TakeoutImportDialog } from "../takeout/TakeoutImportDialog";
import { assetLocalDate, localDateString, monthOf } from "./dateGrouping";
import type { PhotoContextMenu } from "./PhotoCard";
import { PhotoLightbox } from "./PhotoLightbox";
import { PhotoTimeline } from "./PhotoTimeline";
import { PhotoUploadButton } from "./PhotoUploadButton";
import { photoMenuItems, selectionMenuItems } from "./photoMenus";
import { albumIdOf, timelineEmptyCopy } from "./photosPageModel";
import { Slideshow } from "./slideshow/Slideshow";
import type { SlideshowSource } from "./slideshow/slideshowSource";
import { BulkBar } from "./timeline/BulkBar";
import { FilterChips } from "./timeline/FilterChips";
import { MemoriesCard, memoriesEnabled } from "./timeline/MemoriesCard";
import { isSelected } from "./timeline/selection";
import type { MemoryItem, TimelineMonth } from "./timeline/types";
import { UploadDropZone } from "./timeline/UploadDropZone";
import { UploadTray } from "./timeline/UploadTray";
import { useAlbumList } from "./timeline/useAlbumList";
import { useSelection } from "./timeline/useSelection";
import { useMemories, useTimeline, useTimelineIndex } from "./timeline/useTimeline";
import { useUploadQueue } from "./timeline/useUploadQueue";
import { usePhotoActions } from "./usePhotoActions";
import { usePhotoSearch } from "./usePhotoSearch";
import { neighborsToPreload } from "./viewer/usePreloadNeighbors";

/** One more action on the selected photos and in a photo's menu (a person's page: "No es Ana"). */
export type PhotoPageAction = {
  icon: ReactElement;
  id: string;
  label: string;
  /** Resolves once done; the page then clears the selection and reloads. */
  run: (assetIds: string[]) => Promise<unknown>;
};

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
  /** Leaves the search results for the timeline (the route drops `?q=`). */
  onClearSearch?: () => void;
  /** Opens Limpieza (the guided cleanup) from the timeline's toolbar. */
  onOpenCleanup?: () => void;
  /** Runs the shown query over every space of the person. */
  onSearchAllSpaces?: () => void;
  /** Runs the shown query over all of Bento (the results page). */
  onSearchEverywhere?: () => void;
  /** See [`PhotoPageAction`]. */
  pageAction?: PhotoPageAction;
  /** Called after assets are taken out of the album shown by an `album:<id>` filter. */
  onRemovedFromAlbum?: (assetIds: string[]) => void;
  /** A search from the app's search box: the grid shows the photos it finds in place of the timeline. */
  query?: string;
  restoreFromTrash?: (ids: string[]) => Promise<unknown>;
  shareApi?: ShareApi;
  publicLinkApi?: PublicLinkApi;
  /** Google Takeout import API (tests pass a fake). */
  takeoutApi?: TakeoutApi;
  /** Replaces the page title (an album shows its name). */
  title?: ReactNode;
};

const noMonths: TimelineMonth[] = [];

export function PhotosPage({
  albumsApi: givenAlbumsApi,
  api: givenApi,
  description,
  eyebrow,
  fixedFilter,
  importApi,
  onClearSearch,
  onOpenCleanup,
  onRemovedFromAlbum,
  onSearchAllSpaces,
  onSearchEverywhere,
  pageAction,
  query = "",
  restoreFromTrash = restoreTrash,
  shareApi,
  publicLinkApi,
  takeoutApi,
  title,
}: PhotosPageProps) {
  const space = useCurrentSpace();
  const spaceApis = useSpaceApis();
  const albumsApi = givenAlbumsApi ?? spaceApis.albums;
  const api = givenApi ?? spaceApis.photos;
  const destination = useDestinationText();
  const [chosenFilter, setChosenFilter] = useState<TimelineFilter>("all");
  const filter = fixedFilter ?? chosenFilter;
  const isFavorites = fixedFilter === "favorites";
  const main = fixedFilter === undefined;
  const albumId = albumIdOf(filter);
  const today = localDateString();

  const searchQuery = query.trim();
  const searching = searchQuery !== "";
  const library = useTimeline(api, filter);
  const found = usePhotoSearch(api, searchQuery);
  // The search results take the timeline's place, in its shape: the grid, selection, menus and viewer are the same.
  const timeline = searching ? found : library;
  const index = useTimelineIndex(api, filter);
  const memories = useMemories(api, today, main && filter === "all" && memoriesEnabled() && !searching);
  const assets = useMemo(() => timeline.days.flatMap((day) => day.assets), [timeline.days]);
  const orderedIds = useMemo(() => assets.map((asset) => asset.id), [assets]);
  const librarySelection = useSelection(api, filter, orderedIds);
  const { clear: clearSelection, setDay: selectIds } = librarySelection;
  // "Select all" over results is the results, not the server-side selection of the whole library.
  const selection = searching
    ? { ...librarySelection, selectAll: async () => selectIds(orderedIds, true) }
    : librarySelection;
  const albumList = useAlbumList(albumsApi);

  const [scrollToDate, setScrollToDate] = useState<string | null>(null);
  const [shareTarget, setShareTarget] = useState<ShareTarget | null>(null);
  const [publicLinkTarget, setPublicLinkTarget] = useState<PublicLinkTarget | null>(null);
  const publicLinksAvailable = usePublicLinksAvailable(publicLinkApi?.list);
  // Public links read the photo from this device's own library, so shared spaces do not offer them.
  const publicLinkFor = (
    asset: Pick<PhotoAsset, "filename" | "id" | "kind" | "mime_type" | "thumbnail_etag" | "thumbnail_url">,
  ) =>
    publicLinksAvailable && !space.shared && (asset.kind === "image" || asset.kind === "video")
      ? () =>
          setPublicLinkTarget({
            id: asset.id,
            kind: asset.kind === "video" ? "video" : "photo",
            mimeType: asset.mime_type,
            name: asset.filename,
            thumbnailUrl: asset.thumbnail_etag === null ? null : assetThumbnailUrl(asset, 256),
          })
      : undefined;
  const [importOpen, setImportOpen] = useState(false);
  const [takeoutOpen, setTakeoutOpen] = useState(false);
  const [slideshow, setSlideshow] = useState<SlideshowSource | null>(null);

  // biome-ignore lint/correctness/useExhaustiveDependencies: searchQuery is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    clearSelection();
  }, [clearSelection, searchQuery]);

  const { refresh: refreshLibrary } = library;
  const { refresh: refreshFound } = found;
  // Changes made on the results (a favorite, a rotation) show in the timeline once the search is left.
  const wasSearching = useRef(searching);
  useEffect(() => {
    if (wasSearching.current && !searching) void refreshLibrary();
    wasSearching.current = searching;
  }, [refreshLibrary, searching]);
  const { reload: reloadIndex } = index;
  const refreshAll = useCallback(async () => {
    reloadIndex();
    await Promise.all([refreshLibrary(), searching ? refreshFound() : Promise.resolve()]);
  }, [refreshFound, refreshLibrary, reloadIndex, searching]);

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
  const transfers = useSpaceTransfers({ onDone: () => void refreshAll() });
  const selectionTransfers = () => [
    ...selectionPublicLinkItem(),
    ...transfers.itemsFor({
      onStarted: selection.clear,
      ...(selection.state.all
        ? { count: selection.state.all.count, selectionId: selection.state.all.selection_id }
        : { assetIds: [...selection.state.ids], folderIds: [] }),
    }),
  ];
  // Several photos and videos as one link, in the order they show; "select all" has no ids here, so it offers none.
  const selectionPublicLinkItem = (): MenuItem[] => {
    if (!publicLinksAvailable || space.shared || selection.state.all || selection.state.ids.size < 2) return [];
    const chosen = assets.filter(
      (asset) => selection.state.ids.has(asset.id) && (asset.kind === "image" || asset.kind === "video"),
    );
    if (chosen.length < 2) return [];
    const videos = chosen.filter((asset) => asset.kind === "video").length;
    const first = chosen[0];
    return [
      {
        icon: <Link2 />,
        id: "public-link",
        label: t("publicLink.action"),
        onSelect: () =>
          setPublicLinkTarget({
            albumId: null,
            assetIds: chosen.map((asset) => asset.id),
            id: `selection:${chosen.map((asset) => asset.id).join(",")}`,
            kind: "album",
            name: formatMessage("publicLink.selectionTitle", { count: chosen.length }),
            photos: chosen.length - videos,
            thumbnailUrl: first && first.thumbnail_etag !== null ? assetThumbnailUrl(first, 256) : null,
            videos,
          }),
      },
    ];
  };
  const { bulkBusy, nextAsset, previousAsset, selectedAsset, selectedIndex, setSelectedAsset } = actions;
  const [pageActionBusy, setPageActionBusy] = useState(false);
  async function runPageAction(assetIds: string[]) {
    if (!pageAction || assetIds.length === 0) return;
    setPageActionBusy(true);
    try {
      await pageAction.run(assetIds);
      selection.clear();
      await refreshAll();
    } finally {
      setPageActionBusy(false);
    }
  }
  // A selection of "everything" has no ids on this side: the page action needs them.
  const selectedIds = selection.state.all ? null : [...selection.state.ids];
  const pageActionItem = (assetIds: string[] | null): MenuItem[] =>
    pageAction
      ? [
          {
            disabled: pageActionBusy || !assetIds?.length,
            icon: pageAction.icon,
            id: pageAction.id,
            label: pageAction.label,
            onSelect: () => void runPageAction(assetIds ?? []),
          },
        ]
      : [];

  function closeSlideshow(last: PhotoAsset | null) {
    // Started from the viewer: go back to it on the photo the slideshow ended on.
    if (slideshow?.kind === "assets" && last) setSelectedAsset(last);
    setSlideshow(null);
  }

  function openMemory(item: MemoryItem) {
    library.jumpTo(item.cursor);
    setScrollToDate(item.day);
  }

  async function openNews(assetId: string) {
    try {
      setSelectedAsset(await api.getPhoto(assetId));
    } catch {
      showToast({ message: t("photos.loadError"), tone: "danger" });
    }
  }

  function showUploaded(asset: PhotoAsset) {
    const day = assetLocalDate(asset);
    if (searching) {
      onClearSearch?.();
      setScrollToDate(day);
      return;
    }
    if (filter !== "all") {
      setChosenFilter("all");
      setScrollToDate(day);
      return;
    }
    const month = index.months.find((entry) => entry.month === monthOf(day));
    library.jumpTo(month && index.months[0]?.month !== month.month ? month.first_cursor : null);
    setScrollToDate(day);
  }

  function downloadAsset(asset: PhotoAsset) {
    void downloadAssets([
      { href: assetDownloadUrl(asset), id: asset.id, name: asset.filename, sizeBytes: asset.size_bytes },
    ]);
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
            transferItems: [...pageActionItem(selectedIds), ...selectionTransfers()],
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
          onPublicLink: publicLinkFor(asset),
          onShare: () =>
            setShareTarget({ hasPlayback: Boolean(asset.playback_url), id: asset.id, name: asset.filename }),
          onToggleFavorite: () => void actions.toggleFavoriteFromMenu(asset),
          onTrash: () => void actions.trashIds([asset.id]),
          transferItems: [
            ...pageActionItem([asset.id]),
            ...transfers.itemsFor({ assetIds: [asset.id], folderIds: [] }),
          ],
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
  const clearSearchButton = onClearSearch ? (
    <Button leadingIcon={<X />} onClick={onClearSearch} size="sm" variant="ghost">
      {t("photos.searchClear")}
    </Button>
  ) : null;

  const favoritesTitle = space.shared
    ? formatMessage("spaces.favorites.title", { name: space.name })
    : t("favorites.title");

  const content = (
    <>
      {timeline.status === "loading" ? (
        <LoadingState label={t(searching ? "photos.searching" : "photos.loading")} />
      ) : null}
      {timeline.status === "error" ? (
        <ErrorState
          body={searching ? t("photos.searchError") : (timeline.error ?? t("photos.loadError"))}
          onRetry={() => (searching ? void found.refresh() : library.jumpTo(library.startCursor))}
        />
      ) : null}
      {empty && searching ? (
        <EmptyState
          action={
            onSearchEverywhere ? (
              <Button leadingIcon={<Search />} onClick={onSearchEverywhere} variant="secondary">
                {t("photos.searchEverywhere")}
              </Button>
            ) : null
          }
          body={t("photos.searchEmptyBody")}
          icon={<Search />}
          title={t("photos.searchEmptyTitle")}
        />
      ) : null}
      {empty && !searching ? (
        <EmptyState
          action={
            main && filter === "all" ? (
              <PhotoUploadButton
                destination={destination}
                destinationShown
                label={t("photos.uploadFirst")}
                onFiles={uploads.add}
                variant="secondary"
              />
            ) : null
          }
          body={
            space.shared && emptyCopy.body === "photos.emptyBody"
              ? formatMessage("photos.emptyBody.shared", { space: space.name })
              : t(emptyCopy.body)
          }
          icon={isFavorites || filter === "favorites" ? <Heart /> : albumId ? <SquareLibrary /> : <Images />}
          title={t(emptyCopy.title)}
        />
      ) : null}
      {ready && !empty ? (
        <PhotoTimeline
          header={
            main && !searching ? (
              <MemoriesCard
                items={memories}
                onOpen={openMemory}
                onPlay={(memory) => setSlideshow({ kind: "memory", memory })}
                today={today}
              />
            ) : null
          }
          menuFor={menuFor}
          months={searching ? noMonths : index.months}
          onOpen={setSelectedAsset}
          onScrollTargetDone={() => setScrollToDate(null)}
          onSelectDay={actions.onSelectDay}
          onTrash={actions.trashFromGrid}
          resetKey={searching ? `search:${searchQuery}` : filter}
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
          main ? (
            <>
              {onOpenCleanup ? (
                <Button leadingIcon={<BrushCleaning aria-hidden="true" />} onClick={onOpenCleanup} variant="ghost">
                  {t("cleanup.open")}
                </Button>
              ) : null}
              <Menu
                items={[
                  { icon: <Send />, id: "telegram", label: t("import.action"), onSelect: () => setImportOpen(true) },
                  // A Takeout always goes to Mi espacio.
                  ...(space.shared
                    ? []
                    : [
                        {
                          icon: <ImageDown />,
                          id: "takeout",
                          label: t("takeout.action"),
                          onSelect: () => setTakeoutOpen(true),
                        },
                      ]),
                ]}
                label={t("photos.import.menu")}
                trigger={
                  <>
                    <Import aria-hidden="true" />
                    <span>{t("photos.import.menu")}</span>
                    <ChevronDown aria-hidden="true" />
                  </>
                }
                triggerClassName="h-9 rounded-md px-3.5"
              />
              <PhotoUploadButton destination={destination} onFiles={uploads.add} />
            </>
          ) : (isFavorites || albumId) && ready && !empty ? (
            // Favoritos and an album play whole, beyond the pages loaded in the grid.
            <Button
              leadingIcon={<Play />}
              onClick={() => setSlideshow({ filter, kind: "timeline" })}
              size="sm"
              variant="secondary"
            >
              {t("slideshow.start")}
            </Button>
          ) : null
        }
        description={
          description ?? (
            // The default context line stays for screen readers only; the photos start right under the toolbar.
            <span className="sr-only">{isFavorites ? t("favorites.subtitle") : t("photos.subtitle")}</span>
          )
        }
        eyebrow={eyebrow}
        title={title ?? (isFavorites ? favoritesTitle : t("photos.title"))}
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
                pageAction={
                  pageAction
                    ? {
                        busy: pageActionBusy || !selectedIds?.length,
                        icon: pageAction.icon,
                        label: pageAction.label,
                        onClick: () => void runPageAction(selectedIds ?? []),
                      }
                    : undefined
                }
                transferItems={selectionTransfers()}
              />
            </div>
          ) : searching ? (
            <section
              aria-label={t("photos.searchResultsLabel")}
              className="flex min-w-0 flex-wrap items-center gap-x-3"
            >
              <h2 className="min-w-0 truncate text-base font-medium text-ink">
                {formatMessage("search.results.title", { query: searchQuery })}
              </h2>
              {ready ? (
                <span className="text-sm tabular-nums text-ink-subtle">
                  {formatPlural(assets.length, { one: "photos.searchCount.one", other: "photos.searchCount.other" })}
                </span>
              ) : null}
              {onSearchAllSpaces ? <AllSpacesChip active={false} onChange={onSearchAllSpaces} /> : null}
              {clearSearchButton}
            </section>
          ) : main ? (
            <FilterChips onChange={setChosenFilter} value={chosenFilter} />
          ) : null}
        </div>
      </PageHeader>

      {main ? (
        <UploadDropZone destination={destination} onFiles={uploads.add}>
          {space.shared && filter === "all" && !searching ? (
            <SpaceNewsStrip onOpenAsset={(assetId) => void openNews(assetId)} space={space.shared} />
          ) : null}
          {content}
        </UploadDropZone>
      ) : (
        <div className="relative flex min-h-0 flex-1 flex-col">{content}</div>
      )}

      <UploadTray
        destination={destination}
        items={uploads.items}
        onClose={uploads.clear}
        onRetry={uploads.retryFailed}
        onShow={showUploaded}
      />
      <PhotoLightbox
        api={api}
        asset={selectedAsset}
        onAssetChange={(updated) => {
          actions.replaceAsset(updated);
          void refreshAll();
        }}
        onClose={() => setSelectedAsset(null)}
        onDelete={(asset) => void actions.trashIds([asset.id])}
        onEditedCopy={(copy) => {
          setSelectedAsset(copy);
          void refreshAll();
        }}
        onNext={nextAsset ? () => setSelectedAsset(nextAsset) : undefined}
        onPrevious={previousAsset ? () => setSelectedAsset(previousAsset) : undefined}
        onPublicLink={publicLinksAvailable && !space.shared ? (asset) => publicLinkFor(asset)?.() : undefined}
        onShare={(asset) =>
          setShareTarget({ hasPlayback: Boolean(asset.playback_url), id: asset.id, name: asset.filename })
        }
        onSlideshow={
          selectedIndex >= 0
            ? (asset) => {
                setSlideshow({ assets, kind: "assets", startId: asset.id });
                setSelectedAsset(null);
              }
            : undefined
        }
        onToggleFavorite={(asset) => void actions.toggleFavorite(asset)}
        position={selectedIndex >= 0 ? { index: selectedIndex, total: assets.length } : undefined}
        preload={neighborsToPreload(assets, selectedIndex)}
      />
      {slideshow ? <Slideshow api={api} onClose={closeSlideshow} source={slideshow} /> : null}
      {transfers.dialogs}
      <ShareToTelegramDialog api={shareApi} onClose={() => setShareTarget(null)} target={shareTarget} />
      <PublicLinkDialog api={publicLinkApi} onClose={() => setPublicLinkTarget(null)} target={publicLinkTarget} />
      <ImportFromTelegramDialog api={importApi} onClose={() => setImportOpen(false)} open={importOpen} />
      <TakeoutImportDialog api={takeoutApi} onClose={() => setTakeoutOpen(false)} open={takeoutOpen} />
    </div>
  );
}
