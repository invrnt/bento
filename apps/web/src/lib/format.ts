import type { MessageKey } from "../i18n/dictionary";
import { t } from "../i18n/dictionary";

export type MessageParams = Record<string, number | string>;

/** BCP 47 tag of the active dictionary (`es` or `en`). */
export function appLocale(): string {
  return t("app.locale");
}

/** Replaces `{name}` placeholders; unknown placeholders are left untouched. */
export function interpolate(template: string, params: MessageParams = {}): string {
  return template.replace(/\{(\w+)\}/g, (match, name: string) =>
    Object.hasOwn(params, name) ? String(params[name]) : match,
  );
}

export function formatMessage(key: MessageKey, params: MessageParams = {}): string {
  return interpolate(t(key), params);
}

/** Picks the `one`/`other` message with the active locale's plural rules; `{count}` is filled in. */
export function formatPlural(
  count: number,
  keys: { one: MessageKey; other: MessageKey },
  params: MessageParams = {},
): string {
  const rule = new Intl.PluralRules(appLocale()).select(count);
  return formatMessage(rule === "one" ? keys.one : keys.other, { count: formatNumber(count), ...params });
}

/** Text to compare or search by: no accents, no upper case. */
export function foldText(value: string): string {
  return value.normalize("NFD").replace(/\p{M}/gu, "").toLocaleLowerCase();
}

export function formatNumber(value: number): string {
  return new Intl.NumberFormat(appLocale()).format(value);
}

/** A count grouped from the thousands on (`8.412`; Spanish `Intl` leaves four digits ungrouped). */
export function formatCount(value: number): string {
  // `"always"` is ES2023 `Intl`; the app's TypeScript lib (ES2022) still types `useGrouping` as a boolean.
  const options = { useGrouping: "always" } as unknown as Intl.NumberFormatOptions;
  return new Intl.NumberFormat(appLocale(), options).format(value);
}

const byteUnits = ["B", "KB", "MB", "GB", "TB", "PB"] as const;

/** Human file size with local decimals: `1,5 KB`, `48,8 GB`, `512 MB`. Empty for unknown sizes. */
export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes)) {
    return "";
  }

  const value = Math.max(0, bytes);
  let exponent = value < 1024 ? 0 : Math.min(Math.floor(Math.log(value) / Math.log(1024)), byteUnits.length - 1);
  let scaled = value / 1024 ** exponent;

  if (scaled >= 1023.95 && exponent < byteUnits.length - 1) {
    exponent += 1;
    scaled /= 1024;
  }

  const maximumFractionDigits = exponent === 0 || scaled >= 100 ? 0 : 1;
  return `${new Intl.NumberFormat(appLocale(), { maximumFractionDigits }).format(scaled)} ${byteUnits[exponent]}`;
}

/** Rounded-up remaining time: `3 min`, `1 h 20 min`. `null` when unknown. */
export function formatDuration(seconds: number | null | undefined): string | null {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds) || seconds < 0) {
    return null;
  }

  const minutes = Math.max(1, Math.ceil(seconds / 60));
  if (minutes < 60) {
    return formatUnit(minutes, "minute");
  }

  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return rest ? `${formatUnit(hours, "hour")} ${formatUnit(rest, "minute")}` : formatUnit(hours, "hour");
}

function formatUnit(value: number, unit: "hour" | "minute"): string {
  return new Intl.NumberFormat(appLocale(), { style: "unit", unit, unitDisplay: "short" }).format(value);
}

/** Calendar date such as `1 de noviembre` (adds the year when it is not the current one). */
export function formatDay(value: string | null | undefined, now: Date = new Date()): string {
  const date = value ? new Date(value) : null;

  if (!date || Number.isNaN(date.getTime())) {
    return "—";
  }

  return new Intl.DateTimeFormat(appLocale(), {
    day: "numeric",
    month: "long",
    ...(date.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }),
  }).format(date);
}

/**
 * Locale date (`7 dic 2026` by default); pass `options` for other styles such as date and time.
 * Returns `fallback` for missing or unparsable values.
 */
export function formatDate(
  value: string | null | undefined,
  options: Intl.DateTimeFormatOptions = { dateStyle: "medium" },
  fallback = "—",
): string {
  const date = value ? new Date(value) : null;

  if (!date || Number.isNaN(date.getTime())) {
    return fallback;
  }

  return new Intl.DateTimeFormat(appLocale(), options).format(date);
}

/** Percentage from a 0–100 value with the locale's sign and spacing: `45,5 %` (es), `45.5%` (en). */
export function formatPercent(value: number, maximumFractionDigits = 1): string {
  return new Intl.NumberFormat(appLocale(), { style: "percent", maximumFractionDigits }).format(
    Number.isFinite(value) ? value / 100 : 0,
  );
}

const englishMonths = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/**
 * The engine writes a search result's date as an English `Dec 2026`; this shows it in the app's language
 * (`dic 2026`). Any other subtitle is returned unchanged.
 */
export function localizeMonthSubtitle(subtitle: string | null | undefined): string | null | undefined {
  const match = subtitle?.match(/^([A-Z][a-z]{2}) (\d{4})$/);
  const month = match ? englishMonths.indexOf(match[1]) : -1;

  if (!match || month < 0) {
    return subtitle;
  }

  return new Intl.DateTimeFormat(appLocale(), { month: "short", year: "numeric" }).format(
    new Date(Number(match[2]), month, 15),
  );
}
