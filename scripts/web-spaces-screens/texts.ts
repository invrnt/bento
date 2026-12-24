/** The texts of the web UI by key, so the script looks for what the person reads and follows every change of copy. */

import type { MessageKey } from "../../apps/web/src/i18n/dictionary";

export type Locale = "es" | "en";
type Params = Record<string, string | number>;

// The dictionary picks its locale when it loads and asks the browser for it.
const scope = globalThis as { window?: unknown };
scope.window = { localStorage: { getItem: () => "es" } };
const { es, en } = await import("../../apps/web/src/i18n/dictionary");
delete scope.window;

const texts: Record<Locale, Record<MessageKey, string>> = { en, es };

export function text(locale: Locale, key: MessageKey, params: Params = {}): string {
  return texts[locale][key].replace(/\{(\w+)\}/g, (whole, name: string) => String(params[name] ?? whole));
}

/** Matches the text of `key` whatever its parameters are. */
export function pattern(locale: Locale, key: MessageKey, params: Params = {}): RegExp {
  const escaped = text(locale, key, params).replace(/[.*+?^$()[\]\\|]/g, "\\$&");
  return new RegExp(escaped.replace(/\{\w+\}/g, ".+"));
}

export type { MessageKey };
