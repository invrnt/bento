import { ArrowLeft, Link2, SquareLibrary } from "lucide-react";
import { useState } from "react";
import type { AlbumsApi } from "../../api/albums";
import { albumCoverId } from "../../api/albums";
import type { PhotosApi } from "../../api/photos";
import { assetThumbnailUrl } from "../../api/photos";
import { ActionContextMenu } from "../../components/ActionContextMenu";
import { Badge } from "../../components/Badge";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { t } from "../../i18n/dictionary";
import { navigateTo } from "../../lib/navigation";
import { currentSpaceHref } from "../../lib/spacePath";
import type { PhotosPageProps } from "../photos/PhotosPage";
import { PhotosPage } from "../photos/PhotosPage";
import type { PublicLinkApi, PublicLinkTarget } from "../share/PublicLinkDialog";
import { PublicLinkDialog } from "../share/PublicLinkDialog";
import { usePublicLinksAvailable } from "../share/usePublicLinks";
import { useCurrentSpace, useSpaceApis } from "../spaces/SpaceContext";
import { useEntitySpace } from "../spaces/useEntitySpace";
import { AlbumActionsMenu, albumMenuLabel, useAlbumActions } from "./AlbumActions";
import { useAlbum } from "./useAlbums";

export type AlbumDetailPageProps = {
  albumId: string;
  api?: AlbumsApi;
  onBack?: () => void;
  photosApi?: PhotosApi;
  publicLinkApi?: PublicLinkApi;
} & Pick<PhotosPageProps, "importApi" | "restoreFromTrash" | "shareApi">;

/** An album is a fixed timeline view (`album:<id>`): same grid, lightbox and selection as Fotos. */
export function AlbumDetailPage({
  albumId,
  api: givenApi,
  onBack = backToAlbums,
  photosApi,
  publicLinkApi,
  ...rest
}: AlbumDetailPageProps) {
  const spaceApis = useSpaceApis();
  const space = useCurrentSpace();
  const publicLinksAvailable = usePublicLinksAvailable(publicLinkApi?.list);
  const [publicLinkTarget, setPublicLinkTarget] = useState<PublicLinkTarget | null>(null);
  const api = givenApi ?? spaceApis.albums;
  const { album, error, loadState, removeAssets, renameAlbum, retry } = useAlbum(api, albumId);
  const standing = useEntitySpace(album?.space_id);
  const albumActions = useAlbumActions({ api, onDeleted: () => onBack(), onRenamed: renameAlbum });

  if (loadState === "idle" || loadState === "loading" || standing === "moving") {
    return <LoadingState label={t("albums.loading")} />;
  }

  if (loadState === "error") {
    return <ErrorState body={error ?? t("albums.loadError")} onRetry={retry} />;
  }

  if (!album || standing === "gone") {
    return (
      <EmptyState body={t("albums.detailEmptyBody")} icon={<SquareLibrary />} title={t("albums.detailEmptyTitle")} />
    );
  }

  const count = album.asset_ids.length;
  const coverId = albumCoverId(album);
  // The whole album as one link; shared spaces do not offer public links (they read this device's library).
  const shareItem =
    publicLinksAvailable && !space.shared && count > 0
      ? [
          {
            icon: <Link2 />,
            id: "public-link",
            label: t("publicLink.albumAction"),
            onSelect: () =>
              setPublicLinkTarget({
                albumId: album.id,
                assetIds: album.asset_ids,
                id: album.id,
                kind: "album" as const,
                name: album.title,
                thumbnailUrl: coverId
                  ? assetThumbnailUrl({ id: coverId, thumbnail_etag: null, thumbnail_url: null }, 256)
                  : null,
              }),
          },
        ]
      : [];
  const actions = [...shareItem, ...albumActions.actionsFor(album)];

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
            href={currentSpaceHref("/albums")}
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
        onRemovedFromAlbum={removeAssets}
        title={
          <ActionContextMenu items={actions} label={albumMenuLabel(album)}>
            <span>{album.title}</span>
          </ActionContextMenu>
        }
      />
      {albumActions.dialogs}
      <PublicLinkDialog api={publicLinkApi} onClose={() => setPublicLinkTarget(null)} target={publicLinkTarget} />
    </>
  );
}

function backToAlbums() {
  navigateTo("/albums");
}
