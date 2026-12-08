import { Heart, SquareLibrary, SquareMinus, Trash2 } from "lucide-react";
import { useEffect, useState } from "react";
import type { Album, AlbumsApi } from "../../api/albums";
import type { PhotoAsset, PhotosApi, SearchPhotoResult } from "../../api/photos";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { formatMessage, formatNumber, formatPlural } from "../../lib/format";
import { deleteWithUndo } from "../trash/undoableDelete";
import { viewerNeighbors } from "./photosPageModel";
import type { SelectionController } from "./timeline/useSelection";
import type { TimelineQuery } from "./timeline/useTimeline";

export type UsePhotoActionsOptions = {
  albumId: string | null;
  albumsApi: Pick<AlbumsApi, "removeAlbumItem">;
  api: Pick<PhotosApi, "bulkAction" | "getPhoto" | "toggleFavorite">;
  /** Loaded timeline assets in display order (the lightbox pages through them). */
  assets: PhotoAsset[];
  /** Favoritos drops a photo from the list as soon as it stops being a favorite. */
  isFavorites: boolean;
  onRemovedFromAlbum?: (assetIds: string[]) => void;
  /** Reloads the month index and the timeline after a change the server may have regrouped. */
  refreshAll: () => Promise<void>;
  reloadIndex: () => void;
  restoreFromTrash: (ids: string[]) => Promise<unknown>;
  selection: SelectionController;
  timeline: TimelineQuery;
};

export type PhotoActions = {
  addToAlbum: (album: Album, assetIds?: string[]) => Promise<void>;
  bulkBusy: boolean;
  bulkFavorite: (favorite: boolean) => Promise<void>;
  nextAsset: PhotoAsset | null;
  onSelectDay: (date: string, checked: boolean) => void;
  openSearchResult: (result: SearchPhotoResult) => Promise<void>;
  previousAsset: PhotoAsset | null;
  removeFromAlbum: (asset: PhotoAsset) => Promise<void>;
  replaceAsset: (updated: PhotoAsset) => void;
  /** The asset open in the lightbox. */
  selectedAsset: PhotoAsset | null;
  selectedIndex: number;
  setSelectedAsset: (asset: PhotoAsset | null) => void;
  toggleFavorite: (asset: PhotoAsset) => Promise<void>;
  /** The menu's favorite toggle confirms with the same toast as the bulk action. */
  toggleFavoriteFromMenu: (asset: PhotoAsset) => Promise<void>;
  /** Delete from the grid: the selection when there is one, else the focused photo. */
  trashFromGrid: (focused: PhotoAsset) => void;
  trashIds: (ids: string[]) => Promise<void>;
  trashSelection: () => Promise<void>;
};

/** Mutations and lightbox state of a timeline page (Fotos, Favoritos, an album). */
export function usePhotoActions({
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
}: UsePhotoActionsOptions): PhotoActions {
  const [selectedAsset, setSelectedAsset] = useState<PhotoAsset | null>(null);
  const [pendingDay, setPendingDay] = useState<string | null>(null);
  const [bulkBusy, setBulkBusy] = useState(false);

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

  const {
    index: selectedIndex,
    next: nextAsset,
    previous: previousAsset,
  } = viewerNeighbors(assets, selectedAsset?.id ?? null);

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

  function trashFromGrid(focused: PhotoAsset) {
    if (selection.state.all || selection.state.ids.size > 0) void trashSelection();
    else void trashIds([focused.id]);
  }

  async function openSearchResult(result: SearchPhotoResult) {
    if (!result.asset_id) return;
    setSelectedAsset(await api.getPhoto(result.asset_id));
  }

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

  return {
    addToAlbum,
    bulkBusy,
    bulkFavorite,
    nextAsset,
    onSelectDay,
    openSearchResult,
    previousAsset,
    removeFromAlbum,
    replaceAsset,
    selectedAsset,
    selectedIndex,
    setSelectedAsset,
    toggleFavorite,
    toggleFavoriteFromMenu,
    trashFromGrid,
    trashIds,
    trashSelection,
  };
}
