import { personalSpaceId } from "../api/spaces";

/**
 * Where a URL is: the space it shows and today's path inside it. A shared space prefixes the library's paths
 * (`/spaces/<id>/photos`); without the prefix they are the personal space.
 */
export type SpaceLocation = { pathname: string; spaceId: string };

const spacePattern = /^\/spaces\/([^/]+)(\/.*)?$/;
/** What belongs to the device or the account, not to a space: never prefixed. */
const devicePattern = /^\/(?:activity|invite|jobs|join|settings)(?:\/|$)/;
const sections: ReadonlySet<string> = new Set([
  "albums",
  "documents",
  "drive",
  "favorites",
  "photos",
  "search",
  "trash",
]);

const storageKey = "bento:space";
const homePath = "/photos";

export function splitSpacePath(pathname: string): SpaceLocation {
  const match = spacePattern.exec(pathname);
  if (!match) return { pathname, spaceId: personalSpaceId };
  return { pathname: match[2] ?? "/", spaceId: decodeSegment(match[1]) };
}

export function isDevicePath(pathname: string): boolean {
  return devicePattern.test(pathname);
}

/** `href` (a path of today, with its query) inside a space. Device pages and paths already in a space stay as they are. */
export function spaceHref(href: string, spaceId: string): string {
  if (
    spaceId === personalSpaceId ||
    !href.startsWith("/") ||
    isDevicePath(pathOf(href)) ||
    spacePattern.test(pathOf(href))
  )
    return href;
  return `/spaces/${encodeURIComponent(spaceId)}${href}`;
}

/** The page to show after switching: the same section, from its root, since folders and albums are not shared. */
export function switchSpaceHref(pathname: string, search: string, spaceId: string): string {
  const section = splitSpacePath(pathname).pathname.split("/")[1] ?? "";
  if (!sections.has(section)) return spaceHref(homePath, spaceId);
  return spaceHref(`/${section}${section === "search" ? search : ""}`, spaceId);
}

/** Of this window: another one that changes space does not move this one. Storage only says where a new one starts. */
let windowSpaceId: string | null = null;

/** The space the last library page was in, for the pages that have none (Ajustes, Actividad) and the next launch. */
export function rememberedSpaceId(): string {
  windowSpaceId ??= storedSpaceId();
  return windowSpaceId;
}

export function rememberSpaceId(spaceId: string): void {
  windowSpaceId = spaceId;
  try {
    if (spaceId === personalSpaceId) window.localStorage.removeItem(storageKey);
    else window.localStorage.setItem(storageKey, spaceId);
  } catch {
    // Without storage the app starts in the personal space.
  }
}

export function currentSpaceId(pathname: string = window.location.pathname): string {
  return isDevicePath(pathname) || pathname === "/" ? rememberedSpaceId() : splitSpacePath(pathname).spaceId;
}

/** `href` in the space on screen: what every link and navigation of the library uses. */
export function currentSpaceHref(href: string): string {
  return spaceHref(href, currentSpaceId());
}

function storedSpaceId(): string {
  try {
    return window.localStorage.getItem(storageKey) || personalSpaceId;
  } catch {
    return personalSpaceId;
  }
}

function pathOf(href: string): string {
  return href.split(/[?#]/, 1)[0];
}

function decodeSegment(segment: string): string {
  try {
    return decodeURIComponent(segment);
  } catch {
    return segment;
  }
}
