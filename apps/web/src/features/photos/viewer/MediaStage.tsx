import type { RefObject } from "react";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { Asset } from "../../../api/photos";
import { assetDownloadUrl, assetPreviewUrl, assetThumbnailUrl, videoSourceFor } from "../../../api/photos";
import { Spinner } from "../../../components/Spinner";
import { useElementSize } from "../../../components/useElementSize";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { thumbhashPlaceholder } from "../../../lib/thumbhashPlaceholder";
import { interceptDownloadClick } from "../../downloads/assetDownloads";
import type { BoxSize } from "./fitBox";
import { fitBox, normalizeRotation } from "./fitBox";
import { MotionPlayer } from "./MotionPlayer";
import { useZoomPan } from "./useZoomPan";
import { VideoPlayer } from "./VideoPlayer";
import type { ZoomGeometry } from "./zoomMath";

export type MediaStageProps = {
  asset: Asset;
  className?: string;
  motionOn: boolean;
  /** Called with the asset id once its sharp preview is on screen (or failed), to start warming neighbours. */
  onPreviewSettled?: (assetId: string) => void;
};

/** Delay before the "loading" spinner shows over the thumbnail. */
const slowPreviewMs = 400;
const videoFallbackAspect = 16 / 9;

/** Lightbox padding (`px-20`, `pt-20 pb-16`), used until the stage is measured. */
function viewportStage(): BoxSize {
  if (typeof window === "undefined") {
    return { height: 720, width: 1280 };
  }
  return { height: Math.max(1, window.innerHeight - 144), width: Math.max(1, window.innerWidth - 160) };
}

/**
 * The viewer's media area. The media gets a fixed box from its known size before any pixel arrives, so paging never
 * collapses or reflows: photos stack the ThumbHash, the cached grid thumbnail and the sharp preview; videos get the
 * player at its final size, playing the original when it is on this device and else the lighter playback copy (back
 * to the original once if the copy fails). Clicks outside the box fall through to the lightbox backdrop.
 * Photos zoom and pan inside the stage's parent (the viewer's media area); videos zoom inside their player.
 */
export function MediaStage({ asset, className, motionOn, onPreviewSettled }: MediaStageProps) {
  const stageRef = useRef<HTMLDivElement | null>(null);
  const measured = useElementSize(stageRef, viewportStage());
  const stage = measured.width > 0 && measured.height > 0 ? measured : viewportStage();

  return (
    <div
      className={cx("pointer-events-none relative flex size-full items-center justify-center", className)}
      data-media-stage=""
      ref={stageRef}
    >
      {asset.kind === "video" ? (
        <VideoStage asset={asset} key={asset.id} stage={stage} />
      ) : (
        <PhotoStage
          asset={asset}
          key={asset.id}
          motionOn={motionOn}
          onPreviewSettled={onPreviewSettled}
          stage={stage}
          stageRef={stageRef}
        />
      )}
    </div>
  );
}

type PreviewState = "error" | "instant" | "loaded" | "loading";

function PhotoStage({
  asset,
  motionOn,
  onPreviewSettled,
  stage,
  stageRef,
}: {
  asset: Asset;
  motionOn: boolean;
  onPreviewSettled?: (assetId: string) => void;
  stage: BoxSize;
  stageRef: RefObject<HTMLDivElement | null>;
}) {
  const previewRef = useRef<HTMLImageElement | null>(null);
  const [preview, setPreview] = useState<PreviewState>("loading");
  const [slow, setSlow] = useState(false);
  const [naturalAspect, setNaturalAspect] = useState<number | null>(null);
  const settledRef = useRef(onPreviewSettled);
  settledRef.current = onPreviewSettled;

  const rotation = normalizeRotation(asset.rotation);
  const box = fitBox({ media: asset, naturalAspect, rotation, stage });
  const placeholder = thumbhashPlaceholder(asset.thumbhash);
  // `thumbnail_etag: null` means no thumbnail exists yet; keep the ThumbHash instead of a doomed request.
  const thumbnailSrc = asset.thumbnail_etag === null ? null : assetThumbnailUrl(asset, 256);
  const hasSize = Boolean(asset.width && asset.height);
  const shown = preview === "instant" || preview === "loaded";

  const zoomRef = useRef<HTMLDivElement | null>(null);
  const quarterTurn = rotation % 180 === 90;
  const measure = useCallback((): ZoomGeometry | null => {
    const stageElement = stageRef.current;
    if (!stageElement) {
      return null;
    }
    const rect = stageElement.getBoundingClientRect();
    const area = (stageElement.parentElement ?? stageElement).getBoundingClientRect();
    return {
      center: { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 },
      size: quarterTurn ? { height: box.width, width: box.height } : { height: box.height, width: box.width },
      viewport: { bottom: area.bottom, left: area.left, right: area.right, top: area.top },
    };
  }, [box.height, box.width, quarterTurn, stageRef]);
  const zoom = useZoomPan({
    doubleClick: true,
    keyboard: true,
    measure,
    resetKey: `${box.width}x${box.height}@${rotation}`,
    surfaceRef: zoomRef,
  });
  // Zooming past the preview's pixels swaps in the original once, like Android's progressive viewer.
  const [wantsOriginal, setWantsOriginal] = useState(false);
  const [originalLoaded, setOriginalLoaded] = useState(false);
  const originalEligible = canZoomIntoOriginal(asset);
  useEffect(() => {
    if (zoom.zoomed && originalEligible) {
      setWantsOriginal(true);
    }
  }, [originalEligible, zoom.zoomed]);

  // A preview already in the memory cache (warmed by the preloader) shows at once, without the fade.
  useLayoutEffect(() => {
    const image = previewRef.current;
    if (image?.complete && image.naturalWidth > 0) {
      setPreview("instant");
    }
  }, []);

  useEffect(() => {
    if (preview === "loading") {
      const timer = setTimeout(() => setSlow(true), slowPreviewMs);
      return () => clearTimeout(timer);
    }
    settledRef.current?.(asset.id);
    return undefined;
  }, [asset.id, preview]);

  function learnAspect(image: HTMLImageElement) {
    if (!hasSize && image.naturalWidth > 0 && image.naturalHeight > 0) {
      setNaturalAspect(image.naturalWidth / image.naturalHeight);
    }
  }

  return (
    <>
      <div
        className={cx(
          "pointer-events-auto relative flex shrink-0 touch-none items-center justify-center",
          zoom.dragging ? "cursor-grabbing" : zoom.zoomed ? "cursor-grab" : "cursor-zoom-in",
        )}
        data-zoom-layer=""
        data-zoomed={zoom.zoomed ? "" : undefined}
        ref={zoomRef}
        style={{
          height: quarterTurn ? box.width : box.height,
          width: quarterTurn ? box.height : box.width,
          ...zoom.style,
        }}
      >
        <div
          className={cx(
            "relative shrink-0 overflow-hidden bg-white/5 bg-cover bg-center shadow-xl transition-transform duration-200 motion-reduce:transition-none",
            // Scaled up, the rounded corners would grow into visible bites at the edges.
            !zoom.zoomed && "rounded-lg",
          )}
          data-media-box=""
          style={{
            backgroundImage: placeholder ? `url("${placeholder}")` : undefined,
            height: box.height,
            transform: rotation ? `rotate(${rotation}deg)` : undefined,
            width: box.width,
          }}
        >
          {thumbnailSrc ? (
            <img
              alt=""
              className="absolute inset-0 size-full select-none object-contain"
              data-layer="thumbnail"
              decoding="async"
              draggable={false}
              onLoad={(event) => learnAspect(event.currentTarget)}
              src={thumbnailSrc}
            />
          ) : null}
          <img
            alt={asset.filename}
            className={cx(
              "absolute inset-0 size-full select-none object-contain",
              preview === "loaded" && "transition-opacity duration-150 ease-out motion-reduce:transition-none",
              shown ? "opacity-100" : "opacity-0",
            )}
            data-layer="preview"
            decoding="async"
            draggable={false}
            onError={() => setPreview((current) => (current === "loading" ? "error" : current))}
            onLoad={(event) => {
              learnAspect(event.currentTarget);
              setPreview((current) => (current === "instant" ? current : "loaded"));
            }}
            ref={previewRef}
            src={assetPreviewUrl(asset)}
          />
          {wantsOriginal ? (
            <img
              alt=""
              className={cx(
                "absolute inset-0 size-full select-none object-contain transition-opacity duration-150 ease-out motion-reduce:transition-none",
                originalLoaded ? "opacity-100" : "opacity-0",
              )}
              data-layer="original"
              decoding="async"
              draggable={false}
              onLoad={() => setOriginalLoaded(true)}
              src={assetDownloadUrl(asset)}
            />
          ) : null}
          {asset.motion && motionOn ? <MotionPlayer assetId={asset.id} label={t("viewer.motion")} /> : null}
        </div>
      </div>
      {slow && preview === "loading" ? (
        <div
          className="absolute bottom-3 left-1/2 grid size-8 -translate-x-1/2 place-items-center rounded-full bg-black/45 text-white backdrop-blur-sm"
          role="status"
        >
          <Spinner />
          <span className="sr-only">{t("viewer.loadingPreview")}</span>
        </div>
      ) : null}
    </>
  );
}

function VideoStage({ asset, stage }: { asset: Asset; stage: BoxSize }) {
  const box = fitBox({ fallbackAspect: videoFallbackAspect, media: asset, stage });
  const source = videoSourceFor(asset);

  return (
    <div
      className="pointer-events-auto relative shrink-0 rounded-lg shadow-xl"
      data-media-box=""
      style={{ height: box.height, width: box.width }}
    >
      <VideoPlayer
        autoPlay
        className="size-full"
        downloadUrl={assetDownloadUrl(asset)}
        onDownloadClick={interceptDownloadClick({ id: asset.id, name: asset.filename, sizeBytes: asset.size_bytes })}
        durationMs={asset.duration_ms}
        fallbackSrc={source.fallbackSrc}
        globalShortcuts
        height={box.height}
        label={asset.filename}
        placeholder={thumbhashPlaceholder(asset.thumbhash)}
        poster={assetPreviewUrl(asset)}
        src={source.src}
        width={box.width}
        zoomable
      />
    </div>
  );
}

/** The preview tops out at this side (`PREVIEW_IMAGE_MAX_SIDE` in the engine). */
const previewMaxSide = 1600;
/** Same ceiling as Android's `ProgressiveQuality.MAX_ORIGINAL_MEGAPIXELS`. */
const maxOriginalMegapixels = 40;
const browserDecodable = new Set(["image/avif", "image/bmp", "image/jpeg", "image/png", "image/webp"]);

/** True when zooming should load the original: the browser can draw it and it has more pixels than the preview. */
export function canZoomIntoOriginal(asset: Pick<Asset, "height" | "mime_type" | "width">): boolean {
  const { height, width } = asset;
  if (!width || !height || !browserDecodable.has(asset.mime_type.toLowerCase())) {
    return false;
  }
  return Math.max(width, height) > previewMaxSide && (width * height) / 1_000_000 <= maxOriginalMegapixels;
}
