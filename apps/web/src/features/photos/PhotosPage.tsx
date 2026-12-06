import { Heart, Images, Import, Search, Sparkles, SquareLibrary, SquareMinus, Trash2, X } from "lucide-react";
import type { ReactNode } from "react";
import { useCallback, useEffect, useMemo, useState } from "react";
import type { Album, AlbumsApi } from "../../api/albums";
import { albumsApi as defaultAlbumsApi } from "../../api/albums";
import type { PhotoAsset, PhotosApi, SearchPhotoResult, TimelineFilter } from "../../api/photos";
import { assetDownloadUrl, photosApi } from "../../api/photos";
import { restoreTrash } from "../../api/trash";
import { Button } from "../../components/Button";
import { IconButton } from "../../components/IconButton";
import { Input } from "../../components/Input";
import { PageHeader } from "../../components/PageHeader";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { Thumbnail } from "../../components/Thumbnail";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { formatMessage, formatNumber, formatPlural } from "../../lib/format";
import type { ImportApi } from "../import/ImportFromTelegramDialog";
import { ImportFromTelegramDialog } from "../import/ImportFromTelegramDialog";
import type { ShareApi, ShareTarget } from "../share/ShareToTelegramDialog";
import { ShareToTelegramDialog } from "../share/ShareToTelegramDialog";
import { deleteWithUndo } from "../trash/undoableDelete";
import { assetLocalDate, localDateString, monthOf } from "./dateGrouping";
import type { PhotoContextMenu } from "./PhotoCard";
import { PhotoLightbox } from "./PhotoLightbox";
import { PhotoTimeline } from "./PhotoTimeline";
import { PhotoUploadButton } from "./PhotoUploadButton";
import { photoMenuItems, selectionMenuItems } from "./photoMenus";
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

type SearchState = "idle" | "loading" | "ready" | "error";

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
  const albumId = filter.startsWith("album:") ? filter.slice("album:".length) : null;
  const today = localDateString();

  const timeline = useTimeline(api, filter);
  const index = useTimelineIndex(api, filter);
  const memories = useMemories(api, today, main && filter === "all" && memoriesEnabled());
  const assets = useMemo(() => timeline.days.flatMap((day) => day.assets), [timeline.days]);
  const orderedIds = useMemo(() => assets.map((asset) => asset.id), [assets]);
  const selection = useSelection(api, filter, orderedIds);
  const albumList = useAlbumList(albumsApi);

  const [selectedAsset, setSelectedAsset] = useState<PhotoAsset | null>(null);
  const [scrollToDate, setScrollToDate] = useState<string | null>(null);
  const [pendingDay, setPendingDay] = useState<string | null>(null);
  const [bulkBusy, setBulkBusy] = useState(false);
  const [query, setQuery] = useState(initialQuery);
  const [searchResults, setSearchResults] = useState<SearchPhotoResult[]>([]);
  const [searchState, setSearchState] = useState<SearchState>("idle");
  const [shareTarget, setShareTarget] = useState<ShareTarget | null>(null);
  const [importOpen, setImportOpen] = useState(false);

  const { refresh: refreshTimeline } = timeline;
  const { reload: reloadIndex } = index;
  const refreshAll = useCallback(async () => {
    reloadIndex();
    await refreshTimeline();
  }, [refreshTimeline, reloadIndex]);

  const uploads = useUploadQueue(api, () => void refreshAll());

  useEffect(() => {
    let active = true;
    const trimmed = query.trim();
    if (!trimmed) {
      setSearchResults([]);
      setSearchState("idle");
      return () => {
        active = false;
      };
    }
    setSearchState("loading");
    api
      .searchPhotos(trimmed)
      .then((response) => {
        if (!active) return;
        setSearchResults(response.items);
        setSearchState("ready");
      })
      .catch(() => {
        if (!active) return;
        setSearchResults([]);
        setSearchState("error");
      });
    return () => {
      active = false;
    };
  }, [api, query]);

  // Selecting a day that continues on the next page loads the rest of the day first.
  const { days, fetchNext, fetchingNext, hasMore } = timeline;
  const { setDay } = selection;
  useEffect(() => {
    if (!pendingDay) return;
    const last = days[days.length - 1];
    if (last?.date === pendingDay && hasMore) {
      if (!fetchingNext) fetchNext();
      return;
    }
    const day = days.find((group) => group.date === pendingDay);
    if (day)
      setDay(
        day.assets.map((asset) => asset.id),
        true,
      );
    setPendingDay(null);
  }, [days, fetchNext, fetchingNext, hasMore, pendingDay, setDay]);

  function onSelectDay(date: string, checked: boolean) {
    const day = days.find((group) => group.date === date);
    if (!day) return;
    if (checked && days[days.length - 1]?.date === date && hasMore) {
      setPendingDay(date);
      return;
    }
    setDay(
      day.assets.map((asset) => asset.id),
      checked,
    );
  }

  const selectedIndex = selectedAsset ? orderedIds.indexOf(selectedAsset.id) : -1;
  const nextAsset = selectedIndex >= 0 && selectedIndex < assets.length - 1 ? assets[selectedIndex + 1] : null;
  const previousAsset = selectedIndex > 0 ? assets[selectedIndex - 1] : null;

  useEffect(() => {
    if (selectedIndex >= 0 && selectedIndex >= assets.length - 3 && hasMore) fetchNext();
  }, [assets.length, fetchNext, hasMore, selectedIndex]);

  function replaceAsset(updated: PhotoAsset) {
    timeline.patchAsset(updated);
    setSelectedAsset((current) => (current?.id === updated.id ? updated : current));
  }

  async function toggleFavorite(asset: PhotoAsset) {
    const updated = await api.toggleFavorite(asset.id, !asset.favorite);
    replaceAsset(updated);
    if (isFavorites && !updated.favorite) {
      timeline.removeAssets([updated.id]);
      reloadIndex();
    }
  }

  async function trashIds(ids: string[]) {
    if (ids.length === 0) return;
    if (selectedAsset && ids.includes(selectedAsset.id)) {
      setSelectedAsset(nextAsset ?? previousAsset ?? null);
    }
    await deleteWithUndo({
      onChange: refreshAll,
      perform: async () => {
        await api.bulkAction({ action: "trash", asset_ids: ids });
        timeline.removeAssets(ids);
        selection.prune(ids);
        return { failed: 0, trashedIds: ids };
      },
      restore: restoreFromTrash,
    });
  }

  async function trashSelection() {
    const target = selection.target();
    if (!target.selection_id) {
      await trashIds(target.asset_ids);
      selection.clear();
      return;
    }
    setBulkBusy(true);
    try {
      const { count } = await api.bulkAction({ action: "trash", selection_id: target.selection_id });
      selection.clear();
      showToast({
        icon: <Trash2 />,
        message: formatPlural(count, { one: "trash.toast.moved.one", other: "trash.toast.moved.other" }),
      });
      await refreshAll();
    } catch {
      showToast({ message: t("trash.toast.moveFailed"), tone: "danger" });
    } finally {
      setBulkBusy(false);
    }
  }

  async function bulkFavorite(favorite: boolean) {
    setBulkBusy(true);
    try {
      const { count } = await api.bulkAction({ action: favorite ? "favorite" : "unfavorite", ...selection.target() });
      selection.clear();
      showToast({
        icon: <Heart />,
        message: formatPlural(
          count,
          favorite
            ? { one: "photos.bulk.favorited.one", other: "photos.bulk.favorited.other" }
            : { one: "photos.bulk.unfavorited.one", other: "photos.bulk.unfavorited.other" },
        ),
        tone: "success",
      });
      await refreshAll();
    } catch {
      showToast({ message: t("photos.bulk.failed"), tone: "danger" });
    } finally {
      setBulkBusy(false);
    }
  }

  /** Adds the selection (or, with `assetIds`, just those photos) to an album; the bulk bar and menus share it. */
  async function addToAlbum(album: Album, assetIds?: string[]) {
    const target = assetIds ? { asset_ids: assetIds, selection_id: null } : selection.target();
    setBulkBusy(true);
    try {
      const { count } = await api.bulkAction({ action: "add_to_album", album_id: album.id, ...target });
      if (!assetIds) selection.clear();
      showToast({
        icon: <SquareLibrary />,
        message: formatMessage("photos.bulk.addedToAlbum", { album: album.title, count: formatNumber(count) }),
        tone: "success",
      });
    } catch {
      showToast({ message: t("photos.bulk.failed"), tone: "danger" });
    } finally {
      setBulkBusy(false);
    }
  }

  async function removeFromAlbum(asset: PhotoAsset) {
    if (!albumId) return;
    try {
      await albumsApi.removeAlbumItem(albumId, asset.id);
      if (selectedAsset?.id === asset.id) setSelectedAsset(null);
      timeline.removeAssets([asset.id]);
      selection.prune([asset.id]);
      reloadIndex();
      onRemovedFromAlbum?.([asset.id]);
      showToast({ icon: <SquareMinus />, message: t("albums.removed"), tone: "success" });
    } catch {
      showToast({ message: t("photos.bulk.failed"), tone: "danger" });
    }
  }

  function onGridTrash(focused: PhotoAsset) {
    if (selection.state.all || selection.state.ids.size > 0) void trashSelection();
    else void trashIds([focused.id]);
  }

  async function openSearchResult(result: SearchPhotoResult) {
    if (!result.asset_id) return;
    setSelectedAsset(await api.getPhoto(result.asset_id));
  }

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

  /** The menu's favorite toggle confirms with the same toast as the bulk action. */
  async function toggleFavoriteFromMenu(asset: PhotoAsset) {
    try {
      await toggleFavorite(asset);
      showToast({
        icon: <Heart />,
        message: formatPlural(
          1,
          asset.favorite
            ? { one: "photos.bulk.unfavorited.one", other: "photos.bulk.unfavorited.other" }
            : { one: "photos.bulk.favorited.one", other: "photos.bulk.favorited.other" },
        ),
        tone: "success",
      });
    } catch {
      showToast({ message: t("photos.bulk.failed"), tone: "danger" });
    }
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
            onAddToAlbum: (album) => void addToAlbum(album),
            onClear: selection.clear,
            onFavorite: (favorite) => void bulkFavorite(favorite),
            onTrash: () => void trashSelection(),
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
          onAddToAlbum: (album) => void addToAlbum(album, [asset.id]),
          onDownload: () => downloadAsset(asset),
          onOpen: () => setSelectedAsset(asset),
          onRemoveFromAlbum: () => void removeFromAlbum(asset),
          onSelect: inSelection ? undefined : () => selection.toggle(asset.id),
          onShare: () => setShareTarget({ id: asset.id, name: asset.filename }),
          onToggleFavorite: () => void toggleFavoriteFromMenu(asset),
          onTrash: () => void trashIds([asset.id]),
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
  const emptyTitle = isFavorites
    ? t("favorites.emptyTitle")
    : albumId
      ? t("albums.timelineEmptyTitle")
      : filter === "all"
        ? t("photos.emptyTitle")
        : t("photos.filter.emptyTitle");
  const emptyBody = isFavorites
    ? t("favorites.emptyBody")
    : albumId
      ? t("albums.timelineEmptyBody")
      : filter === "all"
        ? t("photos.emptyBody")
        : t("photos.filter.emptyBody");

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
          body={emptyBody}
          icon={isFavorites || filter === "favorites" ? <Heart /> : albumId ? <SquareLibrary /> : <Images />}
          title={emptyTitle}
        />
      ) : null}
      {ready && !empty ? (
        <PhotoTimeline
          header={main ? <MemoriesCard items={memories} onOpen={openMemory} today={today} /> : null}
          menuFor={menuFor}
          months={index.months}
          onOpen={setSelectedAsset}
          onScrollTargetDone={() => setScrollToDate(null)}
          onSelectDay={onSelectDay}
          onTrash={onGridTrash}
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
    <div className="relative flex w-full flex-1 flex-col gap-5">
      <PageHeader
        actions={
          main ? (
            <>
              <Button leadingIcon={<Import />} onClick={() => setImportOpen(true)}>
                {t("import.action")}
              </Button>
              <PhotoUploadButton onFiles={uploads.add} />
            </>
          ) : null
        }
        description={description ?? (isFavorites ? t("favorites.subtitle") : t("photos.subtitle"))}
        eyebrow={eyebrow}
        title={title ?? (isFavorites ? t("favorites.title") : t("photos.title"))}
      >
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
          wrapperClassName="max-w-md"
        />
      </PageHeader>

      {query.trim() ? <SearchResults items={searchResults} onOpen={openSearchResult} state={searchState} /> : null}

      <div className="flex min-h-12 items-center">
        {selectionCount > 0 ? (
          <div className="w-full">
            <BulkBar
              albums={albumList.albums}
              busy={bulkBusy}
              count={selectionCount}
              currentAlbumId={albumId}
              onAddToAlbum={(album) => void addToAlbum(album)}
              onClear={selection.clear}
              onFavorite={(favorite) => void bulkFavorite(favorite)}
              onLoadAlbums={albumList.load}
              onTrash={() => void trashSelection()}
            />
          </div>
        ) : main ? (
          <FilterChips onChange={setChosenFilter} value={chosenFilter} />
        ) : null}
      </div>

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
          replaceAsset(updated);
          void refreshAll();
        }}
        onClose={() => setSelectedAsset(null)}
        onDelete={(asset) => void trashIds([asset.id])}
        onNext={nextAsset ? () => setSelectedAsset(nextAsset) : undefined}
        onPrevious={previousAsset ? () => setSelectedAsset(previousAsset) : undefined}
        onShare={(asset) => setShareTarget({ id: asset.id, name: asset.filename })}
        onToggleFavorite={(asset) => void toggleFavorite(asset)}
        position={selectedIndex >= 0 ? { index: selectedIndex, total: assets.length } : undefined}
      />
      <ShareToTelegramDialog api={shareApi} onClose={() => setShareTarget(null)} target={shareTarget} />
      <ImportFromTelegramDialog api={importApi} onClose={() => setImportOpen(false)} open={importOpen} />
    </div>
  );
}

function SearchResults({
  items,
  onOpen,
  state,
}: {
  items: SearchPhotoResult[];
  onOpen: (result: SearchPhotoResult) => void;
  state: SearchState;
}) {
  if (state === "loading") {
    return <LoadingState className="min-h-24" label={t("photos.searching")} />;
  }
  if (state === "error") {
    return <ErrorState body={t("photos.searchError")} />;
  }
  if (state === "ready" && items.length === 0) {
    return (
      <EmptyState body={t("photos.searchEmptyBody")} icon={<Search />} size="sm" title={t("photos.searchEmptyTitle")} />
    );
  }
  if (items.length === 0) {
    return null;
  }

  return (
    <section aria-label={t("photos.searchResultsLabel")} className="grid gap-3">
      <div className="flex items-baseline gap-2">
        <h2 className="text-base font-semibold text-ink">{t("photos.searchResults")}</h2>
        <span className="text-sm tabular-nums text-ink-subtle">{items.length}</span>
      </div>
      <div className="grid gap-2 sm:grid-cols-2 xl:grid-cols-3">
        {items.map((item) => (
          <button
            className="focus-ring group/result grid grid-cols-[4rem_minmax(0,1fr)] items-center gap-3 rounded-lg border border-line bg-raised p-2 text-left shadow-xs transition-[border-color,box-shadow] duration-150 hover:border-line-strong hover:shadow-md"
            key={item.id}
            onClick={() => onOpen(item)}
            type="button"
          >
            <Thumbnail alt={item.title} className="rounded-sm" src={item.thumbnail_url ?? undefined}>
              <Images aria-hidden="true" className="size-5" />
            </Thumbnail>
            <span className="min-w-0">
              <span className="block truncate text-base font-medium text-ink">{item.title}</span>
              <span className="mt-0.5 flex gap-1.5 text-sm text-ink-muted">
                <Sparkles aria-hidden="true" className="mt-0.5 size-3.5 shrink-0 text-accent-ink" />
                <span className="line-clamp-2">{item.reason}</span>
              </span>
            </span>
          </button>
        ))}
      </div>
    </section>
  );
}
