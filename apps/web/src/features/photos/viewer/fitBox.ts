export type BoxSize = {
  height: number;
  width: number;
};

export type FitBoxInput = {
  /** Aspect (width / height) used when the media size is unknown and nothing has loaded yet. */
  fallbackAspect?: number;
  /** The media's pixel size in display orientation, before the user's rotation override. */
  media?: { height?: number | null; width?: number | null } | null;
  /** Aspect of a loaded image (thumbnail or preview), used when `media` lacks a size. */
  naturalAspect?: number | null;
  /** User rotation override in degrees; a quarter turn swaps the footprint. */
  rotation?: number | null;
  /** Space available for the media, CSS px. */
  stage: BoxSize;
};

export const defaultAspect = 3 / 2;

/** Normalises a rotation in degrees to 0..359. */
export function normalizeRotation(value: number | null | undefined): number {
  const degrees = Math.round(value ?? 0) % 360;
  return degrees < 0 ? degrees + 360 : degrees;
}

function positive(value: number | null | undefined): value is number {
  return typeof value === "number" && Number.isFinite(value) && value > 0;
}

/**
 * The element box (CSS px, before the rotation transform) that shows the media as large as the stage allows.
 * Media of known size is never upscaled past its pixel size; media of unknown size fills the stage at the best
 * known aspect. With a quarter-turn rotation the returned box is what gets rotated, so its rotated footprint
 * (height x width) is what fits the stage.
 */
export function fitBox({
  fallbackAspect = defaultAspect,
  media,
  naturalAspect,
  rotation,
  stage,
}: FitBoxInput): BoxSize {
  const rawWidth = media?.width;
  const rawHeight = media?.height;
  const mediaWidth = positive(rawWidth) ? rawWidth : 0;
  const mediaHeight = positive(rawHeight) ? rawHeight : 0;
  const known = mediaWidth > 0 && mediaHeight > 0;
  const aspect = known
    ? mediaWidth / mediaHeight
    : positive(naturalAspect)
      ? naturalAspect
      : positive(fallbackAspect)
        ? fallbackAspect
        : defaultAspect;
  const quarterTurn = normalizeRotation(rotation) % 180 === 90;
  const stageWidth = Math.max(0, stage.width);
  const stageHeight = Math.max(0, stage.height);

  // Fit the on-screen footprint (swapped for a quarter turn) inside the stage.
  const footprintAspect = quarterTurn ? 1 / aspect : aspect;
  let footprintWidth = Math.min(stageWidth, stageHeight * footprintAspect);
  let footprintHeight = footprintWidth / footprintAspect;

  if (known) {
    const naturalWidth = quarterTurn ? mediaHeight : mediaWidth;
    if (footprintWidth > naturalWidth) {
      footprintWidth = naturalWidth;
      footprintHeight = footprintWidth / footprintAspect;
    }
  }

  const width = Math.max(1, Math.round(quarterTurn ? footprintHeight : footprintWidth));
  const height = Math.max(1, Math.round(quarterTurn ? footprintWidth : footprintHeight));
  return { height, width };
}
