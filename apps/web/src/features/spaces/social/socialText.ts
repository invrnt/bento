import type { SpaceSocial } from "../../../api/spaceSocial";
import { t } from "../../../i18n/dictionary";
import { appLocale, formatDate, formatMessage, formatPlural } from "../../../lib/format";
import type { SocialPeople } from "./useAssetSocial";

const namedAtMost = 3;

/** "Tú, Ana y Beto", "Ana, Beto, Carlos y 2 más", "A nadie le gusta todavía". */
export function likesLine(social: SpaceSocial, people: SocialPeople): string {
  const others = social.likes.user_ids.filter((id) => id !== social.me_user_id);
  const names = [
    ...(social.likes.liked_by_me ? [t("social.you")] : []),
    ...others.map((id) => people[id] ?? t("social.someone")),
  ];
  if (names.length === 0) return t("social.likes.none");
  const shown = names.slice(0, namedAtMost);
  const rest = names.length - shown.length;
  if (rest > 0) return formatMessage("social.likes.more", { count: rest, names: shown.join(", ") });
  return new Intl.ListFormat(appLocale(), { style: "long", type: "conjunction" }).format(shown);
}

/** Who may not see likes and comments yet, or null when everyone does. */
export function notReadingLine(social: SpaceSocial, people: SocialPeople): string | null {
  const ids = social.not_reading_user_ids;
  if (ids.length === 0) return null;
  const names = new Intl.ListFormat(appLocale(), { style: "long", type: "conjunction" }).format(
    ids.map((id) => people[id] ?? t("social.someone")),
  );
  return formatPlural(ids.length, { one: "social.notReading.one", other: "social.notReading.other" }, { names });
}

/** "14:05" today, "3 dic, 14:05" this year, with the year before that. */
export function commentTime(value: string | null | undefined, now: Date = new Date()): string | null {
  if (!value) return null;
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return null;
  const today = date.toDateString() === now.toDateString();
  const sameYear = date.getFullYear() === now.getFullYear();
  return formatDate(
    value,
    today
      ? { hour: "numeric", minute: "2-digit" }
      : {
          day: "numeric",
          hour: "numeric",
          minute: "2-digit",
          month: "short",
          ...(sameYear ? {} : { year: "numeric" }),
        },
  );
}

/** What the list shows: a comment its author deleted is gone; one the organizer deleted leaves a line saying so. */
export function visibleComments(social: SpaceSocial) {
  return social.comments.filter((comment) => !comment.deleted || comment.deleted_by_user_id !== comment.author_user_id);
}
