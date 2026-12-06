import { t } from "../../i18n/dictionary";
import { appLocale } from "../../lib/format";
import type { DayGroup } from "./timeline/types";

type GroupLike<A> = { assets: A[]; date: string };

/**
 * Flattens timeline pages into day groups, merging adjacent groups of the same
 * local day (a day can be split across two pages, or repeated inside one).
 * Empty groups are dropped; asset ids already seen are skipped.
 */
export function mergeTimelinePages<A extends { id: string }>(
  pages: Array<{ groups: GroupLike<A>[] }>,
): Array<GroupLike<A>> {
  const merged: Array<GroupLike<A>> = [];
  const seen = new Set<string>();

  for (const page of pages) {
    for (const group of page.groups) {
      const date = group.date.slice(0, 10);
      const assets = group.assets.filter((asset) => {
        if (seen.has(asset.id)) {
          return false;
        }
        seen.add(asset.id);
        return true;
      });
      if (assets.length === 0) {
        continue;
      }
      const last = merged[merged.length - 1];
      if (last && last.date === date) {
        last.assets = [...last.assets, ...assets];
      } else {
        merged.push({ assets, date });
      }
    }
  }

  return merged;
}

export type MonthSection = { days: DayGroup[]; month: string };

/** Groups consecutive days by their `YYYY-MM` month, keeping order. */
export function groupDaysByMonth(days: DayGroup[]): MonthSection[] {
  const months: MonthSection[] = [];
  for (const day of days) {
    const month = monthOf(day.date);
    const last = months[months.length - 1];
    if (last && last.month === month) {
      last.days.push(day);
    } else {
      months.push({ days: [day], month });
    }
  }
  return months;
}

export function monthOf(date: string): string {
  return date.slice(0, 7);
}

/** `YYYY-MM-DD` of the browser's local calendar (never UTC). */
export function localDateString(now: Date = new Date()): string {
  return [now.getFullYear(), pad(now.getMonth() + 1), pad(now.getDate())].join("-");
}

/** The calendar day before `date` (`YYYY-MM-DD`), computed on the calendar, not on a zone. */
export function previousDay(date: string): string {
  const value = calendarDate(date);
  value.setUTCDate(value.getUTCDate() - 1);
  return value.toISOString().slice(0, 10);
}

/**
 * Day header label: "Hoy", "Ayer", or "sáb, 12 de mar." (year added when not
 * the current one). Wall-clock components are formatted as-is: the date is
 * built in UTC and formatted in UTC, so no zone shift can move it.
 */
export function formatDayLabel(date: string, today: string = localDateString()): string {
  const day = date.slice(0, 10);
  if (day === today) {
    return t("photos.timeline.today");
  }
  if (day === previousDay(today)) {
    return t("photos.timeline.yesterday");
  }
  const sameYear = day.slice(0, 4) === today.slice(0, 4);
  return new Intl.DateTimeFormat(appLocale(), {
    day: "numeric",
    month: "short",
    timeZone: "UTC",
    weekday: "short",
    ...(sameYear ? {} : { year: "numeric" }),
  }).format(calendarDate(day));
}

/** Full day for screen readers: "sábado, 12 de marzo de 2026". */
export function formatDayLong(date: string): string {
  return new Intl.DateTimeFormat(appLocale(), {
    day: "numeric",
    month: "long",
    timeZone: "UTC",
    weekday: "long",
    year: "numeric",
  }).format(calendarDate(date.slice(0, 10)));
}

/** "marzo de 2026" for a `YYYY-MM` month. */
export function formatMonthLabel(month: string): string {
  return new Intl.DateTimeFormat(appLocale(), { month: "long", timeZone: "UTC", year: "numeric" }).format(
    calendarDate(`${month.slice(0, 7)}-01`),
  );
}

/** "mar 2026" for the scrubber. */
export function formatMonthShort(month: string): string {
  return new Intl.DateTimeFormat(appLocale(), { month: "short", timeZone: "UTC", year: "numeric" }).format(
    calendarDate(`${month.slice(0, 7)}-01`),
  );
}

/** Local day of an asset (`taken_local`, falling back to the creation day). */
export function assetLocalDate(asset: { created_at: string; taken_local?: string | null }): string {
  return (asset.taken_local ?? asset.created_at).slice(0, 10);
}

function calendarDate(date: string): Date {
  const value = new Date(`${date}T00:00:00.000Z`);
  return Number.isNaN(value.getTime()) ? new Date(0) : value;
}

function pad(value: number): string {
  return String(value).padStart(2, "0");
}
