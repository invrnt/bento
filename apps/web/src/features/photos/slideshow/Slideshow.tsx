import { ChevronLeft, ChevronRight, Pause, Play, Shuffle, X } from "lucide-react";
import type { ReactNode } from "react";
import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { PhotoAsset } from "../../../api/photos";
import { IconButton } from "../../../components/IconButton";
import { Spinner } from "../../../components/Spinner";
import { useElementSize } from "../../../components/useElementSize";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { trapFocus } from "../../../lib/focus";
import { formatMessage, formatNumber } from "../../../lib/format";
import { isEditableTarget } from "../../../lib/shortcuts";
import type { BoxSize } from "../viewer/fitBox";
import { fitBox, normalizeRotation } from "../viewer/fitBox";
import { slideshowIntervals } from "./slideshowModel";
import type { SlideshowSource, SlideshowSourceApi } from "./slideshowSource";
import { useSlideshowSource } from "./slideshowSource";
import type { ImageLoader } from "./useSlideshow";
import { slideUrl, useSlideshow } from "./useSlideshow";

// The viewer's fade-in keyframe, slowed down for a crossfade; played in reverse it fades the outgoing photo out.
const crossfadeIn = "animate-[fade-in_700ms_var(--ease-in-out)_both] motion-reduce:animate-none";
const crossfadeOut = "animate-[fade-in_700ms_var(--ease-in-out)_reverse_both] motion-reduce:hidden";

/** The controls fade out after this long without pointer or keyboard input while playing. */
export const controlsIdleMs = 2000;

export type SlideshowProps = {
  api: SlideshowSourceApi;
  /** Called on exit with the photo last on screen, so the caller can return to it. */
  onClose: (last: PhotoAsset | null) => void;
  source: SlideshowSource;
  loadImage?: ImageLoader;
  random?: () => number;
};

/**
 * Full-screen slideshow of photo previews (never originals). Plays a list, a whole album or Favoritos, or a memory;
 * videos are skipped. Space plays/pauses, ← → move, Esc exits; the controls hide after a short idle time. It asks for
 * the Fullscreen API (and stays a full-window overlay without it) and a screen wake lock while open.
 */
export function Slideshow({ api, loadImage, onClose, random, source }: SlideshowProps) {
  const loaded = useSlideshowSource(api, source);
  const lastShown = useRef<PhotoAsset | null>(null);
  const close = useRef(onClose);
  close.current = onClose;
  const exit = () => close.current(lastShown.current);

  return (
    <SlideshowShell onExit={exit}>
      {loaded.status === "loading" ? <Status busy>{t("slideshow.loading")}</Status> : null}
      {loaded.status === "error" ? <Status>{t("slideshow.loadError")}</Status> : null}
      {loaded.status === "ready" && loaded.assets.length === 0 ? <Status>{t("slideshow.empty")}</Status> : null}
      {loaded.status === "ready" && loaded.assets.length > 0 ? (
        <SlideshowPlayer
          assets={loaded.assets}
          loadImage={loadImage}
          onExit={exit}
          onShown={(asset) => {
            lastShown.current = asset;
          }}
          random={random}
          startId={loaded.startId}
        />
      ) : null}
      {loaded.status !== "ready" || loaded.assets.length === 0 ? (
        <div className="absolute right-4 top-4 z-10">
          <IconButton
            icon={<X />}
            label={t("slideshow.exit")}
            onClick={exit}
            size="lg"
            tooltipSide="bottom"
            variant="overlay"
          />
        </div>
      ) : null}
    </SlideshowShell>
  );
}

/** The full-screen surface: fullscreen and wake lock while mounted, Esc and Tab handled for whatever it shows. */
function SlideshowShell({ children, onExit }: { children: ReactNode; onExit: () => void }) {
  const rootRef = useRef<HTMLDivElement | null>(null);
  const exitRef = useRef(onExit);
  exitRef.current = onExit;

  useEffect(() => {
    const root = rootRef.current;
    if (!root) {
      return;
    }
    const returnFocus = document.activeElement as HTMLElement | null;
    root.focus();
    let entered = false;
    let closed = false;

    // Leaving fullscreen from outside (the browser's own Esc, F11) ends the slideshow too.
    function onFullscreenChange() {
      if (document.fullscreenElement === root) {
        entered = true;
      } else if (entered && !closed) {
        closed = true;
        exitRef.current();
      }
    }
    document.addEventListener("fullscreenchange", onFullscreenChange);
    if (typeof root.requestFullscreen === "function" && !document.fullscreenElement) {
      root.requestFullscreen().catch(() => {
        // Not allowed here: the fixed overlay already covers the window.
      });
    }

    function onKeyDown(event: KeyboardEvent) {
      if (event.key === "Escape") {
        event.preventDefault();
        closed = true;
        exitRef.current();
      } else if (event.key === "Tab" && root) {
        trapFocus(event, root);
      }
    }
    document.addEventListener("keydown", onKeyDown);

    return () => {
      closed = true;
      document.removeEventListener("fullscreenchange", onFullscreenChange);
      document.removeEventListener("keydown", onKeyDown);
      if (document.fullscreenElement === root) {
        document.exitFullscreen?.().catch(() => undefined);
      }
      returnFocus?.focus?.();
    };
  }, []);

  useWakeLock();

  return createPortal(
    <div
      aria-label={t("slideshow.label")}
      aria-modal="true"
      className="fixed inset-0 z-60 animate-fade-in overflow-hidden bg-black text-white outline-none [color-scheme:dark]"
      data-slideshow=""
      ref={rootRef}
      role="dialog"
      tabIndex={-1}
    >
      {children}
    </div>,
    document.body,
  );
}

function Status({ busy = false, children }: { busy?: boolean; children: ReactNode }) {
  return (
    <div className="flex size-full flex-col items-center justify-center gap-3 text-base text-white/75" role="status">
      {busy ? <Spinner /> : null}
      <p>{children}</p>
    </div>
  );
}

/** Keeps the screen on while the slideshow is open, where the Screen Wake Lock API exists; failures are ignored. */
function useWakeLock() {
  useEffect(() => {
    const wakeLock = (navigator as Navigator & { wakeLock?: { request(type: "screen"): Promise<WakeLockLike> } })
      .wakeLock;
    if (!wakeLock) {
      return;
    }
    let sentinel: WakeLockLike | null = null;
    let active = true;
    const acquire = () => {
      wakeLock.request("screen").then(
        (lock) => {
          if (active) sentinel = lock;
          else void lock.release().catch(() => undefined);
        },
        () => undefined,
      );
    };
    // The browser drops the lock when the window is hidden; take it again on return.
    const onVisibility = () => {
      if (document.visibilityState === "visible") acquire();
    };
    acquire();
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      active = false;
      document.removeEventListener("visibilitychange", onVisibility);
      void sentinel?.release().catch(() => undefined);
    };
  }, []);
}

type WakeLockLike = { release(): Promise<void> };

function SlideshowPlayer({
  assets,
  loadImage,
  onExit,
  onShown,
  random,
  startId,
}: {
  assets: readonly PhotoAsset[];
  loadImage?: ImageLoader;
  onExit: () => void;
  onShown: (asset: PhotoAsset) => void;
  random?: () => number;
  startId: string | null;
}) {
  const show = useSlideshow({ assets, loadImage, random, startId });
  const { next, previous, togglePlay } = show;
  const { intervalMs, playing, shuffle } = show.state;
  const stageRef = useRef<HTMLDivElement | null>(null);
  const stage = useElementSize(stageRef, viewport());
  const [idle, setIdle] = useState(false);
  const [wake, setWake] = useState(0);
  const hidden = idle && playing && show.shown !== null;

  const shownRef = useRef(onShown);
  shownRef.current = onShown;
  useEffect(() => {
    if (show.shown) shownRef.current(show.shown);
  }, [show.shown]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: wake restarts the idle countdown on every input
  useEffect(() => {
    setIdle(false);
    const timer = setTimeout(() => setIdle(true), controlsIdleMs);
    return () => clearTimeout(timer);
  }, [wake]);

  const actions = useRef({ next, previous, togglePlay });
  actions.current = { next, previous, togglePlay };

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      setWake((count) => count + 1);
      if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || isEditableTarget(event.target)) {
        return;
      }
      if (event.key === "ArrowRight") {
        event.preventDefault();
        actions.current.next();
      } else if (event.key === "ArrowLeft") {
        event.preventDefault();
        actions.current.previous();
      } else if (event.key === " " && !isButton(event.target)) {
        // On a focused button Space presses that button instead.
        event.preventDefault();
        actions.current.togglePlay();
      }
    }
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, []);

  if (show.exhausted) {
    return (
      <>
        <Status>{t("slideshow.empty")}</Status>
        <div className="absolute right-4 top-4 z-10">
          <IconButton icon={<X />} label={t("slideshow.exit")} onClick={onExit} size="lg" variant="overlay" />
        </div>
      </>
    );
  }

  const position = formatMessage("slideshow.position", {
    current: formatNumber(show.position.index + 1),
    total: formatNumber(show.position.total),
  });

  return (
    <div
      className={cx("absolute inset-0", hidden && "cursor-none")}
      onPointerDown={() => setWake((count) => count + 1)}
      onPointerMove={() => setWake((count) => count + 1)}
    >
      <div className="absolute inset-0" ref={stageRef}>
        {show.outgoing && show.outgoing.id !== show.shown?.id ? (
          <Slide
            asset={show.outgoing}
            className={crossfadeOut}
            key={`out:${show.outgoing.id}`}
            stage={stage}
          />
        ) : null}
        {show.shown ? (
          <Slide
            asset={show.shown}
            className={show.outgoing ? crossfadeIn : "animate-fade-in"}
            key={`in:${show.shown.id}`}
            stage={stage}
          />
        ) : (
          <Status busy>{t("viewer.loadingPreview")}</Status>
        )}
      </div>

      <div
        className={cx(
          "transition-opacity duration-300 motion-reduce:transition-none",
          hidden ? "pointer-events-none opacity-0" : "opacity-100",
        )}
        data-slideshow-controls=""
      >
        <div className="pointer-events-none absolute inset-x-0 top-0 flex items-start justify-between gap-4 bg-linear-to-b from-black/60 to-black/0 px-4 pb-12 pt-4 sm:px-6">
          <div className="min-w-0 pt-2">
            <p className="truncate text-md font-semibold text-white">{show.shown?.filename ?? ""}</p>
            <p className="mt-1 text-sm tabular-nums text-white/70">{position}</p>
          </div>
          <div className="pointer-events-auto">
            <IconButton
              aria-keyshortcuts="Escape"
              icon={<X />}
              label={t("slideshow.exit")}
              onClick={onExit}
              size="lg"
              tooltipSide="bottom"
              variant="overlay"
            />
          </div>
        </div>

        <div className="pointer-events-none absolute inset-x-0 bottom-0 flex justify-center bg-linear-to-t from-black/60 to-black/0 px-4 pb-6 pt-16">
          <div className="pointer-events-auto flex flex-wrap items-center justify-center gap-1.5 rounded-xl border border-white/10 bg-black/45 p-1.5 shadow-xl backdrop-blur-md">
            <IconButton
              aria-keyshortcuts="ArrowLeft"
              icon={<ChevronLeft />}
              label={t("slideshow.previous")}
              onClick={previous}
              size="lg"
              variant="overlay"
            />
            <IconButton
              aria-keyshortcuts="Space"
              icon={playing ? <Pause /> : <Play />}
              label={playing ? t("slideshow.pause") : t("slideshow.play")}
              onClick={togglePlay}
              size="lg"
              variant="overlay"
            />
            <IconButton
              aria-keyshortcuts="ArrowRight"
              icon={<ChevronRight />}
              label={t("slideshow.next")}
              onClick={next}
              size="lg"
              variant="overlay"
            />
            <span aria-hidden="true" className="mx-1 h-6 w-px bg-white/15" />
            <fieldset className="m-0 flex items-center gap-1 border-0 p-0">
              <legend className="sr-only">{t("slideshow.interval")}</legend>
              {slideshowIntervals.map((value) => {
                const seconds = formatNumber(value / 1000);
                const active = value === intervalMs;
                return (
                  <button
                    aria-label={formatMessage("slideshow.secondsLong", { seconds })}
                    aria-pressed={active}
                    className={cx(
                      "focus-ring h-10 min-w-12 rounded-md border px-2.5 text-sm font-medium tabular-nums transition-colors duration-150",
                      active
                        ? "border-white/30 bg-white/20 text-white"
                        : "border-transparent text-white/70 hover:bg-white/10 hover:text-white",
                    )}
                    key={value}
                    onClick={() => show.setIntervalMs(value)}
                    type="button"
                  >
                    {formatMessage("slideshow.seconds", { seconds })}
                  </button>
                );
              })}
            </fieldset>
            <span aria-hidden="true" className="mx-1 h-6 w-px bg-white/15" />
            <IconButton
              aria-pressed={shuffle}
              className={cx(shuffle && "border-white/30 bg-white/20")}
              icon={<Shuffle className={cx(shuffle && "text-accent")} />}
              label={t("slideshow.shuffle")}
              onClick={show.toggleShuffle}
              size="lg"
              variant="overlay"
            />
          </div>
        </div>
      </div>
    </div>
  );
}

/** One photo's preview, as large as the screen allows, with the viewer's rotation override applied. */
function Slide({ asset, className, stage }: { asset: PhotoAsset; className?: string; stage: BoxSize }) {
  const rotation = normalizeRotation(asset.rotation);
  const box = fitBox({ media: asset, rotation, stage });
  return (
    <div className={cx("absolute inset-0 flex items-center justify-center", className)} data-slide={asset.id}>
      <img
        alt={asset.filename}
        className="max-w-none shrink-0 select-none object-contain"
        decoding="async"
        draggable={false}
        src={slideUrl(asset)}
        style={{
          height: box.height,
          transform: rotation ? `rotate(${rotation}deg)` : undefined,
          width: box.width,
        }}
      />
    </div>
  );
}

function viewport(): BoxSize {
  if (typeof window === "undefined") {
    return { height: 720, width: 1280 };
  }
  return { height: window.innerHeight, width: window.innerWidth };
}

function isButton(target: EventTarget | null): boolean {
  return target instanceof Element && target.closest("button, a[href], [role='button']") !== null;
}
