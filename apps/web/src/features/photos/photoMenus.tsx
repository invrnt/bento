import {
  Download,
  Eye,
  Heart,
  HeartOff,
  Link2,
  Send,
  SquareCheck,
  SquareLibrary,
  SquareMinus,
  Trash2,
  X,
} from "lucide-react";

import type { Album } from "../../api/albums";
import type { PhotoAsset } from "../../api/photos";
import type { MenuItem } from "../../components/Menu";
import { t } from "../../i18n/dictionary";

/** Entries of "Añadir a álbum": the albums (minus the one being shown), or a disabled placeholder. */
export function albumChoiceItems(
  albums: Album[] | null,
  onPick: (album: Album) => void,
  excludeAlbumId?: string | null,
): MenuItem[] {
  if (albums === null) {
    return [{ disabled: true, id: "albums-loading", label: t("common.loading") }];
  }
  const choices = albums.filter((album) => album.id !== excludeAlbumId);
  if (choices.length === 0) {
    return [{ disabled: true, id: "albums-none", label: t("photos.bulk.noAlbums") }];
  }
  return choices.map((album) => ({
    icon: <SquareLibrary />,
    id: `album-${album.id}`,
    label: album.title,
    onSelect: () => onPick(album),
  }));
}

export type SelectionMenuHandlers = {
  albums: Album[] | null;
  busy?: boolean;
  /** The album being shown, left out of "Añadir a álbum". */
  currentAlbumId?: string | null;
  onAddToAlbum: (album: Album) => void;
  onClear: () => void;
  onFavorite: (favorite: boolean) => void;
  onTrash: () => void;
  /** "Copiar a…" and "Mover a…" another space. */
  transferItems?: MenuItem[];
};

/** Right-click menu for a multi-selection; the same actions as the bulk bar. */
export function selectionMenuItems(handlers: SelectionMenuHandlers): MenuItem[] {
  const { albums, busy = false, currentAlbumId, onAddToAlbum, onClear, onFavorite, onTrash } = handlers;
  return [
    {
      disabled: busy,
      icon: <Heart />,
      id: "favorite",
      label: t("menus.photos.favorite"),
      onSelect: () => onFavorite(true),
    },
    {
      disabled: busy,
      icon: <HeartOff />,
      id: "unfavorite",
      label: t("menus.photos.unfavorite"),
      onSelect: () => onFavorite(false),
    },
    {
      disabled: busy,
      icon: <SquareLibrary />,
      id: "add-to-album",
      items: albumChoiceItems(albums, onAddToAlbum, currentAlbumId),
      label: t("photos.bulk.addToAlbum"),
    },
    ...(handlers.transferItems ?? []),
    {
      disabled: busy,
      icon: <Trash2 />,
      id: "delete",
      label: t("photos.delete"),
      onSelect: onTrash,
      separatorBefore: true,
      tone: "danger",
    },
    { icon: <X />, id: "clear-selection", label: t("photos.bulk.clear"), onSelect: onClear, separatorBefore: true },
  ];
}

export type PhotoMenuHandlers = {
  albums: Album[] | null;
  /** Set on an album timeline: adds "Quitar del álbum" and hides that album from "Añadir a álbum". */
  currentAlbumId?: string | null;
  onAddToAlbum: (album: Album) => void;
  onDownload: () => void;
  onOpen: () => void;
  onRemoveFromAlbum?: () => void;
  /** Starts a selection with this photo; omitted when it is already selected. */
  onSelect?: () => void;
  onShare: () => void;
  /** "Crear enlace público…"; omitted when this engine cannot make links or the file is not a photo. */
  onPublicLink?: () => void;
  onToggleFavorite: () => void;
  onTrash: () => void;
  /** "Copiar a…" and "Mover a…" another space. */
  transferItems?: MenuItem[];
};

/** Right-click menu for one photo. */
export function photoMenuItems(asset: PhotoAsset, handlers: PhotoMenuHandlers): MenuItem[] {
  const items: MenuItem[] = [
    { icon: <Eye />, id: "open", label: t("menus.photos.open"), onSelect: handlers.onOpen },
    { icon: <Send />, id: "share", label: t("share.action"), onSelect: handlers.onShare },
    ...(handlers.onPublicLink
      ? [{ icon: <Link2 />, id: "public-link", label: t("publicLink.action"), onSelect: handlers.onPublicLink }]
      : []),
    { icon: <Download />, id: "download", label: t("quicklook.download"), onSelect: handlers.onDownload },
    {
      icon: asset.favorite ? <HeartOff /> : <Heart />,
      id: "favorite",
      label: asset.favorite ? t("menus.photos.unfavorite") : t("menus.photos.favorite"),
      onSelect: handlers.onToggleFavorite,
      separatorBefore: true,
    },
    {
      icon: <SquareLibrary />,
      id: "add-to-album",
      items: albumChoiceItems(handlers.albums, handlers.onAddToAlbum, handlers.currentAlbumId),
      label: t("photos.bulk.addToAlbum"),
    },
    ...(handlers.transferItems ?? []),
  ];
  if (handlers.currentAlbumId && handlers.onRemoveFromAlbum) {
    items.push({
      icon: <SquareMinus />,
      id: "remove-from-album",
      label: t("albums.removeFromAlbum"),
      onSelect: handlers.onRemoveFromAlbum,
    });
  }
  if (handlers.onSelect) {
    items.push({ icon: <SquareCheck />, id: "select", label: t("common.select"), onSelect: handlers.onSelect });
  }
  items.push({
    icon: <Trash2 />,
    id: "delete",
    label: t("photos.delete"),
    onSelect: handlers.onTrash,
    separatorBefore: true,
    tone: "danger",
  });
  return items;
}
