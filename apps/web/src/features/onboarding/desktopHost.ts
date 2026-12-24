import type {
  BentoDesktopBridge,
  DeepLink,
  DesktopPreferences,
  SavePdfResult,
} from "../../../../desktop/src/shared/contracts";
import type { DesktopPlatform } from "../../api/settingsDesktop";
import { desktopBridge } from "../../api/settingsDesktop";

/**
 * Tiny typed adapter over the Telegram-first additions to `window.bento`
 * (docs/architecture/desktop-bridge-telegram-first.md). Every member is
 * feature-detected so browser mode and older desktop builds keep working.
 * Notification navigation (`onNavigate`) is handled once by `useDesktopNavigation` in app/status.tsx.
 */

export type { DeepLink, DesktopPreferences, SavePdfResult };

/**
 * The bridge members this module wraps, all optional because older desktop builds and browser mode lack them. The
 * types come from the desktop host's contract (type-only and erased at build time: nothing from apps/desktop is
 * bundled).
 */
type TelegramFirstBridge = Partial<
  Pick<
    BentoDesktopBridge,
    "onDeepLink" | "openRepository" | "openTakeout" | "pickDirectory" | "pickFiles" | "preferences" | "savePageAsPdf"
  >
>;

const pairingCodePattern = /^[0-9A-HJKMNP-TV-Z]{4}-[0-9A-HJKMNP-TV-Z]{4}-[0-9A-HJKMNP-TV-Z]{4}$/;
const noop = () => undefined;

function bridge(): TelegramFirstBridge | null {
  return desktopBridge() as unknown as TelegramFirstBridge | null;
}

export function hasDesktopPreferences(): boolean {
  const preferences = bridge()?.preferences;
  return typeof preferences?.get === "function" && typeof preferences.set === "function";
}

export async function getDesktopPreferences(): Promise<DesktopPreferences | null> {
  if (!hasDesktopPreferences()) return null;
  try {
    return normalizePreferences(await bridge()!.preferences!.get());
  } catch {
    return null;
  }
}

/** Applies a preference change (side effects first) and resolves with the full preferences. */
export async function setDesktopPreferences(patch: Partial<DesktopPreferences>): Promise<DesktopPreferences | null> {
  if (!hasDesktopPreferences()) return null;
  return normalizePreferences(await bridge()!.preferences!.set(patch)) ?? getDesktopPreferences();
}

/** The OS refused the login item (`preferences_launch_at_login_failed`, wrapped by Electron IPC). */
export function isLaunchAtLoginError(error: unknown): boolean {
  return String(error instanceof Error ? error.message : error).includes("preferences_launch_at_login_failed");
}

export function canOpenRepository(): boolean {
  return typeof bridge()?.openRepository === "function";
}

/** Opens the project's GitHub repository in the default browser (desktop only; the host owns the URL). */
export async function openRepository(): Promise<void> {
  if (canOpenRepository()) await bridge()!.openRepository!();
}

export function canOpenTakeout(): boolean {
  return typeof bridge()?.openTakeout === "function";
}

/** Opens https://takeout.google.com in the default browser (desktop only: the app window opens no other windows). */
export async function openTakeout(): Promise<void> {
  if (canOpenTakeout()) await bridge()!.openTakeout!();
}

export function canSavePdf(): boolean {
  return typeof bridge()?.savePageAsPdf === "function";
}

/** Prints the current page (the recovery kit print view) to an A4 PDF chosen by the person. */
export async function savePageAsPdf(suggestedName?: string): Promise<SavePdfResult | null> {
  if (!canSavePdf()) return null;
  const result = await bridge()!.savePageAsPdf!(suggestedName ? { suggestedName } : undefined);
  return {
    fileName: typeof result?.fileName === "string" ? result.fileName : undefined,
    saved: Boolean(result?.saved),
  };
}

export function canPickDirectory(): boolean {
  return typeof bridge()?.pickDirectory === "function";
}

export async function pickDirectory(title?: string): Promise<string | null> {
  if (!canPickDirectory()) return null;
  const result = await bridge()!.pickDirectory!(title ? { title } : undefined);
  return !result.canceled && result.path ? result.path : null;
}

export function canPickFiles(): boolean {
  return typeof bridge()?.pickFiles === "function";
}

/** More files were picked than the desktop host hands over (`maxFiles`, the engine's limit). */
export class TooManyFilesError extends Error {
  constructor(readonly maxFiles: number) {
    super(`At most ${maxFiles} files can be picked`);
    this.name = "TooManyFilesError";
  }
}

/**
 * Picks one or more files with the native dialog; `[]` when canceled or unavailable. Throws `TooManyFilesError` when
 * the person picked more files than the host accepts.
 */
export async function pickFiles(options: {
  extensions: string[];
  filterName: string;
  title?: string;
}): Promise<string[]> {
  if (!canPickFiles()) return [];
  const result = await bridge()!.pickFiles!({
    filters: [{ extensions: options.extensions, name: options.filterName }],
    ...(options.title ? { title: options.title } : {}),
  });
  if (typeof result.maxFiles === "number") throw new TooManyFilesError(result.maxFiles);
  return !result.canceled && result.paths ? result.paths : [];
}

/**
 * Subscribes to `bento://join` and `bento://invite` links (buffered by main until the first subscriber). An invitation
 * is a secret: open it, never log or store it.
 */
export function onDeepLink(listener: (link: DeepLink) => void): () => void {
  const subscribe = bridge()?.onDeepLink;
  if (typeof subscribe !== "function") return noop;
  return subscribe((link) => {
    if (link?.kind === "invite") {
      if (typeof link.link === "string") listener({ kind: "invite", link: link.link });
      return;
    }
    if (link?.kind !== "join") return;
    const code = typeof link.code === "string" ? link.code.toUpperCase() : "";
    if (pairingCodePattern.test(code)) listener({ code, kind: "join" });
  });
}

/** `"os"` when device keys are wrapped by the OS store, `"file"` when the backend keeps a 0600 key file. */
export function secureStorageMode(platform: DesktopPlatform | null): "os" | "file" | null {
  const value = platform?.secureStorage as string | undefined;
  if (value === "os" || value === "available") return "os";
  if (value === "file" || value === "unavailable") return "file";
  return null;
}

function normalizePreferences(value: unknown): DesktopPreferences | null {
  if (!value || typeof value !== "object") return null;
  const record = value as Record<string, unknown>;
  if (
    typeof record.launchAtLogin !== "boolean" ||
    typeof record.keepRunningInBackground !== "boolean" ||
    typeof record.autoDownloadUpdates !== "boolean"
  ) {
    return null;
  }
  return {
    // Older desktop builds lack it: they always save to the Downloads folder.
    askWhereToSaveDownloads: record.askWhereToSaveDownloads === true,
    autoDownloadUpdates: record.autoDownloadUpdates,
    keepRunningInBackground: record.keepRunningInBackground,
    launchAtLogin: record.launchAtLogin,
  };
}
