import type { MessageKey } from "../../../i18n/dictionary";
import { appLocale } from "../../../lib/format";

/** Capture fields of an asset (`api/photos.ts` `Asset`), all optional so timeline items work too. */
export type CaptureFields = {
  created_at?: string | null;
  date_estimated?: boolean | null;
  taken_at?: string | null;
  taken_local?: string | null;
  taken_offset_min?: number | null;
  taken_source?: string | null;
};

export type WallTime = {
  day: number;
  hour: number;
  minute: number;
  month: number;
  second: number;
  year: number;
};

export type TimeUnit = "hours" | "days";
export type ShiftDirection = "earlier" | "later";

const wallTimePattern = /^(\d{4})-(\d{2})-(\d{2})(?:[T ](\d{2}):(\d{2})(?::(\d{2}))?)?/;

/** Parses the naive local wall time (`YYYY-MM-DDTHH:MM:SS.ffffff`, the timeline sort key). */
export function parseTakenLocal(value: string | null | undefined): WallTime | null {
  const match = value ? wallTimePattern.exec(value) : null;
  if (!match) {
    return null;
  }

  const wall: WallTime = {
    day: Number(match[3]),
    hour: Number(match[4] ?? 0),
    minute: Number(match[5] ?? 0),
    month: Number(match[2]),
    second: Number(match[6] ?? 0),
    year: Number(match[1]),
  };
  return isValidWallTime(wall) ? wall : null;
}

/** `GMT-5`, `GMT+5:30`, `GMT` for UTC; `null` when the zone is unknown. */
export function formatUtcOffset(offsetMin: number | null | undefined): string | null {
  if (offsetMin === null || offsetMin === undefined || !Number.isFinite(offsetMin)) {
    return null;
  }

  const rounded = Math.round(offsetMin);
  if (rounded === 0) {
    return "GMT";
  }

  const absolute = Math.abs(rounded);
  const hours = Math.floor(absolute / 60);
  const minutes = absolute % 60;
  return `GMT${rounded < 0 ? "-" : "+"}${hours}${minutes ? `:${pad(minutes)}` : ""}`;
}

/** `12 mar 2024, 21:30` — the wall time as lived, never converted to the viewer's zone. */
export function formatWallTime(wall: WallTime, locale: string = appLocale()): string {
  const instant = new Date(Date.UTC(wall.year, wall.month - 1, wall.day, wall.hour, wall.minute, wall.second));
  instant.setUTCFullYear(wall.year);
  const day = new Intl.DateTimeFormat(locale, {
    day: "numeric",
    month: "short",
    timeZone: "UTC",
    year: "numeric",
  }).format(instant);
  const time = new Intl.DateTimeFormat(locale, {
    hour: "2-digit",
    hourCycle: "h23",
    minute: "2-digit",
    timeZone: "UTC",
  }).format(instant);
  return `${day}, ${time}`;
}

/**
 * The capture moment for the info panel: `12 mar 2024, 21:30 · GMT-5`. Uses `taken_local` + its
 * offset; without them falls back to `taken_at`/`created_at` in the viewer's zone. `null` if nothing parses.
 */
export function formatCaptureDate(fields: CaptureFields, locale: string = appLocale()): string | null {
  const wall = parseTakenLocal(fields.taken_local);
  if (wall) {
    const zone = formatUtcOffset(fields.taken_offset_min);
    const text = formatWallTime(wall, locale);
    return zone ? `${text} · ${zone}` : text;
  }

  const instant = parseInstant(fields.taken_at ?? fields.created_at);
  if (!instant) {
    return null;
  }

  const zone = formatUtcOffset(-instant.getTimezoneOffset());
  return `${formatWallTime(localWallTime(instant), locale)} · ${zone}`;
}

const estimatedSourceKeys: Record<string, MessageKey> = {
  file_mtime: "viewer.info.source.fileMtime",
  filename: "viewer.info.source.filename",
  upload: "viewer.info.source.upload",
};

/** True when the date was guessed (file name, file date, upload time) rather than read from the capture. */
export function isEstimatedCapture(fields: Pick<CaptureFields, "date_estimated" | "taken_source">): boolean {
  return Boolean(fields.date_estimated) || (fields.taken_source != null && fields.taken_source in estimatedSourceKeys);
}

/** Dictionary key naming where an estimated date came from ("el nombre del archivo"…). */
export function estimatedSourceKey(source: string | null | undefined): MessageKey {
  return (source != null ? estimatedSourceKeys[source] : undefined) ?? "viewer.info.source.unknown";
}

export type DateTimeInputs = { date: string; offsetMin: number; time: string };

/** Initial values for the date/time/zone fields of `EditDateDialog`. */
export function toDateTimeInputs(fields: CaptureFields, now: Date = new Date()): DateTimeInputs {
  const wall = parseTakenLocal(fields.taken_local);
  if (wall) {
    return {
      date: wallDate(wall),
      offsetMin: fields.taken_offset_min ?? -localOffsetAt(wall),
      time: `${pad(wall.hour)}:${pad(wall.minute)}`,
    };
  }

  const instant = parseInstant(fields.taken_at ?? fields.created_at) ?? now;
  const local = localWallTime(instant);
  return {
    date: wallDate(local),
    offsetMin: -instant.getTimezoneOffset(),
    time: `${pad(local.hour)}:${pad(local.minute)}`,
  };
}

/** `YYYY-MM-DD` + `HH:MM` → `YYYY-MM-DDTHH:MM:00` for `PATCH /photos/{id}/date`; `null` when invalid. */
export function composeTakenLocal(date: string, time: string): string | null {
  const dateMatch = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date.trim());
  const timeMatch = /^(\d{2}):(\d{2})(?::\d{2})?$/.exec(time.trim());
  if (!dateMatch || !timeMatch) {
    return null;
  }

  const wall: WallTime = {
    day: Number(dateMatch[3]),
    hour: Number(timeMatch[1]),
    minute: Number(timeMatch[2]),
    month: Number(dateMatch[2]),
    second: 0,
    year: Number(dateMatch[1]),
  };
  return isValidWallTime(wall) ? `${wallDate(wall)}T${pad(wall.hour)}:${pad(wall.minute)}:00` : null;
}

/** Every UTC offset in 15-minute steps, GMT-12 … GMT+14 (the range the backend accepts). */
export function utcOffsetOptions(): number[] {
  const options: number[] = [];
  for (let offset = -720; offset <= 840; offset += 15) {
    options.push(offset);
  }
  return options;
}

/** Signed `delta_minutes` for the bulk `shift_date` action. */
export function shiftDeltaMinutes(amount: number, unit: TimeUnit, direction: ShiftDirection): number {
  const magnitude = Math.round(Math.abs(amount) * (unit === "days" ? 1440 : 60));
  return direction === "earlier" ? -magnitude : magnitude;
}

function isValidWallTime(wall: WallTime): boolean {
  if (wall.month < 1 || wall.month > 12 || wall.day < 1 || wall.hour > 23 || wall.minute > 59 || wall.second > 59) {
    return false;
  }
  const check = new Date(Date.UTC(2000, wall.month - 1, wall.day));
  check.setUTCFullYear(wall.year);
  return check.getUTCMonth() === wall.month - 1 && check.getUTCDate() === wall.day;
}

function parseInstant(value: string | null | undefined): Date | null {
  if (!value) {
    return null;
  }
  const instant = new Date(value);
  return Number.isNaN(instant.getTime()) ? null : instant;
}

function localWallTime(instant: Date): WallTime {
  return {
    day: instant.getDate(),
    hour: instant.getHours(),
    minute: instant.getMinutes(),
    month: instant.getMonth() + 1,
    second: instant.getSeconds(),
    year: instant.getFullYear(),
  };
}

/** The viewer's `getTimezoneOffset()` at that wall time (DST-aware). */
function localOffsetAt(wall: WallTime): number {
  return new Date(wall.year, wall.month - 1, wall.day, wall.hour, wall.minute).getTimezoneOffset();
}

function wallDate(wall: WallTime): string {
  return `${String(wall.year).padStart(4, "0")}-${pad(wall.month)}-${pad(wall.day)}`;
}

function pad(value: number): string {
  return String(value).padStart(2, "0");
}
