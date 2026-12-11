/** Pure helpers for the lightbox video player (`VideoPlayer.tsx`): clocks, buffered ranges, speeds, shortcuts. */

export const playbackRates = [0.5, 1, 1.25, 1.5, 2] as const;
export type PlaybackRate = (typeof playbackRates)[number];

/** J / L jump this many seconds. */
export const seekStepSeconds = 5;
/** Controls fade out after this long without pointer movement while playing. */
export const controlsHideDelayMs = 2500;
/** Loading feedback waits this long so a brief stall does not flash a spinner. */
export const bufferingDelayMs = 300;
/** `HTMLMediaElement.HAVE_FUTURE_DATA`: enough data to play forward from the current position. */
export const haveFutureData = 3;

export const audioStorageKey = "bento.viewer.video";

/** Structural subset of `TimeRanges`, so tests can pass plain objects. */
export type TimeRangesLike = { readonly length: number; start(index: number): number; end(index: number): number };

/** A buffered span in seconds. */
export type BufferedSegment = { end: number; start: number };

export function clamp(value: number, min: number, max: number): number {
  if (Number.isNaN(value)) {
    return min;
  }
  return Math.min(Math.max(value, min), max);
}

/** `m:ss` under an hour, `h:mm:ss` from an hour on. Unknown or negative values read `0:00`. */
export function formatClock(seconds: number | null | undefined): string {
  const total = seconds !== null && seconds !== undefined && Number.isFinite(seconds) ? Math.floor(seconds) : 0;
  const safe = Math.max(0, total);
  const hours = Math.floor(safe / 3600);
  const minutes = Math.floor((safe % 3600) / 60);
  const rest = String(safe % 60).padStart(2, "0");
  return hours > 0 ? `${hours}:${String(minutes).padStart(2, "0")}:${rest}` : `${minutes}:${rest}`;
}

/** The media duration once metadata arrived, else the catalogue's `durationMs`, else 0 (unknown). */
export function resolveDuration(mediaDuration: number | null | undefined, fallbackMs?: number | null): number {
  if (mediaDuration !== null && mediaDuration !== undefined && Number.isFinite(mediaDuration) && mediaDuration > 0) {
    return mediaDuration;
  }
  return fallbackMs && Number.isFinite(fallbackMs) && fallbackMs > 0 ? fallbackMs / 1000 : 0;
}

export function toSegments(ranges: TimeRangesLike | null | undefined): BufferedSegment[] {
  if (!ranges) {
    return [];
  }
  const segments: BufferedSegment[] = [];
  for (let index = 0; index < ranges.length; index += 1) {
    const start = ranges.start(index);
    const end = ranges.end(index);
    if (end > start) {
      segments.push({ end, start });
    }
  }
  return segments;
}

/** Small slack so a playhead sitting on a range edge still counts as inside it. */
const edgeToleranceSeconds = 0.25;

/** End of the buffered span that holds `time`, or `time` itself when nothing ahead is buffered. */
export function bufferedEndAt(segments: readonly BufferedSegment[], time: number): number {
  for (const segment of segments) {
    if (segment.start - edgeToleranceSeconds <= time && time <= segment.end + edgeToleranceSeconds) {
      return Math.max(time, segment.end);
    }
  }
  return time;
}

/** Share (0–1) of the video loaded up to the end of the span holding `time`. 0 while the duration is unknown. */
export function bufferedFraction(segments: readonly BufferedSegment[], time: number, duration: number): number {
  if (!(duration > 0)) {
    return 0;
  }
  return clamp(bufferedEndAt(segments, time) / duration, 0, 1);
}

/** Buffered spans as 0–1 fractions of the duration, for drawing on the seek track. */
export function segmentFractions(segments: readonly BufferedSegment[], duration: number): BufferedSegment[] {
  if (!(duration > 0)) {
    return [];
  }
  return segments
    .map((segment) => ({ end: clamp(segment.end / duration, 0, 1), start: clamp(segment.start / duration, 0, 1) }))
    .filter((segment) => segment.end > segment.start);
}

export type PlayerAction = "back" | "forward" | "fullscreen" | "mute" | "toggle";

/** Space or K play/pause, M mute, F full screen, J/L back/forward. Arrows and Escape belong to the host. */
export function shortcutAction(key: string): PlayerAction | null {
  switch (key.length === 1 ? key.toLowerCase() : key) {
    case " ":
    case "k":
      return "toggle";
    case "m":
      return "mute";
    case "f":
      return "fullscreen";
    case "j":
      return "back";
    case "l":
      return "forward";
    default:
      return null;
  }
}

export type StoredAudio = { muted: boolean; volume: number };

export const defaultAudio: StoredAudio = { muted: false, volume: 1 };

/** Reads the persisted volume/mute; anything malformed falls back to the defaults. */
export function parseStoredAudio(raw: string | null | undefined): StoredAudio {
  if (!raw) {
    return defaultAudio;
  }
  try {
    const value: unknown = JSON.parse(raw);
    if (!value || typeof value !== "object") {
      return defaultAudio;
    }
    const { muted, volume } = value as Record<string, unknown>;
    return {
      muted: typeof muted === "boolean" ? muted : defaultAudio.muted,
      volume: typeof volume === "number" && Number.isFinite(volume) ? clamp(volume, 0, 1) : defaultAudio.volume,
    };
  } catch {
    return defaultAudio;
  }
}
