import { ChevronLeft, ChevronRight, CirclePlay, Download, Heart, Info, RotateCw, Send, Trash2, X } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { Asset, PhotosApi } from "../../api/photos";
import { assetDownloadUrl, assetPreviewUrl, assetThumbnailUrl, photosApi } from "../../api/photos";
import { IconButton } from "../../components/IconButton";
import { Kbd } from "../../components/Kbd";
import { Tooltip } from "../../components/Tooltip";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { formatBytes, formatMessage } from "../../lib/format";
import { contentUrl } from "../quicklook/quickLookModel";
import { ProcessingStateBadge } from "./ProcessingStateBadge";
import { EditDateDialog } from "./viewer/EditDateDialog";
import { InfoPanel } from "./viewer/InfoPanel";
import { MotionPlayer } from "./viewer/MotionPlayer";

export type PhotoLightboxApi = Pick<PhotosApi, "editDate" | "getPhoto" | "rotatePhoto">;

export type PhotoLightboxProps = {
  api?: PhotoLightboxApi;
  asset: Asset | null;
  /** Receives the asset returned by a date edit or a rotation so the caller can refresh its copy. */
  onAssetChange?: (asset: Asset) => void;
  onClose: () => void;
  onDelete?: (asset: Asset) => void;
  onNext?: () => void;
  onPrevious?: () => void;
  onShare?: (asset: Asset) => void;
  onToggleFavorite: (asset: Asset) => void;
  position?: { index: number; total: number };
};

const focusableSelector = [
  "a[href]",
  "button:not(:disabled)",
  "input:not(:disabled)",
  "select:not(:disabled)",
  "video[controls]",
  '[tabindex]:not([tabindex="-1"])',
].join(",");

const overlayKbd = "border-white/15 bg-white/10 text-white/80 shadow-none";
const overlayLink =
  "focus-ring inline-flex size-10 items-center justify-center rounded-md border border-white/10 bg-black/35 text-white backdrop-blur-md transition-colors duration-150 hover:bg-white/15";

/**
 * Full-screen photo viewer, always dark. ← → page, Esc closes, `i` toggles the info panel.
 * Rotation is a metadata override shown with a CSS transform; Motion Photos play their clip on demand.
 */
export function PhotoLightbox(props: PhotoLightboxProps) {
  if (!props.asset) {
    return null;
  }
  return <PhotoViewer {...props} asset={props.asset} />;
}

function PhotoViewer({
  api = photosApi,
  asset: assetProp,
  onAssetChange,
  onClose,
  onDelete,
  onNext,
  onPrevious,
  onShare,
  onToggleFavorite,
  position,
}: PhotoLightboxProps & { asset: Asset }) {
  const titleId = useId();
  const infoId = useId();
  const panelRef = useRef<HTMLDivElement | null>(null);
  const [override, setOverride] = useState<Asset | null>(null);
  const [detail, setDetail] = useState<Asset | null>(null);
  const [infoOpen, setInfoOpen] = useState(false);
  const [editOpen, setEditOpen] = useState(false);
  const [motionOn, setMotionOn] = useState(false);
  const [rotating, setRotating] = useState(false);
  const [actionError, setActionError] = useState(false);

  const base = override?.id === assetProp.id ? override : assetProp;
  // Detail-only fields (sources, previous_version_id) come from GET /photos/{id}.
  const asset: Asset =
    detail?.id === base.id
      ? { ...base, previous_version_id: detail.previous_version_id, sources: detail.sources }
      : base;
  const isVideo = asset.kind === "video";

  // biome-ignore lint/correctness/useExhaustiveDependencies: assetProp is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    setOverride(null);
  }, [assetProp]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: asset.id is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    setMotionOn(false);
    setActionError(false);
  }, [asset.id]);

  useEffect(() => {
    if (!infoOpen || detail?.id === asset.id) {
      return;
    }
    let active = true;
    api
      .getPhoto(asset.id)
      .then((response) => {
        if (active) {
          setDetail(response);
        }
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, [api, asset.id, detail?.id, infoOpen]);

  const handlers = useRef({ onClose, onNext, onPrevious, toggleInfo: () => setInfoOpen((open) => !open) });
  handlers.current = { onClose, onNext, onPrevious, toggleInfo: () => setInfoOpen((open) => !open) };

  useEffect(() => {
    const returnFocus = document.activeElement as HTMLElement | null;
    panelRef.current?.focus();

    function onKeyDown(event: KeyboardEvent) {
      const panel = panelRef.current;
      const target = event.target as Node | null;
      // A dialog opened above (edit date, share) owns the keyboard.
      if (!panel || (target && !isDocumentLevel(target) && !panel.contains(target))) {
        return;
      }

      if (event.key === "Escape") {
        event.preventDefault();
        handlers.current.onClose();
        return;
      }

      if (event.key === "Tab") {
        trapFocus(event, panel);
        return;
      }

      if (target instanceof HTMLMediaElement || isEditable(target) || event.altKey || event.ctrlKey || event.metaKey) {
        return;
      }

      if (event.key === "ArrowRight" && handlers.current.onNext) {
        event.preventDefault();
        handlers.current.onNext();
      } else if (event.key === "ArrowLeft" && handlers.current.onPrevious) {
        event.preventDefault();
        handlers.current.onPrevious();
      } else if (event.key === "i" || event.key === "I") {
        event.preventDefault();
        handlers.current.toggleInfo();
      }
    }

    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      returnFocus?.focus?.();
    };
  }, []);

  function applyUpdate(updated: Asset) {
    setOverride(updated);
    onAssetChange?.(updated);
  }

  async function rotate() {
    setRotating(true);
    setActionError(false);
    try {
      applyUpdate(await api.rotatePhoto(asset.id, 90));
    } catch {
      setActionError(true);
    } finally {
      setRotating(false);
    }
  }

  const rotation = normalizeRotation(asset.rotation);
  const quarterTurn = rotation % 180 === 90;
  const details = [
    t(isVideo ? "drive.kind.video" : "drive.kind.image"),
    formatBytes(asset.size_bytes),
    position && position.total > 1
      ? formatMessage("quicklook.position", { current: position.index + 1, total: position.total })
      : null,
  ]
    .filter(Boolean)
    .join(" · ");
  const navigable = Boolean(onNext || onPrevious);
  const favoriteLabel = asset.favorite ? t("photos.unfavorite") : t("photos.favorite");

  return createPortal(
    <div className="fixed inset-0 z-50 animate-fade-in bg-media text-white [color-scheme:dark]" role="presentation">
      <div
        aria-labelledby={titleId}
        aria-modal="true"
        className="relative flex h-full outline-none"
        ref={panelRef}
        role="dialog"
        tabIndex={-1}
      >
        <div className="relative min-w-0 flex-1">
          {/* biome-ignore lint/a11y/useKeyWithClickEvents: pointer-only helper (backdrop/propagation guard) */}
          {/* biome-ignore lint/a11y/noStaticElementInteractions: pointer-only helper (backdrop/propagation guard); keyboard has its own path */}
          <div
            className="absolute inset-0 flex items-center justify-center px-4 pb-16 pt-20 sm:px-20"
            onClick={(event) => {
              if (event.target === event.currentTarget) {
                onClose();
              }
            }}
          >
            {isVideo ? (
              // biome-ignore lint/a11y/useMediaCaption: user media without an available caption track
              <video
                aria-label={asset.filename}
                className="max-h-full max-w-full animate-fade-in rounded-lg bg-black shadow-xl"
                controls
                key={asset.id}
                playsInline
                poster={assetThumbnailUrl(asset)}
                preload="metadata"
                src={contentUrl(asset)}
              />
            ) : (
              <div
                className="relative flex max-h-full max-w-full items-center justify-center transition-transform duration-200 motion-reduce:transition-none"
                key={asset.id}
                style={rotation ? { transform: `rotate(${rotation}deg)` } : undefined}
              >
                <img
                  alt={asset.filename}
                  className={cx(
                    "animate-fade-in select-none rounded-lg object-contain shadow-xl",
                    quarterTurn
                      ? "max-h-[calc(100vw-10rem)] max-w-[calc(100vh-9rem)]"
                      : "max-h-[calc(100vh-9rem)] max-w-full",
                  )}
                  draggable={false}
                  src={assetPreviewUrl(asset)}
                />
                {asset.motion && motionOn ? <MotionPlayer assetId={asset.id} label={t("viewer.motion")} /> : null}
              </div>
            )}
          </div>
          <div className="pointer-events-none absolute inset-x-0 top-0 z-10 flex items-start justify-between gap-4 bg-linear-to-b from-black/65 to-black/0 px-4 pb-12 pt-4 sm:px-6">
            <div className="pointer-events-auto min-w-0">
              <h2 className="truncate text-md font-semibold text-white" id={titleId}>
                {asset.filename}
              </h2>
              <div className="mt-1.5 flex flex-wrap items-center gap-2">
                <span className="text-sm tabular-nums text-white/70">{details}</span>
                <ProcessingStateBadge state={asset.processing_state} />
                {actionError ? (
                  <span className="text-sm text-danger-ink" role="alert">
                    {t("viewer.actionError")}
                  </span>
                ) : null}
              </div>
            </div>
            <div className="pointer-events-auto flex shrink-0 items-center gap-1.5">
              {asset.motion && !isVideo ? (
                <IconButton
                  aria-pressed={motionOn}
                  icon={<CirclePlay className={cx(motionOn && "text-accent")} />}
                  label={t("viewer.motion")}
                  onClick={() => setMotionOn((on) => !on)}
                  size="lg"
                  tooltipSide="bottom"
                  variant="overlay"
                />
              ) : null}
              {!isVideo ? (
                <IconButton
                  disabled={rotating}
                  icon={<RotateCw />}
                  label={t("viewer.rotate")}
                  onClick={() => void rotate()}
                  size="lg"
                  tooltipSide="bottom"
                  variant="overlay"
                />
              ) : null}
              <IconButton
                aria-controls={infoOpen ? infoId : undefined}
                aria-expanded={infoOpen}
                aria-keyshortcuts="i"
                icon={<Info />}
                label={t("viewer.info.title")}
                onClick={() => setInfoOpen((open) => !open)}
                size="lg"
                tooltipSide="bottom"
                variant="overlay"
              />
              <IconButton
                aria-pressed={asset.favorite}
                icon={<Heart className={cx(asset.favorite && "fill-shu text-shu")} />}
                label={favoriteLabel}
                onClick={() => onToggleFavorite(asset)}
                size="lg"
                tooltipSide="bottom"
                variant="overlay"
              />
              {onShare ? (
                <IconButton
                  icon={<Send />}
                  label={t("share.action")}
                  onClick={() => onShare(asset)}
                  size="lg"
                  tooltipSide="bottom"
                  variant="overlay"
                />
              ) : null}
              {onDelete ? (
                <IconButton
                  icon={<Trash2 />}
                  label={t("photos.delete")}
                  onClick={() => onDelete(asset)}
                  size="lg"
                  tooltipSide="bottom"
                  variant="overlay"
                />
              ) : null}
              <Tooltip label={t("quicklook.download")} side="bottom">
                <a
                  aria-label={t("quicklook.download")}
                  className={overlayLink}
                  download={asset.filename}
                  href={assetDownloadUrl(asset)}
                >
                  <Download aria-hidden="true" className="size-5" />
                </a>
              </Tooltip>
              <IconButton
                icon={<X />}
                label={t("common.close")}
                onClick={onClose}
                size="lg"
                tooltipSide="bottom"
                variant="overlay"
              />
            </div>
          </div>
          {navigable ? (
            <>
              <div className="absolute left-3 top-1/2 z-10 -translate-y-1/2 sm:left-5">
                <IconButton
                  className="rounded-full"
                  disabled={!onPrevious}
                  icon={<ChevronLeft />}
                  label={t("quicklook.previous")}
                  onClick={onPrevious}
                  size="lg"
                  tooltipSide="right"
                  variant="overlay"
                />
              </div>
              <div className="absolute right-3 top-1/2 z-10 -translate-y-1/2 sm:right-5">
                <IconButton
                  className="rounded-full"
                  disabled={!onNext}
                  icon={<ChevronRight />}
                  label={t("quicklook.next")}
                  onClick={onNext}
                  size="lg"
                  tooltipSide="left"
                  variant="overlay"
                />
              </div>
            </>
          ) : null}
          <div
            aria-hidden="true"
            className="pointer-events-none absolute inset-x-0 bottom-0 hidden items-center justify-center gap-4 pb-5 text-xs text-white/60 sm:flex"
          >
            {navigable ? (
              <span className="inline-flex items-center gap-1.5">
                <Kbd className={overlayKbd}>←</Kbd>
                <Kbd className={overlayKbd}>→</Kbd>
                {t("quicklook.hint.navigate")}
              </span>
            ) : null}
            <span className="inline-flex items-center gap-1.5">
              <Kbd className={overlayKbd}>i</Kbd>
              {t("viewer.hint.info")}
            </span>
            <span className="inline-flex items-center gap-1.5">
              <Kbd className={overlayKbd}>Esc</Kbd>
              {t("quicklook.hint.close")}
            </span>
          </div>
        </div>

        {infoOpen ? (
          <InfoPanel
            asset={asset}
            className="absolute inset-x-0 bottom-0 z-20 max-h-[55%] rounded-t-xl border-t sm:static sm:max-h-none sm:w-80 sm:shrink-0 sm:rounded-none sm:border-l sm:border-t-0"
            id={infoId}
            onClose={() => setInfoOpen(false)}
            onEditDate={() => setEditOpen(true)}
          />
        ) : null}
      </div>

      <EditDateDialog api={api} asset={asset} onOpenChange={setEditOpen} onSaved={applyUpdate} open={editOpen} />
    </div>,
    document.body,
  );
}

function normalizeRotation(value: number | null | undefined): number {
  const degrees = Math.round(value ?? 0) % 360;
  return degrees < 0 ? degrees + 360 : degrees;
}

function getFocusable(root: HTMLElement): HTMLElement[] {
  return Array.from(root.querySelectorAll<HTMLElement>(focusableSelector)).filter(
    (element) => !element.hasAttribute("disabled") && element.tabIndex !== -1,
  );
}

function trapFocus(event: KeyboardEvent, root: HTMLElement) {
  const focusable = getFocusable(root);
  if (focusable.length === 0) {
    event.preventDefault();
    root.focus();
    return;
  }

  const first = focusable[0];
  const last = focusable[focusable.length - 1];
  if (event.shiftKey && (document.activeElement === first || document.activeElement === root)) {
    event.preventDefault();
    last.focus();
  } else if (!event.shiftKey && document.activeElement === last) {
    event.preventDefault();
    first.focus();
  }
}

function isDocumentLevel(target: Node): boolean {
  return target === document || target === document.body || target === document.documentElement;
}

function isEditable(target: Node | null): boolean {
  return (
    target instanceof HTMLElement &&
    (target.isContentEditable || ["INPUT", "SELECT", "TEXTAREA"].includes(target.tagName))
  );
}
