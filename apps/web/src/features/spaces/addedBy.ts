import type { SpacePerson } from "../../api/spaces";
import { formatDate, formatMessage } from "../../lib/format";

/** "Añadido por Carlos · 3 dic", or null in Mi espacio and while the person's name is not known. */
export function addedByText(
  person: SpacePerson | null | undefined,
  addedAt?: string | null,
  now: Date = new Date(),
): string | null {
  const name = person?.name?.trim();
  if (!name) return null;
  const date = addedAt ? new Date(addedAt) : null;
  if (!date || Number.isNaN(date.getTime())) return formatMessage("spaces.addedBy", { name });
  const sameYear = date.getFullYear() === now.getFullYear();
  return formatMessage("spaces.addedBy.dated", {
    date: formatDate(addedAt, { day: "numeric", month: "short", ...(sameYear ? {} : { year: "numeric" }) }),
    name,
  });
}
