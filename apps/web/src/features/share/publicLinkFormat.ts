import { formatDate, formatMessage } from "../../lib/format";

const HOUR = 3_600_000;

/** "Caduca en 7 días · 8 ene 2027, 23:20": how long is left, then the exact moment. */
export function formatLinkExpiry(expiresAt: string, now: number = Date.now()): string {
  const left = new Date(expiresAt).getTime() - now;
  const hours = Math.ceil(left / HOUR);
  let relative: string;
  if (left < HOUR) {
    relative = formatMessage("publicLink.expiresIn.soon");
  } else if (hours < 48) {
    relative = formatMessage("publicLink.expiresIn.hours", { count: hours });
  } else {
    relative = formatMessage("publicLink.expiresIn.days", { count: Math.round(hours / 24) });
  }
  return `${relative} · ${formatDate(expiresAt, { dateStyle: "medium", timeStyle: "short" })}`;
}
