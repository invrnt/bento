import { Check, Download, Maximize, Minimize, Pause, Play, RotateCw, Volume1, Volume2, VolumeX } from "lucide-react";
import type { MouseEvent, KeyboardEvent as ReactKeyboardEvent } from "react";
import { useCallback, useEffect, useId, useRef, useState } from "react";

import { Button } from "../../../components/Button";
import { IconButton } from "../../../components/IconButton";
import { Spinner } from "../../../components/Spinner";
import { Tooltip } from "../../../components/Tooltip";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { formatMessage, formatNumber, formatPercent } from "../../../lib/format";
import { isEditableTarget } from "../../../lib/shortcuts";
import { useZoomPan } from "./useZoomPan";
import {
  audioStorageKey,
  type BufferedSegment,
  bufferedFraction,
  bufferingDelayMs,
  clamp,
  controlsHideDelayMs,
  formatClock,
  haveFutureData,
  type PlaybackRate,
  type PlayerAction,
  parseStoredAudio,
  playbackRates,
  resolveDuration,
  type StoredAudio,
  seekStepSeconds,
  segmentFractions,
  shortcutAction,
  toSegments,
} from "./videoPlayerModel";
import type { ZoomGeometry } from "./zoomMath";

export type VideoPlayerProps = {
  /** The stream to play (`videoSourceFor(asset).src`): the original, or its lighter playback copy. */
  src: string;
  /** Played instead, once, when `src` fails to load (the original behind a playback copy); keeps position and play. */
  fallbackSrc?: string | null;
  /** Accessible name (the filename). */
  label: string;
  /** The fitted box in CSS px, computed by the stage; the player fills exactly this box. */
  width: number;
  height: number;
  /** Shown until the first frame decodes (the 1024 px preview poster). */
  poster?: string;
  /** ThumbHash data URL painted under the poster so the box is never empty. */
  placeholder?: string | null;
  /** Known duration for the time label before metadata arrives. */
  durationMs?: number | null;
  /** Shown in the error overlay. */
  downloadUrl?: string;
  /** Click on that download link (the desktop host saves the file itself). */
  onDownloadClick?: (event: MouseEvent<HTMLAnchorElement>) => void;
  /** Start playing on mount (falls back to paused if the browser refuses). */
  autoPlay?: boolean;
  /** Listen to Space/K, M, F, J, L on the document (not only while focus is inside the player). */
  globalShortcuts?: boolean;
  /** Wheel / pinch zoom and drag-to-pan on the picture (with `globalShortcuts`, also `+` `-` `0`). */
  zoomable?: boolean;
  className?: string;
};

/**
 * Lightbox video player: custom overlay controls, placeholder and poster until the first frame, visible buffering
 * (originals stream slowly from Telegram) and Space/K, M, F, J/L shortcuts. Arrows and Escape stay with the host.
 */
const noSurface = { current: null };

export function VideoPlayer(props: VideoPlayerProps) {
  // A new source starts from a clean slate (position, buffering, error, first frame).
  return <Player key={`${props.src}\n${props.fallbackSrc ?? ""}`} {...props} />;
}

function Player({
  autoPlay = false,
  className,
  downloadUrl,
  durationMs,
  fallbackSrc,
  onDownloadClick,
  globalShortcuts = false,
  height,
  label,
  placeholder,
  poster,
  src,
  width,
  zoomable = false,
}: VideoPlayerProps) {
  const rootRef = useRef<HTMLDivElement | null>(null);
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const seekRef = useRef<HTMLInputElement | null>(null);
  const idleTimer = useRef<number | undefined>(undefined);
  const resumeAt = useRef(0);
  const currentTimeRef = useRef(0);

  const [wantsPlay, setWantsPlay] = useState(false);
  const [started, setStarted] = useState(false);
  const [firstFrame, setFirstFrame] = useState(false);
  const [posterFailed, setPosterFailed] = useState(false);
  const [waiting, setWaiting] = useState(false);
  const [seeking, setSeeking] = useState(false);
  const [readyState, setReadyState] = useState(0);
  const [error, setError] = useState(false);
  const [currentTime, setCurrentTime] = useState(0);
  const [mediaDuration, setMediaDuration] = useState(Number.NaN);
  const [segments, setSegments] = useState<BufferedSegment[]>([]);
  const [scrubTime, setScrubTime] = useState<number | null>(null);
  const [audio, setAudio] = useState<StoredAudio>(readStoredAudio);
  const [rate, setRate] = useState<PlaybackRate>(1);
  const [fullscreen, setFullscreen] = useState(false);
  const [idle, setIdle] = useState(false);
  const [focusVisibleInside, setFocusVisibleInside] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const [showLoading, setShowLoading] = useState(false);
  const [activeSrc, setActiveSrc] = useState(src);
  const resumePlay = useRef(false);

  const duration = resolveDuration(mediaDuration, durationMs);
  const durationRef = useRef(duration);
  durationRef.current = duration;
  currentTimeRef.current = currentTime;
  const shownTime = scrubTime ?? currentTime;

  const measureZoom = useCallback((): ZoomGeometry | null => {
    const root = rootRef.current;
    if (!root) {
      return null;
    }
    const rect = root.getBoundingClientRect();
    const video = videoRef.current;
    const aspect = video && video.videoWidth > 0 && video.videoHeight > 0 ? video.videoWidth / video.videoHeight : 0;
    // The picture inside `object-contain`: letterbox bars are not panned into view.
    const size =
      aspect > 0
        ? rect.width / rect.height > aspect
          ? { height: rect.height, width: rect.height * aspect }
          : { height: rect.width / aspect, width: rect.width }
        : { height: rect.height, width: rect.width };
    return {
      center: { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 },
      size,
      viewport: { bottom: rect.bottom, left: rect.left, right: rect.right, top: rect.top },
    };
  }, []);
  const zoom = useZoomPan({
    keyboard: zoomable && globalShortcuts,
    measure: measureZoom,
    resetKey: zoomable ? `${activeSrc}\n${width}x${height}\n${fullscreen}` : "off",
    // The whole player, so the wheel also zooms over the play button and controls; drags skip the controls.
    surfaceRef: zoomable ? rootRef : noSurface,
  });

  const syncMedia = useCallback(() => {
    const video = videoRef.current;
    if (!video) {
      return;
    }
    setCurrentTime(video.currentTime || 0);
    setMediaDuration(video.duration);
    setReadyState(video.readyState);
    setSegments(toSegments(video.buffered));
  }, []);

  const reveal = useCallback(() => {
    setIdle(false);
    window.clearTimeout(idleTimer.current);
    idleTimer.current = window.setTimeout(() => setIdle(true), controlsHideDelayMs);
  }, []);

  const play = useCallback(() => {
    const video = videoRef.current;
    if (!video) {
      return;
    }
    setWantsPlay(true);
    try {
      const result = video.play() as Promise<void> | undefined;
      result?.catch(() => {
        // Autoplay policy, an aborted load or a pause before playback began: stay paused.
        if (videoRef.current?.paused !== false) {
          setWantsPlay(false);
        }
      });
    } catch {
      setWantsPlay(false);
    }
  }, []);

  const pause = useCallback(() => {
    setWantsPlay(false);
    videoRef.current?.pause();
  }, []);

  const togglePlay = useCallback(() => {
    const video = videoRef.current;
    if (!video) {
      return;
    }
    if (video.paused || video.ended) {
      play();
    } else {
      pause();
    }
  }, [pause, play]);

  const seekTo = useCallback((seconds: number) => {
    const video = videoRef.current;
    if (!video) {
      return;
    }
    const known = durationRef.current;
    const target = clamp(seconds, 0, known > 0 ? known : Number.POSITIVE_INFINITY);
    video.currentTime = target;
    setCurrentTime(target);
  }, []);

  const seekBy = useCallback((delta: number) => seekTo((videoRef.current?.currentTime ?? 0) + delta), [seekTo]);

  const toggleMute = useCallback(() => {
    setAudio((current) =>
      current.muted || current.volume === 0
        ? { muted: false, volume: current.volume || 0.5 }
        : { ...current, muted: true },
    );
  }, []);

  const toggleFullscreen = useCallback(() => {
    const root = rootRef.current;
    if (!root) {
      return;
    }
    try {
      const request = document.fullscreenElement ? document.exitFullscreen?.() : root.requestFullscreen?.();
      request?.catch(() => undefined);
    } catch {
      // Full screen is not available here (embedded frame, test DOM).
    }
  }, []);

  const runAction = useCallback(
    (action: PlayerAction) => {
      if (action === "toggle") togglePlay();
      else if (action === "mute") toggleMute();
      else if (action === "fullscreen") toggleFullscreen();
      else seekBy(action === "back" ? -seekStepSeconds : seekStepSeconds);
    },
    [seekBy, toggleFullscreen, toggleMute, togglePlay],
  );

  const retry = useCallback(() => {
    const video = videoRef.current;
    if (!video) {
      return;
    }
    resumeAt.current = video.currentTime || currentTimeRef.current;
    setError(false);
    setWaiting(false);
    video.load();
    play();
  }, [play]);

  // Volume and mute live on the element (React does not reflect `muted`) and persist across videos.
  useEffect(() => {
    const video = videoRef.current;
    if (video) {
      video.volume = audio.volume;
      video.muted = audio.muted;
    }
    writeStoredAudio(audio);
  }, [audio]);

  useEffect(() => {
    const video = videoRef.current;
    if (video) {
      video.defaultPlaybackRate = rate;
      video.playbackRate = rate;
    }
  }, [rate]);

  useEffect(() => {
    if (autoPlay) {
      play();
    }
  }, [autoPlay, play]);

  // Switched to the fallback after the first source failed: carry on playing if it was.
  useEffect(() => {
    if (activeSrc !== src && resumePlay.current) {
      resumePlay.current = false;
      play();
    }
  }, [activeSrc, play, src]);

  useEffect(() => {
    const video = videoRef.current;
    const root = rootRef.current;
    return () => {
      window.clearTimeout(idleTimer.current);
      video?.pause();
      if (root && document.fullscreenElement === root) {
        document.exitFullscreen?.().catch(() => undefined);
      }
    };
  }, []);

  useEffect(() => {
    function onFullscreenChange() {
      setFullscreen(rootRef.current !== null && document.fullscreenElement === rootRef.current);
    }
    document.addEventListener("fullscreenchange", onFullscreenChange);
    return () => document.removeEventListener("fullscreenchange", onFullscreenChange);
  }, []);

  // Playback just began: start the idle countdown even if the pointer never moves.
  useEffect(() => {
    if (wantsPlay) {
      reveal();
    }
  }, [reveal, wantsPlay]);

  const loading = !error && ((wantsPlay && (waiting || readyState < haveFutureData)) || seeking);
  useEffect(() => {
    if (!loading) {
      setShowLoading(false);
      return;
    }
    const timer = window.setTimeout(() => setShowLoading(true), bufferingDelayMs);
    return () => window.clearTimeout(timer);
  }, [loading]);

  // The seek slider previews while dragging (`input`) and seeks once on release or per key step (`change`), so a
  // drag does not fire a slow range request for every pixel.
  useEffect(() => {
    const input = seekRef.current;
    if (!input) {
      return;
    }
    function commit() {
      if (input) {
        seekTo(Number(input.value));
      }
      setScrubTime(null);
    }
    input.addEventListener("change", commit);
    return () => input.removeEventListener("change", commit);
  }, [seekTo]);

  useEffect(() => {
    const root = rootRef.current;
    const scope: EventTarget | null = globalShortcuts ? document : root;
    if (!root || !scope) {
      return;
    }

    function onKeyDown(event: Event) {
      if (!(event instanceof KeyboardEvent) || !root) {
        return;
      }
      if (event.defaultPrevented || event.isComposing || hasModifierKey(event)) {
        return;
      }
      const action = shortcutAction(event.key);
      if (!action) {
        return;
      }
      const target = event.target instanceof Element ? event.target : null;
      const inside = target !== null && root.contains(target);
      const ownSlider = inside && target instanceof HTMLInputElement && target.type === "range";
      if (target && !inside && belongsToAnotherSurface(target, root)) {
        return;
      }
      if (isEditableTarget(target) && !ownSlider) {
        return;
      }
      // Space activates a focused button or link natively, the player's own included.
      if (event.key === " " && target?.closest(nativeSpaceSelector) && !ownSlider) {
        return;
      }
      event.preventDefault();
      runAction(action);
      reveal();
    }

    scope.addEventListener("keydown", onKeyDown);
    return () => scope.removeEventListener("keydown", onKeyDown);
  }, [globalShortcuts, reveal, runAction]);

  const paused = !wantsPlay;
  const controlsVisible = paused || !idle || focusVisibleInside || menuOpen;
  const played = duration > 0 ? clamp(shownTime / duration, 0, 1) : 0;
  const bufferedPercent = duration > 0 ? Math.floor(bufferedFraction(segments, shownTime, duration) * 100) : null;
  const clock = `${formatClock(shownTime)} / ${formatClock(duration)}`;
  const volume = audio.muted ? 0 : audio.volume;
  const VolumeIcon = volume === 0 ? VolumeX : volume < 0.5 ? Volume1 : Volume2;
  const compact = width < 420;

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: pointer-only helper (reveals the controls); keyboard has its own path
    <div
      className={cx(
        "relative overflow-hidden rounded-lg bg-black text-white outline-none [color-scheme:dark]",
        fullscreen && "rounded-none",
        !controlsVisible && "cursor-none",
        className,
      )}
      data-video-player=""
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
          setFocusVisibleInside(false);
        }
      }}
      onFocus={(event) => setFocusVisibleInside(event.target !== event.currentTarget && isFocusVisible(event.target))}
      onPointerLeave={() => {
        if (wantsPlay) {
          window.clearTimeout(idleTimer.current);
          setIdle(true);
        }
      }}
      onPointerMove={reveal}
      ref={rootRef}
      style={fullscreen ? { height: "100%", width: "100%" } : { height, width }}
      tabIndex={-1}
    >
      {placeholder ? (
        <div
          aria-hidden="true"
          className="absolute inset-0 bg-cover bg-center"
          style={{ backgroundImage: `url("${placeholder}")` }}
        />
      ) : null}

      {/* biome-ignore lint/a11y/useKeyWithClickEvents: pointer-only helper (click toggles playback); Space/K is the keyboard path */}
      {/* biome-ignore lint/a11y/noStaticElementInteractions: pointer-only helper (click toggles playback); keyboard has its own path */}
      <div
        className={cx(
          "absolute inset-0",
          zoomable && "touch-none",
          zoom.dragging ? "cursor-grabbing" : zoom.zoomed && "cursor-grab",
        )}
        data-zoomed={zoom.zoomed ? "" : undefined}
        onClick={() => {
          togglePlay();
          reveal();
        }}
        onDoubleClick={toggleFullscreen}
      >
        {/* biome-ignore lint/a11y/useMediaCaption: user media without an available caption track */}
        <video
          aria-label={label}
          className="size-full object-contain"
          onCanPlay={syncMedia}
          onDurationChange={syncMedia}
          onEnded={() => {
            setWantsPlay(false);
            syncMedia();
          }}
          onError={() => {
            const video = videoRef.current;
            if (fallbackSrc && activeSrc !== fallbackSrc) {
              resumeAt.current = video?.currentTime || currentTimeRef.current;
              resumePlay.current = wantsPlay;
              setWaiting(false);
              setActiveSrc(fallbackSrc);
              return;
            }
            setError(true);
            setWantsPlay(false);
          }}
          onLoadedData={() => {
            setFirstFrame(true);
            syncMedia();
          }}
          onLoadedMetadata={() => {
            const video = videoRef.current;
            if (video && resumeAt.current > 0) {
              video.currentTime = resumeAt.current;
              resumeAt.current = 0;
            }
            syncMedia();
          }}
          onPause={() => {
            setWantsPlay(false);
            setWaiting(false);
            syncMedia();
          }}
          onPlay={() => {
            setWantsPlay(true);
            setStarted(true);
          }}
          onPlaying={() => {
            setStarted(true);
            setFirstFrame(true);
            setWaiting(false);
            syncMedia();
          }}
          onProgress={syncMedia}
          onSeeked={() => {
            setSeeking(false);
            syncMedia();
          }}
          onSeeking={() => setSeeking(true)}
          onStalled={() => {
            if ((videoRef.current?.readyState ?? 0) < haveFutureData) {
              setWaiting(true);
            }
          }}
          onTimeUpdate={syncMedia}
          onWaiting={() => {
            setWaiting(true);
            syncMedia();
          }}
          playsInline
          preload="metadata"
          ref={videoRef}
          src={activeSrc}
          style={zoom.style}
        />
      </div>

      {poster && !firstFrame && !posterFailed ? (
        <img
          alt=""
          aria-hidden="true"
          className="pointer-events-none absolute inset-0 size-full select-none object-contain"
          draggable={false}
          onError={() => setPosterFailed(true)}
          src={poster}
        />
      ) : null}

      <div
        aria-live="polite"
        className="pointer-events-none absolute inset-0 flex items-center justify-center"
        role="status"
      >
        {showLoading ? (
          <div className="flex animate-fade-in flex-col items-center gap-2 rounded-lg bg-black/55 px-4 py-3 text-center backdrop-blur-md">
            <Spinner className="size-7" />
            <span className="text-sm font-medium">{t("viewer.video.buffering")}</span>
            {bufferedPercent !== null ? (
              <span className="text-xs tabular-nums text-white/70">
                {formatMessage("viewer.video.bufferedPercent", { percent: bufferedPercent })}
              </span>
            ) : null}
          </div>
        ) : null}
      </div>

      {!started && paused && !error && !showLoading ? (
        <button
          aria-keyshortcuts="Space k"
          aria-label={t("viewer.video.play")}
          className="focus-ring absolute left-1/2 top-1/2 inline-flex size-16 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full border border-white/15 bg-black/45 text-white shadow-lg backdrop-blur-md transition-[background-color,scale] duration-150 hover:scale-105 hover:bg-black/60 motion-reduce:hover:scale-100"
          onClick={play}
          type="button"
        >
          <Play aria-hidden="true" className="ml-1 size-7 fill-current" />
        </button>
      ) : null}

      <div
        className={cx(
          "absolute inset-x-0 bottom-0 bg-linear-to-t from-black/75 via-black/35 to-black/0 px-3 pb-2 pt-10 transition-opacity duration-200",
          controlsVisible ? "opacity-100" : "pointer-events-none opacity-0",
        )}
        inert={error}
      >
        <div className="group/seek focus-ring-within relative flex h-4 items-center rounded-full">
          <div className="relative h-1 w-full overflow-hidden rounded-full bg-white/25 transition-[height] duration-150 group-hover/seek:h-1.5">
            {segmentFractions(segments, duration).map((segment) => (
              <span
                className="absolute inset-y-0 bg-white/45"
                key={segment.start}
                style={{ left: `${segment.start * 100}%`, width: `${(segment.end - segment.start) * 100}%` }}
              />
            ))}
            <span className="absolute inset-y-0 left-0 bg-accent" style={{ width: `${played * 100}%` }} />
          </div>
          <span
            aria-hidden="true"
            className="pointer-events-none absolute top-1/2 size-3 -translate-x-1/2 -translate-y-1/2 rounded-full bg-white shadow-md transition-[scale] duration-150 group-hover/seek:scale-125"
            style={{ left: `${played * 100}%` }}
          />
          <input
            aria-label={t("viewer.video.seek")}
            aria-valuetext={clock}
            className="absolute inset-0 m-0 size-full cursor-pointer opacity-0"
            max={duration}
            min={0}
            onChange={(event) => {
              // The native `change` (release or key step) seeks; `input` only previews.
              if (event.nativeEvent.type !== "change") {
                setScrubTime(Number(event.target.value));
              }
            }}
            ref={seekRef}
            step="any"
            type="range"
            value={Math.min(shownTime, duration)}
          />
        </div>

        <div className="mt-1 flex items-center gap-1">
          <IconButton
            aria-keyshortcuts="Space k"
            icon={paused ? <Play className="fill-current" /> : <Pause className="fill-current" />}
            label={paused ? t("viewer.video.play") : t("viewer.video.pause")}
            onClick={togglePlay}
            variant="overlay"
          />
          <IconButton
            aria-keyshortcuts="m"
            icon={<VolumeIcon />}
            label={volume === 0 ? t("viewer.video.unmute") : t("viewer.video.mute")}
            onClick={toggleMute}
            variant="overlay"
          />
          {compact ? null : (
            <div className="focus-ring-within relative mx-1 flex h-4 w-20 items-center rounded-full">
              <div className="relative h-1 w-full overflow-hidden rounded-full bg-white/25">
                <span className="absolute inset-y-0 left-0 bg-white" style={{ width: `${volume * 100}%` }} />
              </div>
              <input
                aria-label={t("viewer.video.volume")}
                aria-valuetext={formatPercent(volume * 100, 0)}
                className="absolute inset-0 m-0 size-full cursor-pointer opacity-0"
                max={1}
                min={0}
                onChange={(event) => {
                  const next = clamp(Number(event.target.value), 0, 1);
                  setAudio({ muted: next === 0, volume: next });
                }}
                step={0.05}
                type="range"
                value={volume}
              />
            </div>
          )}
          <span className="ml-1 truncate text-xs tabular-nums text-white/85">{clock}</span>
          <div className="ml-auto flex items-center gap-1">
            <SpeedMenu
              maxHeight={Math.max(120, height - 72)}
              onOpenChange={setMenuOpen}
              onSelect={setRate}
              open={menuOpen}
              rate={rate}
            />
            <IconButton
              aria-keyshortcuts="f"
              icon={fullscreen ? <Minimize /> : <Maximize />}
              label={fullscreen ? t("viewer.video.exitFullscreen") : t("viewer.video.fullscreen")}
              onClick={toggleFullscreen}
              tooltipAlign="end"
              variant="overlay"
            />
          </div>
        </div>
      </div>

      {error ? (
        <div className="absolute inset-0 flex flex-col items-center justify-center gap-3 bg-black/70 p-4 text-center">
          <p className="text-sm font-medium text-white" role="alert">
            {t("viewer.video.error")}
          </p>
          <div className="flex flex-wrap items-center justify-center gap-2">
            <Button leadingIcon={<RotateCw aria-hidden="true" />} onClick={retry} size="sm" variant="primary">
              {t("viewer.video.retry")}
            </Button>
            {downloadUrl ? (
              <a
                className="focus-ring inline-flex h-8 items-center gap-1.5 rounded-sm border border-white/15 bg-white/10 px-2.5 text-sm font-medium text-white transition-colors duration-150 hover:bg-white/20"
                download
                href={downloadUrl}
                onClick={onDownloadClick}
              >
                <Download aria-hidden="true" className="size-3.5" />
                {t("viewer.video.download")}
              </a>
            ) : null}
          </div>
        </div>
      ) : null}
    </div>
  );
}

function hasModifierKey(event: KeyboardEvent): boolean {
  return event.altKey || event.ctrlKey || event.metaKey || event.shiftKey;
}

/** Elements where Space has a native meaning (press, follow, type). */
const nativeSpaceSelector = 'a[href], button, input, select, textarea, [role="button"], [role^="menuitem"]';

/** A dialog or menu that is not the player's host (e.g. a date editor opened above the lightbox). */
function belongsToAnotherSurface(target: Element, root: HTMLElement): boolean {
  const surface = target.closest('[role="dialog"], [role="alertdialog"], [role="menu"], [role="listbox"]');
  return surface !== null && !surface.contains(root);
}

function isFocusVisible(element: Element): boolean {
  try {
    return element.matches(":focus-visible");
  } catch {
    return true;
  }
}

function readStoredAudio(): StoredAudio {
  try {
    return parseStoredAudio(window.localStorage.getItem(audioStorageKey));
  } catch {
    return parseStoredAudio(null);
  }
}

function writeStoredAudio(audio: StoredAudio) {
  try {
    window.localStorage.setItem(audioStorageKey, JSON.stringify(audio));
  } catch {
    // Storage blocked (private mode, quota): the choice lasts for this video only.
  }
}

function rateValue(rate: PlaybackRate): string {
  return `${formatNumber(rate)}×`;
}

function rateLabel(rate: PlaybackRate): string {
  return rate === 1 ? t("viewer.video.speedNormal") : rateValue(rate);
}

type SpeedMenuProps = {
  maxHeight: number;
  onOpenChange: (open: boolean) => void;
  onSelect: (rate: PlaybackRate) => void;
  open: boolean;
  rate: PlaybackRate;
};

/** Rendered inside the player (not portalled) so it keeps working in full screen. */
function SpeedMenu({ maxHeight, onOpenChange, onSelect, open, rate }: SpeedMenuProps) {
  const menuId = useId();
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  const close = useCallback(() => {
    onOpenChange(false);
    triggerRef.current?.focus();
  }, [onOpenChange]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const items = menuItems(menuRef.current);
    (items.find((item) => item.getAttribute("aria-checked") === "true") ?? items[0])?.focus();

    function onPointerDown(event: PointerEvent) {
      const target = event.target as Node;
      if (!menuRef.current?.contains(target) && !triggerRef.current?.contains(target)) {
        onOpenChange(false);
      }
    }
    document.addEventListener("pointerdown", onPointerDown);
    return () => document.removeEventListener("pointerdown", onPointerDown);
  }, [onOpenChange, open]);

  function onMenuKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    const items = menuItems(menuRef.current);
    const index = items.indexOf(document.activeElement as HTMLButtonElement);
    const targets: Record<string, number> = {
      ArrowDown: (index + 1) % items.length,
      ArrowUp: (index - 1 + items.length) % items.length,
      End: items.length - 1,
      Home: 0,
    };
    if (event.key in targets && items.length > 0) {
      event.preventDefault();
      items[targets[event.key]]?.focus();
    } else if (event.key === "Escape") {
      // Closes only the menu, not the lightbox listening on the document.
      event.preventDefault();
      event.stopPropagation();
      close();
    } else if (event.key === "Tab") {
      event.preventDefault();
      close();
    }
  }

  return (
    <div className="relative">
      <Tooltip align="end" label={t("viewer.video.speed")}>
        <button
          aria-controls={open ? menuId : undefined}
          aria-expanded={open}
          aria-haspopup="menu"
          className="focus-ring inline-flex h-8 min-w-11 items-center justify-center rounded-sm border border-white/10 bg-black/35 px-2 text-xs font-semibold tabular-nums text-white backdrop-blur-md transition-colors duration-150 hover:bg-white/15 aria-expanded:bg-white/20"
          onClick={() => onOpenChange(!open)}
          ref={triggerRef}
          type="button"
        >
          <span className="sr-only">{t("viewer.video.speed")} </span>
          {rateValue(rate)}
        </button>
      </Tooltip>
      {open ? (
        <div
          aria-label={t("viewer.video.speed")}
          className="absolute bottom-full right-0 z-30 mb-2 min-w-36 origin-bottom-right animate-pop-in overflow-y-auto rounded-lg border border-white/10 bg-black/80 p-1 text-white shadow-lg backdrop-blur-md"
          id={menuId}
          onKeyDown={onMenuKeyDown}
          ref={menuRef}
          role="menu"
          style={{ maxHeight }}
        >
          {playbackRates.map((option) => (
            <button
              aria-checked={option === rate}
              className="flex h-8 w-full items-center gap-2 rounded-sm px-2.5 text-left text-sm outline-none transition-colors duration-100 hover:bg-white/15 focus-visible:bg-white/15"
              key={option}
              onClick={() => {
                onSelect(option);
                close();
              }}
              role="menuitemradio"
              tabIndex={-1}
              type="button"
            >
              <Check aria-hidden="true" className={cx("size-4 shrink-0", option !== rate && "invisible")} />
              <span className="tabular-nums">{rateLabel(option)}</span>
            </button>
          ))}
        </div>
      ) : null}
    </div>
  );
}

function menuItems(menu: HTMLElement | null): HTMLButtonElement[] {
  return Array.from(menu?.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]') ?? []);
}
