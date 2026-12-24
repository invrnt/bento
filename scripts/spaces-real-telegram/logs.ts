/** What the engine's own log says about Telegram. Only names of errors and requests and seconds are kept. */

import { errorName } from "./sanitize";
import type { Observation } from "./state";

const notes: [RegExp, string][] = [
  [/An approved account does not show in a channel yet/, "promoted_later"],
  [/The ban of someone who may come back was not lifted now/, "ban_not_lifted"],
  [/The link of an approved invitation is revoked/, "approved_link_revoked"],
  [/there is no one to ban/, "nobody_to_ban"],
  [/Learned the access hash of a shared space channel again/, "access_hash_learned_again"],
  [/Telegram log out did not reach Telegram/, "log_out_not_confirmed"],
];

const errors: RegExp[] = [
  /Vault channel (\w+) step skipped: (\w+)/,
  /()Header housekeeping skipped: (\w+)/,
  /()Shared space work on \S+ will be tried again: (\w+)/,
  /()Sync cycle failed: (\w+)/,
  /()Could not admit an approved account yet \((\w+)\)/,
  /()Could not close a cancelled invitation yet \((\w+)\)/,
  /()An invitation could not move on \((\w+)\)/,
  /()A join could not move on(?: yet)? \((\w+)\)/,
  /()Removing a member from Telegram will be tried again \((\w+)\)/,
];

type Found = Pick<Observation, "kind" | "name" | "seconds">;

export function readLogLine(line: string): Found | null {
  const flood =
    /Telegram asked to wait (\d+)s \(([\w.]+)\)/.exec(line) ??
    /Telegram asked to wait (\d+)s after (.+?)\s*$/.exec(line);
  if (flood) return { kind: "flood", name: errorName(flood[2]), seconds: Number(flood[1]) };
  const loop = /Telegram asked the sync loop to wait (\d+) s/.exec(line);
  // The same wait was told before by the request that met it.
  if (loop) return null;
  for (const [pattern, name] of notes) if (pattern.test(line)) return { kind: "note", name };
  for (const pattern of errors) {
    const match = pattern.exec(line);
    if (match) return { kind: "error", name: [match[1], errorName(match[2])].filter(Boolean).join(":") };
  }
  return null;
}
