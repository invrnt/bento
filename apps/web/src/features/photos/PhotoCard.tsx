import { Check, Heart, Play } from "lucide-react";
import type { MouseEvent } from "react";
import { memo, useState } from "react";
import type { PhotoAsset } from "../../api/photos";
import { assetThumbnailUrl } from "../../api/photos";
import { ActionContextMenu } from "../../components/ActionContextMenu";
import type { MenuItem } from "../../components/Menu";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { formatMessage } from "../../lib/format";
import { safeThumbHashToDataURL } from "../../lib/thumbhash";

/** A tile's right-click menu: the photo's own actions, or the selection's when the tile is part of it. */
export type PhotoContextMenu = {
  /** Shown above the entries (the selection count). */
  heading?: string;
  /** Evaluated only while the menu is open. */
  items: () => MenuItem[];
  onOpenChange?: (open: boolean) => void;
};

export type PhotoCardProps = {
  asset: PhotoAsset;
  focused: boolean;
  index: number;
  /** Right-click menu (Abrir, Enviar por Telegram…, Eliminar…). */
  menu?: PhotoContextMenu;
  onActivate: (asset: PhotoAsset, index: number, event: MouseEvent<HTMLElement>) => void;
  onFocusIndex: (index: number) => void;
  onToggleSelect: (asset: PhotoAsset, index: number, event: MouseEvent<HTMLElement>) => void;
  selected: boolean;
  selecting: boolean;
  showFavoriteMarker?: boolean;
  /** Tile box in CSS px; the layout already matches the photo's aspect ratio. */
  width: number;
  height: number;
  /** Absolute position inside the row, when the row lays tiles out itself. */
  left?: number;
  top?: number;
};

const placeholderCache = new Map<string, string | null>();

function placeholderFor(hash: string | null): string | null {
  if (!hash) return null;
  if (!placeholderCache.has(hash)) {
    if (placeholderCache.size > 2000) placeholderCache.clear();
    placeholderCache.set(hash, safeThumbHashToDataURL(hash));
  }
  return placeholderCache.get(hash) ?? null;
}

/**
 * A justified timeline tile: thumbhash colour first, then the thumbnail. Click
 * opens (or toggles while selecting); the corner check toggles selection.
 */
export const PhotoCard = memo(function PhotoCard({
  asset,
  focused,
  index,
  menu,
  onActivate,
  onFocusIndex,
  onToggleSelect,
  selected,
  selecting,
  showFavoriteMarker = true,
  width,
  height,
  left,
  top,
}: PhotoCardProps) {
  const [loadedSrc, setLoadedSrc] = useState<string | null>(null);
  const isVideo = asset.kind === "video";
  const placeholder = placeholderFor(asset.thumbhash);
  const rotation = asset.rotation % 360;
  const transform = rotation ? `rotate(${rotation}deg)` : undefined;
  // A quarter turn swaps the axes: size the image to the unrotated box so it fills the tile once turned.
  const quarterTurn = rotation === 90 || rotation === 270;
  const label = isVideo ? formatMessage("photos.grid.videoLabel", { name: asset.filename }) : asset.filename;
  // When the API explicitly reports `thumbnail_etag: null`, no resolvable thumbnail exists yet
  // (e.g. a peer has not uploaded it); keep the ThumbHash blur without firing doomed 404 requests.
  const thumbnailSrc = asset.thumbnail_etag === null ? null : assetThumbnailUrl(asset, 256);
  const loaded = Boolean(thumbnailSrc) && loadedSrc === thumbnailSrc;

  const tile = (
    // biome-ignore lint/a11y/useKeyWithClickEvents: pointer-only helper (backdrop/propagation guard)
    // biome-ignore lint/a11y/useSemanticElements: ARIA role on a styled/virtualized div; the native element would change layout, default styles or virtualization
    <div
      aria-label={label}
      aria-selected={selecting ? selected : undefined}
      className={cx(
        "group/photo focus-ring cursor-pointer overflow-hidden bg-cover bg-center outline-offset-2 transition-colors duration-150 focus-visible:z-10",
        left === undefined ? "relative" : "absolute",
        selected ? "bg-accent-soft" : "bg-sunken",
      )}
      data-photo-index={index}
      onClick={(event) => onActivate(asset, index, event)}
      onFocus={() => onFocusIndex(index)}
      role="gridcell"
      style={{
        // While selected the shrunken thumbnail sits on the accent tint instead of the blur.
        backgroundImage: placeholder && !selected ? `url("${placeholder}")` : undefined,
        height,
        left,
        top,
        width,
      }}
      tabIndex={focused ? 0 : -1}
    >
      {thumbnailSrc ? (
        <img
          alt=""
          className={cx(
            "block select-none object-cover transition-[opacity,transform] duration-200 ease-out",
            quarterTurn ? "absolute max-w-none" : "size-full",
            loaded ? "opacity-100" : "opacity-0",
            selected && "scale-[0.88] rounded-xs",
          )}
          decoding="async"
          draggable={false}
          loading="eager"
          onError={() => setLoadedSrc(null)}
          onLoad={() => setLoadedSrc(thumbnailSrc)}
          src={thumbnailSrc}
          style={
            transform
              ? {
                  transform: selected ? `${transform} scale(0.88)` : transform,
                  ...(quarterTurn
                    ? { height: width, left: (width - height) / 2, top: (height - width) / 2, width: height }
                    : null),
                }
              : undefined
          }
        />
      ) : null}
      <span
        aria-hidden="true"
        className="pointer-events-none absolute inset-0 bg-linear-to-b from-black/30 via-black/0 to-black/0 opacity-0 transition-opacity duration-150 group-hover/photo:opacity-100 group-focus-visible/photo:opacity-100"
      />
      <button
        aria-hidden="true"
        className={cx(
          "absolute left-1.5 top-1.5 grid size-5 place-items-center rounded-full border transition-opacity duration-150",
          selected
            ? "border-accent bg-accent text-on-accent opacity-100"
            : "border-white/90 bg-black/20 text-transparent opacity-0 group-hover/photo:opacity-100",
          selecting && !selected && "opacity-100",
        )}
        onClick={(event) => {
          event.stopPropagation();
          onToggleSelect(asset, index, event);
        }}
        tabIndex={-1}
        type="button"
      >
        <Check className="size-3" strokeWidth={3} />
      </button>
      {showFavoriteMarker && asset.favorite ? (
        <Heart
          aria-hidden="true"
          className="absolute bottom-1.5 left-1.5 size-3.5 fill-white text-white drop-shadow-[0_1px_2px_oklch(0_0_0/0.45)]"
        />
      ) : null}
      {isVideo ? (
        <span
          aria-hidden="true"
          className="absolute right-1.5 top-1.5 inline-flex h-5 items-center gap-1 rounded-full bg-black/50 px-1.5 text-2xs font-medium tabular-nums text-white backdrop-blur-sm"
        >
          <Play className="size-2.5 fill-current" />
          {asset.duration_ms ? formatClock(asset.duration_ms) : t("photos.video")}
        </span>
      ) : null}
    </div>
  );

  return menu ? (
    <ActionContextMenu
      heading={menu.heading}
      items={menu.items}
      label={formatMessage("photos.actions", { name: asset.filename })}
      onOpenChange={menu.onOpenChange}
    >
      {tile}
    </ActionContextMenu>
  ) : (
    tile
  );
});

function formatClock(durationMs: number): string {
  const total = Math.round(durationMs / 1000);
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = String(total % 60).padStart(2, "0");
  return hours > 0 ? `${hours}:${String(minutes).padStart(2, "0")}:${seconds}` : `${minutes}:${seconds}`;
}
