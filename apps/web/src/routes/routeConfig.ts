import { FileText, FolderClosed, Heart, Images, ScanFace, Settings2, SquareLibrary, Trash2 } from "lucide-react";
import { personalSpaceId } from "../api/spaces";
import type { SidebarItem } from "../components/Sidebar";
import type { MessageKey } from "../i18n/dictionary";
import { t } from "../i18n/dictionary";
import { isDevicePath, spaceHref, splitSpacePath } from "../lib/spacePath";

export type RouteDefinition = {
  bodyKey: MessageKey;
  pattern: RegExp;
  /** Only in the personal library (People: `/people` in a shared space is its members). */
  personalOnly?: true;
  /** Only inside a shared space (`/spaces/<id>/…`). */
  sharedOnly?: true;
  titleKey: MessageKey;
};

export const navItems: SidebarItem[] = [
  { group: t("nav.group.library"), href: "/photos", icon: Images, label: t("nav.photos") },
  { group: t("nav.group.library"), href: "/albums", icon: SquareLibrary, label: t("nav.albums") },
  { group: t("nav.group.library"), href: "/people", icon: ScanFace, label: t("nav.people") },
  { group: t("nav.group.library"), href: "/favorites", icon: Heart, label: t("nav.favorites") },
  { group: t("nav.group.files"), href: "/drive", icon: FolderClosed, label: t("nav.drive") },
  { group: t("nav.group.files"), href: "/documents", icon: FileText, label: t("nav.documents") },
  { group: t("nav.group.system"), href: "/trash", icon: Trash2, label: t("nav.trash") },
  { group: t("nav.group.system"), href: "/settings", icon: Settings2, label: t("nav.settings") },
];

/** Links of the personal library only. */
const personalHrefs = new Set(["/people"]);

/** The sidebar of a space: the library's links stay in it (People is of the personal library). */
export function navItemsFor(spaceId: string): SidebarItem[] {
  return navItems
    .filter((item) => spaceId === personalSpaceId || !personalHrefs.has(item.href))
    .map((item) => ({ ...item, href: spaceHref(item.href, spaceId) }));
}

export const routeDefinitions: RouteDefinition[] = [
  { bodyKey: "route.search.body", pattern: /^\/search\/?$/, titleKey: "route.search.title" },
  { bodyKey: "route.photos.body", pattern: /^\/photos\/?$/, titleKey: "route.photos.title" },
  // Before the photo viewer: `/photos/cleanup` is no photo id.
  { bodyKey: "route.cleanup.body", pattern: /^\/photos\/cleanup\/?$/, titleKey: "route.cleanup.title" },
  { bodyKey: "route.photoDetail.body", pattern: /^\/photos\/[^/]+\/?$/, titleKey: "route.photoDetail.title" },
  { bodyKey: "route.albums.body", pattern: /^\/albums\/?$/, titleKey: "route.albums.title" },
  { bodyKey: "route.albumDetail.body", pattern: /^\/albums\/[^/]+\/?$/, titleKey: "route.albumDetail.title" },
  { bodyKey: "route.favorites.body", pattern: /^\/favorites\/?$/, titleKey: "route.favorites.title" },
  { bodyKey: "route.drive.body", pattern: /^\/drive\/?$/, titleKey: "route.drive.title" },
  {
    bodyKey: "route.driveFolder.body",
    pattern: /^\/drive\/folders\/[^/]+\/?$/,
    titleKey: "route.driveFolder.title",
  },
  { bodyKey: "route.documents.body", pattern: /^\/documents\/?$/, titleKey: "route.documents.title" },
  { bodyKey: "route.settings.body", pattern: /^\/settings(?:\/[a-z-]+)?\/?$/, titleKey: "route.settings.title" },
  { bodyKey: "route.join.body", pattern: /^\/join\/?$/, titleKey: "route.join.title" },
  { bodyKey: "route.invite.body", pattern: /^\/invite\/?$/, titleKey: "route.invite.title" },
  { bodyKey: "route.people.body", pattern: /^\/people\/?$/, personalOnly: true, titleKey: "route.people.title" },
  { bodyKey: "route.person.body", pattern: /^\/people\/[^/]+\/?$/, personalOnly: true, titleKey: "route.person.title" },
  {
    bodyKey: "route.spacePeople.body",
    pattern: /^\/people\/?$/,
    sharedOnly: true,
    titleKey: "route.spacePeople.title",
  },
  { bodyKey: "route.activity.body", pattern: /^\/activity\/?$/, titleKey: "route.activity.title" },
  { bodyKey: "route.trash.body", pattern: /^\/trash\/?$/, titleKey: "route.trash.title" },
];

/** Where the app's search box searches from a page: Photos searches its own grid, every other page all of Bento. */
export type SearchContext = "everything" | "photos";

export function searchContextFor(pathname: string): SearchContext {
  return /^\/photos\/?$/.test(pathname) ? "photos" : "everything";
}

/** The URL that shows what `query` finds from `pathname`; a blank query in Photos goes back to the timeline. */
export function searchHref(pathname: string, query: string): string {
  const trimmed = query.trim();
  const params = trimmed ? `?q=${encodeURIComponent(trimmed)}` : "";
  return `${searchContextFor(pathname) === "photos" ? "/photos" : "/search"}${params}`;
}

/** The query a page is showing results for (`?q=` on the results page and on Photos), else "". */
export function shownSearchQuery(pathname: string, search: string): string {
  if (!/^\/(?:search|photos)\/?$/.test(pathname)) {
    return "";
  }
  return new URLSearchParams(search).get("q")?.trim() ?? "";
}

/** Retired paths and where they live now; the old URL is replaced, so Back does not bounce. */
export const routeRedirects: Record<string, string> = {
  "/jobs": "/activity",
};

export function redirectFor(pathname: string): string | null {
  const place = splitSpacePath(pathname);
  const inSpace = place.pathname !== pathname;
  const normalized = place.pathname.length > 1 ? place.pathname.replace(/\/+$/, "") : place.pathname;
  if (Object.hasOwn(routeRedirects, normalized)) return routeRedirects[normalized];
  if (inSpace && normalized === "/") return spaceHref("/photos", place.spaceId);
  // Ajustes and Actividad are of the device, whatever the space.
  return inSpace && isDevicePath(place.pathname) ? place.pathname : null;
}

export const notFoundRoute: RouteDefinition = {
  bodyKey: "route.notFound.body",
  pattern: /.*/,
  titleKey: "route.notFound.title",
};

export function resolveRoute(pathname: string): RouteDefinition {
  const place = splitSpacePath(pathname);
  const shared = place.pathname !== pathname;
  return (
    routeDefinitions.find(
      (route) => route.pattern.test(place.pathname) && (shared ? !route.personalOnly : !route.sharedOnly),
    ) ?? notFoundRoute
  );
}
