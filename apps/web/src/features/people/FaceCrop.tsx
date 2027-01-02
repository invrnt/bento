import { useState } from "react";

import type { PersonKind } from "../../api/people";
import { assetThumbnailUrl } from "../../api/photos";
import { cx } from "../../lib/cx";
import { isPet, kindIcon } from "./kind";

/** How much of the photo around the box the crop shows (1 = the box only): air around a face, the whole animal. */
function cropMargin(kind: PersonKind): number {
  return isPet(kind) ? 1.08 : 1.6;
}

export type CropStyle = { left: string; top: string; width: string };

/**
 * Where to put the photo so the square around `box` ([x, y, w, h], fractions of the photo) fills the frame.
 * `aspect` is the photo's width / height. Percentages of the (square) frame.
 */
export function cropStyle(box: readonly number[], aspect: number, kind: PersonKind = "person"): CropStyle {
  const [x = 0, y = 0, w = 1, h = 1] = box;
  const safeAspect = aspect > 0 && Number.isFinite(aspect) ? aspect : 1;
  // The square's side, in fractions of the photo's width.
  const side = Math.min(Math.max(w, h / safeAspect) * cropMargin(kind), 1, 1 / safeAspect) || 1;
  const centerX = x + w / 2;
  const centerY = (y + h / 2) / safeAspect;
  const clamp = (center: number, extent: number) =>
    Math.min(Math.max(center - side / 2, 0), Math.max(extent - side, 0));
  const left = clamp(centerX, 1);
  const top = clamp(centerY, 1 / safeAspect);
  const percent = (value: number) => `${Number((value * 100).toFixed(3))}%`;
  return { left: percent(-left / side), top: percent(-top / side), width: percent(1 / side) };
}

/** The thumbnail size that still gives the crop about `pixels` pixels. */
export function cropSourceSize(box: readonly number[], pixels: number, kind: PersonKind = "person"): 256 | 512 | 1024 {
  const side = Math.min(Math.max(box[2] ?? 1, 0.01) * cropMargin(kind), 1);
  const needed = pixels / side;
  return needed <= 256 ? 256 : needed <= 512 ? 512 : 1024;
}

/** The thumbnail a crop of `size` CSS pixels is cut from. */
export function cropSource(assetId: string, box: readonly number[], size: number, kind: PersonKind): string {
  return assetThumbnailUrl({ id: assetId }, cropSourceSize(box, size * 2, kind));
}

/** People are round and pets are rounded squares, so they are told apart at a glance. */
export function cropShape(kind: PersonKind, size: number): string {
  if (!isPet(kind)) return "rounded-full";
  return size < 64 ? "rounded-md" : "rounded-xl";
}

export type FaceCropProps = {
  assetId?: string | null;
  box?: readonly number[] | null;
  className?: string;
  /** Fills the width it is given, still square; `size` is then the largest it gets. */
  fluid?: boolean;
  kind: PersonKind;
  /** Rendered size in CSS pixels (sets the thumbnail size asked for). */
  size?: number;
};

/** A face or a whole pet, cut from the photo's thumbnail; decorative (the name is always next to it). */
export function FaceCrop({ assetId, box, className, fluid = false, kind, size = 96 }: FaceCropProps) {
  const [aspect, setAspect] = useState<number | null>(null);
  const [failed, setFailed] = useState(false);
  const source = assetId && box && !failed ? cropSource(assetId, box, size, kind) : null;
  const Icon = kindIcon(kind);

  return (
    <div
      className={cx(
        "relative shrink-0 overflow-hidden bg-sunken",
        cropShape(kind, size),
        fluid && "aspect-square w-full",
        className,
      )}
      data-kind={kind}
      style={fluid ? undefined : { height: size, width: size }}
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
          style={aspect ? cropStyle(box, aspect, kind) : undefined}
        />
      ) : null}
      {!source || !aspect ? (
        <div className="absolute inset-0 grid place-items-center text-ink-subtle">
          <Icon aria-hidden="true" className="size-1/2" strokeWidth={1.5} />
        </div>
      ) : null}
    </div>
  );
}
