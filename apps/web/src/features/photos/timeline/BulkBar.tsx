import { ArrowRightLeft, Heart, HeartOff, SquareLibrary, Trash2, X } from "lucide-react";
import type { ReactElement } from "react";
import { useEffect } from "react";

import type { Album } from "../../../api/albums";
import { Button } from "../../../components/Button";
import { IconButton } from "../../../components/IconButton";
import type { MenuItem } from "../../../components/Menu";
import { Menu } from "../../../components/Menu";
import { t } from "../../../i18n/dictionary";
import { formatPlural } from "../../../lib/format";
import { albumChoiceItems } from "../photoMenus";

export type BulkBarProps = {
  /** `null` while loading (see `useAlbumList`). */
  albums: Album[] | null;
  busy: boolean;
  count: number;
  /** The album being shown, left out of "Añadir a álbum". */
  currentAlbumId?: string | null;
  onAddToAlbum: (album: Album) => void;
  onClear: () => void;
  onFavorite: (favorite: boolean) => void;
  onLoadAlbums: () => void;
  onTrash: () => void;
  /** One more action of the page (a person's page: "No es Ana"). */
  pageAction?: { busy: boolean; icon: ReactElement; label: string; onClick: () => void };
  /** "Copiar a…" and "Mover a…" another space. */
  transferItems?: MenuItem[];
};

/** Floating action bar for a multi-selection (favourite, add to album, trash). */
export function BulkBar({
  albums,
  busy,
  count,
  currentAlbumId,
  onAddToAlbum,
  onClear,
  onFavorite,
  onLoadAlbums,
  onTrash,
  pageAction,
  transferItems = [],
}: BulkBarProps) {
  useEffect(() => {
    onLoadAlbums();
  }, [onLoadAlbums]);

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
        items={albumChoiceItems(albums, onAddToAlbum, currentAlbumId)}
        label={t("photos.bulk.addToAlbum")}
        trigger={
          <>
            <SquareLibrary aria-hidden="true" className="size-4" />
            <span className="hidden sm:inline">{t("photos.bulk.addToAlbum")}</span>
          </>
        }
        triggerVariant="ghost"
      />
      {transferItems.length > 0 ? (
        <Menu
          items={transferItems}
          label={t("spaces.transfer.menu")}
          trigger={<ArrowRightLeft aria-hidden="true" />}
          triggerVariant="ghost"
        />
      ) : null}
      {pageAction ? (
        <Button
          disabled={busy || pageAction.busy}
          leadingIcon={pageAction.icon}
          onClick={pageAction.onClick}
          size="sm"
          variant="ghost"
        >
          {pageAction.label}
        </Button>
      ) : null}
      <Button disabled={busy} leadingIcon={<Trash2 />} onClick={onTrash} size="sm" variant="danger-ghost">
        {t("photos.delete")}
      </Button>
    </div>
  );
}
