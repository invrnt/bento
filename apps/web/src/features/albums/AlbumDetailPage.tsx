import { ArrowLeft, SquareLibrary } from "lucide-react";
import { useEffect, useState } from "react";
import type { Album, AlbumsApi } from "../../api/albums";
import { albumsApi } from "../../api/albums";
import type { PhotosApi } from "../../api/photos";
import { ActionContextMenu } from "../../components/ActionContextMenu";
import { Badge } from "../../components/Badge";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { t } from "../../i18n/dictionary";
import type { PhotosPageProps } from "../photos/PhotosPage";
import { PhotosPage } from "../photos/PhotosPage";
import { AlbumActionsMenu, albumMenuLabel, useAlbumActions } from "./AlbumActions";

type LoadState = "idle" | "loading" | "ready" | "error";

export type AlbumDetailPageProps = {
  albumId: string;
  api?: AlbumsApi;
  onBack?: () => void;
  photosApi?: PhotosApi;
} & Pick<PhotosPageProps, "importApi" | "restoreFromTrash" | "shareApi">;

/** An album is a fixed timeline view (`album:<id>`): same grid, lightbox and selection as Fotos. */
export function AlbumDetailPage({
  albumId,
  api = albumsApi,
  onBack = backToAlbums,
  photosApi,
  ...rest
}: AlbumDetailPageProps) {
  const [album, setAlbum] = useState<Album | null>(null);
  const [loadState, setLoadState] = useState<LoadState>("idle");
  const [error, setError] = useState<string | null>(null);
  const [refreshKey, setRefreshKey] = useState(0);
  const albumActions = useAlbumActions({
    api,
    onDeleted: () => onBack(),
    onRenamed: (renamed) =>
      setAlbum((current) => (current ? { ...current, title: renamed.title, updated_at: renamed.updated_at } : renamed)),
  });

  // biome-ignore lint/correctness/useExhaustiveDependencies: refreshKey is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    let active = true;
    setLoadState("loading");
    setError(null);
    api
      .getAlbum(albumId)
      .then((response) => {
        if (!active) return;
        setAlbum(response);
        setLoadState("ready");
      })
      .catch((caught: unknown) => {
        if (!active) return;
        setError(caught instanceof Error ? caught.message : t("albums.loadError"));
        setLoadState("error");
      });
    return () => {
      active = false;
    };
  }, [albumId, api, refreshKey]);

  if (loadState === "idle" || loadState === "loading") {
    return <LoadingState label={t("albums.loading")} />;
  }

  if (loadState === "error") {
    return <ErrorState body={error ?? t("albums.loadError")} onRetry={() => setRefreshKey((value) => value + 1)} />;
  }

  if (!album) {
    return (
      <EmptyState body={t("albums.detailEmptyBody")} icon={<SquareLibrary />} title={t("albums.detailEmptyTitle")} />
    );
  }

  const count = album.asset_ids.length;
  const actions = albumActions.actionsFor(album);

  return (
    <>
      <PhotosPage
        {...rest}
        albumsApi={api}
        api={photosApi}
        description={
          <div className="flex flex-wrap items-center gap-2">
            <Badge size="md">
              {count} {count === 1 ? t("photos.item") : t("photos.items")}
            </Badge>
            <AlbumActionsMenu album={album} items={actions} />
          </div>
        }
        eyebrow={
          <a
            className="focus-ring -ml-1 inline-flex items-center gap-1 rounded-xs px-1 transition-colors hover:text-ink"
            href="/albums"
            onClick={(event) => {
              event.preventDefault();
              onBack();
            }}
          >
            <ArrowLeft aria-hidden="true" className="size-3.5" />
            {t("albums.back")}
          </a>
        }
        fixedFilter={`album:${album.id}`}
        onRemovedFromAlbum={(ids) =>
          setAlbum((current) =>
            current ? { ...current, asset_ids: current.asset_ids.filter((id) => !ids.includes(id)) } : current,
          )
        }
        title={
          <ActionContextMenu items={actions} label={albumMenuLabel(album)}>
            <span>{album.title}</span>
          </ActionContextMenu>
        }
      />
      {albumActions.dialogs}
    </>
  );
}

function backToAlbums() {
  window.history.pushState({}, "", "/albums");
  window.dispatchEvent(new PopStateEvent("popstate"));
}
