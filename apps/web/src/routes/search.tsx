import { DriveBrowser } from "../features/drive/DriveBrowser";
import { openDriveFolder } from "../features/drive/driveLocation";

export type SearchRouteProps = {
  /** The URL's query string; `q` is what the app's search box submitted. */
  search?: string;
};

/** `/search?q=`: what the query finds, shown with the Drive explorer's listing (grid or list, menus, Quick Look). */
export function SearchRoute({ search = window.location.search }: SearchRouteProps) {
  return <DriveBrowser globalSearch={searchQueryFrom(search)} onNavigate={openDriveFolder} />;
}

export function searchQueryFrom(search: string): string {
  return new URLSearchParams(search).get("q")?.trim() ?? "";
}
