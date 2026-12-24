import type { SpaceEvent } from "../../../api/spaces";
import { t } from "../../../i18n/dictionary";
import { appLocale, formatDay, formatMessage, formatPlural } from "../../../lib/format";
import { localDateString, previousDay } from "../../photos/dateGrouping";

/** The strip shows the newest thing others added that was not seen here. The engine sends them newest first. */
export function newestUnseen(events: SpaceEvent[]): SpaceEvent | null {
  return events.find((event) => event.kind === "added" && !event.seen) ?? null;
}

/** The same entry with something more in it is news again. */
export function newsKey(event: SpaceEvent): string {
  return `${event.id}|${event.count}|${event.last_at}`;
}

/** "24 fotos" only when all are photos or videos, "archivos" when none is, "elementos" otherwise. */
export function newsWhat({ count, media_count }: Pick<SpaceEvent, "count" | "media_count">): string {
  if (media_count === count)
    return formatPlural(count, { one: "spaceNews.photos.one", other: "spaceNews.photos.other" });
  if (media_count === 0) return formatPlural(count, { one: "spaceNews.files.one", other: "spaceNews.files.other" });
  return formatPlural(count, { one: "spaceNews.items.one", other: "spaceNews.items.other" });
}

export function newsMessage(event: SpaceEvent): string {
  return formatMessage("spaceNews.message", {
    name: event.user.name?.trim() || t("spaceNews.someone"),
    what: newsWhat(event),
  });
}

/** "hoy", "ayer" or the date. The engine gives the day in this device's time zone. */
export function newsDay(day: string, now: Date = new Date()): string {
  const today = localDateString(now);
  const relative = new Intl.RelativeTimeFormat(appLocale(), { numeric: "auto" });
  if (day === today) return relative.format(0, "day");
  if (day === previousDay(today)) return relative.format(-1, "day");
  return formatDay(`${day}T00:00:00`, now);
}
