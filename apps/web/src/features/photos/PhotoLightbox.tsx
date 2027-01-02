import {
  ChevronLeft,
  ChevronRight,
  CirclePlay,
  Download,
  Heart,
  Info,
  Link2,
  MonitorPlay,
  PenLine,
  RotateCw,
  Send,
  Trash2,
  X,
} from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { Asset, PhotosApi } from "../../api/photos";
import { assetDownloadUrl, photosApi } from "../../api/photos";
import { IconButton } from "../../components/IconButton";
import { Kbd } from "../../components/Kbd";
import { Tooltip } from "../../components/Tooltip";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { formatBytes, formatMessage } from "../../lib/format";
import { navigateTo } from "../../lib/navigation";
import { isEditableTarget } from "../../lib/shortcuts";
import { interceptDownloadClick } from "../downloads/assetDownloads";
import { PhotoPeople } from "../people/PhotoPeople";
import { useCurrentSpace } from "../spaces/SpaceContext";
import { CommentsPanel } from "../spaces/social/CommentsPanel";
import { SocialBar } from "../spaces/social/SocialBar";
import { useAssetSocial } from "../spaces/social/useAssetSocial";
import { PhotoEditor } from "./editor/PhotoEditor";
import { ProcessingStateBadge } from "./ProcessingStateBadge";
import { EditDateDialog } from "./viewer/EditDateDialog";
import { InfoPanel } from "./viewer/InfoPanel";
import { MediaStage } from "./viewer/MediaStage";
import { adjacentNeighbors, usePlaybackWarmup, usePreloadNeighbors } from "./viewer/usePreloadNeighbors";
import { useViewerAsset } from "./viewer/useViewerAsset";

export type PhotoLightboxApi = Pick<PhotosApi, "editDate" | "getPhoto" | "rotatePhoto"> &
  Partial<Pick<PhotosApi, "saveEditedCopy">>;

export type PhotoLightboxProps = {
  api?: PhotoLightboxApi;
  asset: Asset | null;
  /** Receives the asset returned by a date edit or a rotation so the caller can refresh its copy. */
  onAssetChange?: (asset: Asset) => void;
  onClose: () => void;
  onDelete?: (asset: Asset) => void;
  /** Receives the copy the photo editor saved; without it (or without `api.saveEditedCopy`) there is no Edit. */
  onEditedCopy?: (copy: Asset) => void;
  onNext?: () => void;
  onPrevious?: () => void;
  onShare?: (asset: Asset) => void;
  /** Set when this engine can make public links; shown for photos only. */
  onPublicLink?: (asset: Asset) => void;
  /** Starts a slideshow at this asset over the list the viewer pages through. */
  onSlideshow?: (asset: Asset) => void;
  onToggleFavorite: (asset: Asset) => void;
  position?: { index: number; total: number };
  /**
   * Neighbours whose previews are warmed for instant paging, highest priority first (`neighborsToPreload`). With
   * `position`, the next and previous videos that stream from a playback copy also get its first megabyte requested.
   */
  preload?: Asset[];
};

const noPreload: Asset[] = [];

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
 * Full-screen photo viewer, always dark. ← → page, Esc closes, `i` toggles the info panel, `+` `-` `0` zoom (also
 * wheel, trackpad pinch, double click on photos; drag pans).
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
  onEditedCopy,
  onNext,
  onPrevious,
  onShare,
  onPublicLink,
  onSlideshow,
  onToggleFavorite,
  position,
  preload = noPreload,
}: PhotoLightboxProps & { asset: Asset }) {
  const titleId = useId();
  const infoId = useId();
  const commentsId = useId();
  const panelRef = useRef<HTMLDivElement | null>(null);
  const [infoOpen, setInfoOpen] = useState(false);
  const [commentsOpen, setCommentsOpen] = useState(false);
  const [editOpen, setEditOpen] = useState(false);
  const [editorOpen, setEditorOpen] = useState(false);
  const [motionOn, setMotionOn] = useState(false);
  const [settledId, setSettledId] = useState<string | null>(null);
  const { actionError, applyUpdate, asset, rotate, rotating } = useViewerAsset(api, assetProp, infoOpen, onAssetChange);
  const isVideo = asset.kind === "video";
  const saveEditedCopy = api.saveEditedCopy;
  const canEdit = !isVideo && Boolean(saveEditedCopy && onEditedCopy);
  usePreloadNeighbors(preload, settledId === asset.id);
  usePlaybackWarmup(adjacentNeighbors(preload, position), settledId === asset.id);

  // biome-ignore lint/correctness/useExhaustiveDependencies: asset.id is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    setMotionOn(false);
  }, [asset.id]);

  const openEditor = canEdit ? () => setEditorOpen(true) : undefined;
  const toggleInfo = () => {
    setCommentsOpen(false);
    setInfoOpen((open) => !open);
  };
  const handlers = useRef({
    editing: editorOpen,
    onClose,
    onNext,
    onPrevious,
    openEditor,
    toggleInfo,
  });
  handlers.current = {
    editing: editorOpen,
    onClose,
    onNext,
    onPrevious,
    openEditor,
    toggleInfo,
  };

  useEffect(() => {
    const returnFocus = document.activeElement as HTMLElement | null;
    panelRef.current?.focus();

    function onKeyDown(event: KeyboardEvent) {
      const panel = panelRef.current;
      const target = event.target as Node | null;
      // A dialog opened above (edit date, share, the editor) owns the keyboard.
      if (!panel || handlers.current.editing || (target && !isDocumentLevel(target) && !panel.contains(target))) {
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

      if (isEditableTarget(target) || event.altKey || event.ctrlKey || event.metaKey) {
        return;
      }

      const paging = event.key === "ArrowRight" || event.key === "ArrowLeft";
      if (paging && isVideoControl(target)) {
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
      } else if ((event.key === "e" || event.key === "E") && handlers.current.openEditor) {
        event.preventDefault();
        handlers.current.openEditor();
      }
    }

    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      returnFocus?.focus?.();
    };
  }, []);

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
  const favoriteAction = asset.favorite ? t("photos.unfavorite") : t("photos.favorite");
  const sharedSpace = useCurrentSpace().shared;
  const inSharedSpace = sharedSpace !== null;
  const social = useAssetSocial(sharedSpace?.id ?? null, asset.id);
  const favoriteLabel =
    inSharedSpace && !asset.favorite ? `${favoriteAction} · ${t("spaces.favorites.shared")}` : favoriteAction;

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
        <div className="relative min-w-0 flex-1 overflow-hidden">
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
            <MediaStage asset={asset} motionOn={motionOn} onPreviewSettled={setSettledId} />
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
              {canEdit ? (
                <IconButton
                  aria-keyshortcuts="e"
                  icon={<PenLine />}
                  label={`${t("editor.open")} · E`}
                  onClick={() => setEditorOpen(true)}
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
              {onSlideshow ? (
                <IconButton
                  icon={<MonitorPlay />}
                  label={t("slideshow.startFromHere")}
                  onClick={() => onSlideshow(asset)}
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
                onClick={toggleInfo}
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
              {onPublicLink && (asset.kind === "image" || asset.kind === "video") ? (
                <IconButton
                  icon={<Link2 />}
                  label={t("publicLink.action")}
                  onClick={() => onPublicLink(asset)}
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
                  onClick={interceptDownloadClick({
                    id: asset.id,
                    name: asset.filename,
                    sizeBytes: asset.size_bytes,
                  })}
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
          {sharedSpace ? (
            <div className="absolute bottom-4 left-4 z-10 sm:bottom-12 sm:left-6">
              <SocialBar
                commentsId={commentsId}
                commentsOpen={commentsOpen}
                onToggleComments={() => {
                  setInfoOpen(false);
                  setCommentsOpen((open) => !open);
                }}
                social={social}
              />
            </div>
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
              <Kbd className={overlayKbd}>+</Kbd>
              <Kbd className={overlayKbd}>−</Kbd>
              {t("viewer.hint.zoom")}
            </span>
            <span className="inline-flex items-center gap-1.5">
              <Kbd className={overlayKbd}>i</Kbd>
              {t("viewer.hint.info")}
            </span>
            {canEdit ? (
              <span className="inline-flex items-center gap-1.5">
                <Kbd className={overlayKbd}>E</Kbd>
                {t("editor.open")}
              </span>
            ) : null}
            <span className="inline-flex items-center gap-1.5">
              <Kbd className={overlayKbd}>Esc</Kbd>
              {t("quicklook.hint.close")}
            </span>
          </div>
        </div>

        {commentsOpen && sharedSpace ? (
          <CommentsPanel
            className="absolute inset-x-0 bottom-0 z-20 max-h-[70%] rounded-t-xl border-t sm:static sm:max-h-none sm:w-96 sm:shrink-0 sm:rounded-none sm:border-l sm:border-t-0"
            id={commentsId}
            onClose={() => setCommentsOpen(false)}
            social={social}
            spaceId={sharedSpace.id}
          />
        ) : null}
        {infoOpen ? (
          <InfoPanel
            asset={asset}
            className="absolute inset-x-0 bottom-0 z-20 max-h-[55%] rounded-t-xl border-t sm:static sm:max-h-none sm:w-80 sm:shrink-0 sm:rounded-none sm:border-l sm:border-t-0"
            id={infoId}
            onClose={() => setInfoOpen(false)}
            onEditDate={() => setEditOpen(true)}
            people={
              inSharedSpace || asset.kind !== "image" ? null : (
                <PhotoPeople
                  assetId={asset.id}
                  onOpenPerson={(id) => {
                    onClose();
                    navigateTo(`/people/${encodeURIComponent(id)}`);
                  }}
                />
              )
            }
          />
        ) : null}
      </div>

      <EditDateDialog api={api} asset={asset} onOpenChange={setEditOpen} onSaved={applyUpdate} open={editOpen} />
      {editorOpen && saveEditedCopy && onEditedCopy ? (
        <PhotoEditor
          asset={asset}
          onClose={() => {
            setEditorOpen(false);
            panelRef.current?.focus();
          }}
          onSave={(image, filename) => saveEditedCopy(asset.id, image, filename)}
          onSaved={(copy) => {
            setEditorOpen(false);
            onEditedCopy(copy);
          }}
        />
      ) : null}
    </div>,
    document.body,
  );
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

/** A seek or volume slider of the video player: ← → adjust it instead of paging. */
function isVideoControl(target: EventTarget | null): boolean {
  return (
    target instanceof Element &&
    (target.tagName === "INPUT" || target.getAttribute("role") === "slider") &&
    target.closest("[data-video-player]") !== null
  );
}

function isDocumentLevel(target: Node): boolean {
  return target === document || target === document.body || target === document.documentElement;
}
