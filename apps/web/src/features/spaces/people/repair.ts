import type { Space } from "../../../api/spaces";
import { t } from "../../../i18n/dictionary";
import { formatMessage } from "../../../lib/format";

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null;

/**
 * What "Reparar acceso" would do while a key is missing, from the `details.repair` of `space_keys_missing`: who would
 * be removed, or that nobody would, and whether something may be lost. Without those details, only what always holds.
 */
export function repairForecast(space: Pick<Space, "error">, name: string): { content: string | null; who: string } {
  const repair = space.error?.details.repair;
  const known = isRecord(repair) ? repair : null;
  const content = known?.may_lose_content === false ? null : t("people.repair.lost.content");
  const removes = known?.removes;
  if (removes === null) return { content, who: formatMessage("people.repair.lost.nobody", { space: name }) };
  const person = isRecord(removes) && typeof removes.name === "string" ? removes.name.trim() : "";
  return {
    content,
    who: person
      ? formatMessage("people.repair.lost.removes", { name: person, space: name })
      : t("people.repair.lost.someone"),
  };
}
