import { Heart, HeartOff, SquareLibrary, Trash2, X } from "lucide-react";
import { useEffect, useState } from "react";

import type { Album, AlbumsApi } from "../../../api/albums";
import { Button } from "../../../components/Button";
import { IconButton } from "../../../components/IconButton";
import { Menu } from "../../../components/Menu";
import { t } from "../../../i18n/dictionary";
import { formatPlural } from "../../../lib/format";

export type BulkBarProps = {
  albumsApi: AlbumsApi;
  busy: boolean;
  count: number;
  onAddToAlbum: (album: Album) => void;
  onClear: () => void;
  onFavorite: (favorite: boolean) => void;
  onTrash: () => void;
};

/** Floating action bar for a multi-selection (favourite, add to album, trash). */
export function BulkBar({ albumsApi, busy, count, onAddToAlbum, onClear, onFavorite, onTrash }: BulkBarProps) {
  const [albums, setAlbums] = useState<Album[]>([]);

  useEffect(() => {
    let active = true;
    albumsApi
      .listAlbums({ limit: 100 })
      .then((response) => {
        if (active) setAlbums(response.albums);
      })
      .catch(() => {
        if (active) setAlbums([]);
      });
    return () => {
      active = false;
    };
  }, [albumsApi]);

  return (
    <div
      aria-label={t("photos.bulk.label")}
      className="sticky top-0 z-40 flex h-12 items-center gap-1 rounded-lg border border-line bg-raised px-2 shadow-md"
      role="toolbar"
    >
      <IconButton icon={<X />} label={t("photos.bulk.clear")} onClick={onClear} size="sm" />
      <span aria-live="polite" className="min-w-0 flex-1 truncate px-1 text-base font-medium tabular-nums text-ink">
        {formatPlural(count, { one: "photos.bulk.count.one", other: "photos.bulk.count.other" })}
      </span>
      <IconButton
        disabled={busy}
        icon={<Heart />}
        label={t("photos.favorite")}
        onClick={() => onFavorite(true)}
        size="sm"
      />
      <IconButton
        disabled={busy}
        icon={<HeartOff />}
        label={t("photos.unfavorite")}
        onClick={() => onFavorite(false)}
        size="sm"
      />
      <Menu
        items={
          albums.length > 0
            ? albums.map((album) => ({
                icon: <SquareLibrary />,
                id: album.id,
                label: album.title,
                onSelect: () => onAddToAlbum(album),
              }))
            : [{ disabled: true, id: "none", label: t("photos.bulk.noAlbums"), onSelect: () => undefined }]
        }
        label={t("photos.bulk.addToAlbum")}
        trigger={
          <>
            <SquareLibrary aria-hidden="true" className="size-4" />
            <span className="hidden sm:inline">{t("photos.bulk.addToAlbum")}</span>
          </>
        }
        triggerVariant="ghost"
      />
      <Button disabled={busy} leadingIcon={<Trash2 />} onClick={onTrash} size="sm" variant="danger-ghost">
        {t("photos.delete")}
      </Button>
    </div>
  );
}
