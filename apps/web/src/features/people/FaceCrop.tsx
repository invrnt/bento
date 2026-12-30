import { UserRound } from "lucide-react";
import { useState } from "react";

import { assetThumbnailUrl } from "../../api/photos";
import { cx } from "../../lib/cx";

/** How much of the photo around the face the crop shows (1 = the face box only). */
const MARGIN = 1.6;

export type CropStyle = { left: string; top: string; width: string };

/**
 * Where to put the photo so the square around face `box` ([x, y, w, h], fractions of the photo) fills the frame.
 * `aspect` is the photo's width / height. Percentages of the (square) frame.
 */
export function cropStyle(box: readonly number[], aspect: number): CropStyle {
  const [x = 0, y = 0, w = 1, h = 1] = box;
  const safeAspect = aspect > 0 && Number.isFinite(aspect) ? aspect : 1;
  // The square's side, in fractions of the photo's width.
  const side = Math.min(Math.max(w, h / safeAspect) * MARGIN, 1, 1 / safeAspect) || 1;
  const centerX = x + w / 2;
  const centerY = (y + h / 2) / safeAspect;
  const clamp = (center: number, extent: number) =>
    Math.min(Math.max(center - side / 2, 0), Math.max(extent - side, 0));
  const left = clamp(centerX, 1);
  const top = clamp(centerY, 1 / safeAspect);
  const percent = (value: number) => `${Number((value * 100).toFixed(3))}%`;
  return { left: percent(-left / side), top: percent(-top / side), width: percent(1 / side) };
}

/** The thumbnail size that still gives the face about `pixels` pixels. */
export function cropSourceSize(box: readonly number[], pixels: number): 256 | 512 | 1024 {
  const faceSide = Math.max(box[2] ?? 1, 0.01) * MARGIN;
  const needed = pixels / faceSide;
  return needed <= 256 ? 256 : needed <= 512 ? 512 : 1024;
}

export type FaceCropProps = {
  assetId?: string | null;
  box?: readonly number[] | null;
  className?: string;
  /** Rendered size in CSS pixels (sets the thumbnail size asked for). */
  size?: number;
};

/** A round face crop from the photo's thumbnail; decorative (the person's name is always next to it). */
export function FaceCrop({ assetId, box, className, size = 96 }: FaceCropProps) {
  const [aspect, setAspect] = useState<number | null>(null);
  const [failed, setFailed] = useState(false);
  const show = Boolean(assetId && box) && !failed;
  const source = show && assetId && box ? assetThumbnailUrl({ id: assetId }, cropSourceSize(box, size * 2)) : null;

  return (
    <div
      className={cx("relative shrink-0 overflow-hidden rounded-full bg-sunken", className)}
      style={{ height: size, width: size }}
    >
      {source && box ? (
        <img
          alt=""
          className={cx("absolute max-w-none select-none transition-opacity duration-200", aspect ? "" : "opacity-0")}
          draggable={false}
          loading="lazy"
          onError={() => setFailed(true)}
          onLoad={(event) => {
            const image = event.currentTarget;
            setAspect(image.naturalWidth / Math.max(image.naturalHeight, 1));
          }}
          src={source}
          style={aspect ? cropStyle(box, aspect) : undefined}
        />
      ) : null}
      {!source || !aspect ? (
        <div className="absolute inset-0 grid place-items-center text-ink-subtle">
          <UserRound aria-hidden="true" className="size-1/2" strokeWidth={1.5} />
        </div>
      ) : null}
    </div>
  );
}
