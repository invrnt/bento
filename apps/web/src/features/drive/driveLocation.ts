import { currentSpaceId, spaceHref } from "../../lib/spacePath";

/**
 * Where a Drive entry lives, for "Abrir ubicación": the Drive route remounts the explorer for each folder, so the entry
 * to show travels in `history.state` and the new explorer focuses and selects it once its folder lists it. Going back
 * to that history entry shows it again, like a file manager.
 */
const revealStateKey = "bentoDriveReveal";

/** The address of a folder in the space on screen, or in `spaceId`. */
export function drivePath(folderId: string | null, spaceId: string = currentSpaceId()): string {
  return spaceHref(folderId ? `/drive/folders/${encodeURIComponent(folderId)}` : "/drive", spaceId);
}

/** Opens `folderId` (null is Root) in Drive; `revealKey` (`asset:<id>` or `folder:<id>`) is focused and selected there. */
export function openDriveFolder(folderId: string | null, revealKey?: string, spaceId?: string) {
  window.history.pushState(revealKey ? { [revealStateKey]: revealKey } : {}, "", drivePath(folderId, spaceId));
  window.dispatchEvent(new Event("popstate"));
}

/** The entry the current history entry asks Drive to show, if any. */
export function revealKeyFromHistory(): string | null {
  const state: unknown = window.history.state;
  if (state && typeof state === "object" && revealStateKey in state) {
    const key = (state as Record<string, unknown>)[revealStateKey];
    return typeof key === "string" ? key : null;
  }
  return null;
}
