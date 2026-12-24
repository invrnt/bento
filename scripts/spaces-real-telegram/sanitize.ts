/** Nothing that names a person, opens a door or identifies a channel leaves this script: every line goes through here. */

/** Names of errors and settings look like long tokens but say nothing about anybody. */
const PLAIN_NAME = /^(?:[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+|[a-z][a-z0-9]*(?:[_-][a-z]+)+)$/;

/** Public names of the Telegram API that no rule tells from a token: listed one by one, so the mask stays strict. */
const PUBLIC_NAMES = new Set(["UpdatePendingJoinRequests"]);

const learned = new Set<string>();

/** Texts of this run that must never be shown: names, user ids, links, codes, passwords. */
export function learn(...values: unknown[]): void {
  for (const value of values) {
    const text = value === null || value === undefined ? "" : String(value).trim();
    if (text.length >= 3) learned.add(text);
  }
}

export function forgetLearned(): void {
  learned.clear();
}

const escaped = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

export function sanitize(text: string): string {
  let clean = text;
  for (const value of [...learned].sort((a, b) => b.length - a.length)) {
    clean = clean.replace(new RegExp(`(?<![\\p{L}\\p{N}])${escaped(value)}(?![\\p{L}\\p{N}])`, "gu"), "<private>");
  }
  return clean
    .replace(/\b(?:bento|tg):\/*\S+/gi, "<link>")
    .replace(/\b(?:https?:\/\/)?(?:t\.me|telegram\.me)\/\S+/gi, "<link>")
    .replace(/\S*#v=1&d=\S*/g, "<link>")
    .replace(/\b(?:spc|inv|join|asset|dev|vlt|xfer|pair|req|job|folder|album|blob)_[A-Za-z0-9_-]{6,}/g, "<id>")
    .replace(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f-]{18,}/gi, "<id>")
    .replace(/[A-Za-z0-9_=-]{24,}/g, (token) =>
      PLAIN_NAME.test(token) || PUBLIC_NAMES.has(token) ? token : "<secret>",
    )
    .replace(/(?<![\w/])@[A-Za-z]\w{3,}/g, "<user>")
    .replace(/(?<![\w.])[+-]?\d(?:[ ()]?\d){6,}(?![\w.])/g, "<number>")
    .replace(/(?:\p{Extended_Pictographic}|\u200d|\ufe0f)+/gu, "<emoji>");
}

/** The name of a Telegram or Bento error, or `other`: its details may say more than that. */
export function errorName(value: unknown): string {
  const text = String(value ?? "");
  return /^[A-Za-z][A-Za-z0-9_]{1,60}$/.test(text) && !/\d{5}/.test(text) && !learned.has(text) ? text : "other";
}

export function say(text: string): void {
  console.log(sanitize(text));
}

/** For paths on this computer, which the person needs whole. Never for anything else. */
export function sayPath(label: string, path: string): void {
  console.log(`${sanitize(label)} ${path}`);
}
