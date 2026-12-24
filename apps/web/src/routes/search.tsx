import { DriveBrowser } from "../features/drive/DriveBrowser";
import { openDriveFolder } from "../features/drive/driveLocation";
import { navigateTo } from "../lib/navigation";

export type SearchRouteProps = {
  /** The URL's query string; `q` is what the app's search box submitted. */
  search?: string;
};

/** `/search?q=`: what the query finds, shown with the Drive explorer's listing (grid or list, menus, Quick Look). */
export function SearchRoute({ search = window.location.search }: SearchRouteProps) {
  const query = searchQueryFrom(search);
  return (
    <DriveBrowser
      allSpaces={new URLSearchParams(search).get("space") === "all"}
      globalSearch={query}
      onAllSpacesChange={(all) => navigateTo(searchPath(query, all))}
      onNavigate={openDriveFolder}
    />
  );
}

/** The results page of `query`, in the space on screen or in all of them. */
export function searchPath(query: string, allSpaces = false): string {
  return `/search?q=${encodeURIComponent(query)}${allSpaces ? "&space=all" : ""}`;
}

export function searchQueryFrom(search: string): string {
  return new URLSearchParams(search).get("q")?.trim() ?? "";
}
