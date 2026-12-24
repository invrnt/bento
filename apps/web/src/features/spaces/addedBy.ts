import type { SpacePerson } from "../../api/spaces";
import type { MessageKey } from "../../i18n/dictionary";
import { formatDate, formatMessage } from "../../lib/format";

/** "Añadido por Carlos · 3 dic", or null in Mi espacio and while the person's name is not known. */
export function addedByText(
  person: SpacePerson | null | undefined,
  addedAt?: string | null,
  now: Date = new Date(),
): string | null {
  return authorText(person, addedAt, now, { dated: "spaces.addedBy.dated", name: "spaces.addedBy" });
}

/** "Carlos · 3 dic", beside a label that already says "Añadido por". */
export function authorText(
  person: SpacePerson | null | undefined,
  addedAt?: string | null,
  now: Date = new Date(),
  keys: { dated: MessageKey; name: MessageKey } = { dated: "spaces.addedBy.value", name: "spaces.addedBy.name" },
): string | null {
  const name = person?.name?.trim();
  if (!name) return null;
  const date = addedAt ? new Date(addedAt) : null;
  if (!date || Number.isNaN(date.getTime())) return formatMessage(keys.name, { name });
  const sameYear = date.getFullYear() === now.getFullYear();
  return formatMessage(keys.dated, {
    date: formatDate(addedAt, { day: "numeric", month: "short", ...(sameYear ? {} : { year: "numeric" }) }),
    name,
  });
}
