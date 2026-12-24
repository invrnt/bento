import path from "node:path";
import { fileURLToPath } from "node:url";
import type { DeepLink } from "../shared/contracts";

export const DEEP_LINK_SCHEME = "bento";
export const PAIRING_CODE = /^[0-9A-HJKMNP-TV-Z]{4}-[0-9A-HJKMNP-TV-Z]{4}-[0-9A-HJKMNP-TV-Z]{4}$/u;
const MAX_JOIN_LINK_LENGTH = 256;
/** The engine's own limit for an invitation (`InviteLink::parse`). */
const MAX_INVITE_LINK_LENGTH = 8 * 1024;
/** Unpadded base64url, as the engine writes it. */
const INVITE_DATA = /^[A-Za-z0-9_-]+$/u;
const MAX_ARGUMENTS = 10_000;
const MAX_ARGUMENT_LENGTH = 32_768;

/**
 * Accepts only `bento://join?v=1&c=<code>` and `bento://invite?v=1&d=<base64url>`; everything else is rejected
 * without echoing it. What an invitation carries is checked by the engine.
 */
export function parseDeepLink(value: unknown): DeepLink | null {
  if (typeof value !== "string" || value.length === 0 || value.length > MAX_INVITE_LINK_LENGTH) return null;
  // biome-ignore lint/suspicious/noControlCharactersInRegex: rejects control characters on purpose
  if (/[\u0000- \u007f-\u009f]/u.test(value)) return null;
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    return null;
  }
  if (url.protocol !== `${DEEP_LINK_SCHEME}:`) return null;
  if (url.username || url.password || url.port || url.hash) return null;
  if (url.pathname !== "" && url.pathname !== "/") return null;
  if (url.hostname === "join") {
    if (value.length > MAX_JOIN_LINK_LENGTH) return null;
    const code = versionedParameter(url, "c")?.toUpperCase() ?? "";
    return PAIRING_CODE.test(code) ? { kind: "join", code } : null;
  }
  if (url.hostname === "invite") {
    const data = versionedParameter(url, "d") ?? "";
    return INVITE_DATA.test(data) ? { kind: "invite", link: `${DEEP_LINK_SCHEME}://invite?v=1&d=${data}` } : null;
  }
  return null;
}

/** The value of `name` when the query is exactly `v=1` and that parameter, each once. */
function versionedParameter(url: URL, name: string): string | null {
  const keys = [...url.searchParams.keys()];
  if (keys.length !== 2 || !keys.includes("v") || !keys.includes(name)) return null;
  return url.searchParams.get("v") === "1" ? url.searchParams.get(name) : null;
}

export interface LaunchRequest {
  /** `--hidden`: start in the tray without showing the window. */
  hidden: boolean;
  /** Raw `bento:` candidates; validate with `parseDeepLink`. */
  deepLinks: string[];
  /** Absolute local paths (from argv paths or `file://` URLs); validate before use. */
  files: string[];
  /**
   * With `--backup-folder` (the file manager's "Back up with Bento" entry) the paths are folders to back up
   * instead of files to upload; still unvalidated.
   */
  backupFolders: string[];
}

/** Marks every path of this launch as a folder to back up (Explorer, Finder and Linux file manager entries). */
export const BACKUP_FOLDER_ARGUMENT = "--backup-folder";

/** Arguments supplied by the user/OS, excluding the executable and (in development) the app path. */
export function userArguments(argv: readonly string[], defaultApp: boolean): string[] {
  return argv.slice(defaultApp ? 2 : 1);
}

export function parseLaunchArguments(args: readonly unknown[]): LaunchRequest {
  const request: LaunchRequest = { hidden: false, deepLinks: [], files: [], backupFolders: [] };
  const paths: string[] = [];
  let backupFolders = false;
  for (const candidate of args.slice(0, MAX_ARGUMENTS)) {
    if (typeof candidate !== "string" || candidate.length === 0 || candidate.length > MAX_ARGUMENT_LENGTH) continue;
    if (candidate === "--hidden") {
      request.hidden = true;
      continue;
    }
    if (candidate === BACKUP_FOLDER_ARGUMENT) {
      backupFolders = true;
      continue;
    }
    if (candidate.startsWith("-")) continue;
    if (/^bento:/iu.test(candidate)) {
      request.deepLinks.push(candidate);
      continue;
    }
    if (/^file:/iu.test(candidate)) {
      try {
        const filePath = fileURLToPath(candidate);
        if (path.isAbsolute(filePath) && !filePath.includes("\0")) paths.push(filePath);
      } catch {
        // Ignore non-local or malformed file URLs.
      }
      continue;
    }
    if (path.isAbsolute(candidate) && !candidate.includes("\0")) paths.push(candidate);
  }
  if (backupFolders) request.backupFolders = paths;
  else request.files = paths;
  return request;
}

/** Second instances send their arguments as `additionalData`; argv is a fallback because Chromium may reorder it. */
export function argumentsFromAdditionalData(value: unknown): string[] | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const data = value as { bento?: unknown; args?: unknown };
  if (data.bento !== 1 || !Array.isArray(data.args) || data.args.length > MAX_ARGUMENTS) return null;
  if (!data.args.every((item) => typeof item === "string" && item.length <= MAX_ARGUMENT_LENGTH)) return null;
  return data.args as string[];
}
