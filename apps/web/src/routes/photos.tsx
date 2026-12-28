import { PhotosPage } from "../features/photos/PhotosPage";
import { searchPath, searchQueryFrom } from "./search";

export type PhotosRouteProps = {
  onNavigate?: (href: string) => void;
  /** The URL's query string: `?q=` is a search from the app's search box, shown in the grid. */
  search?: string;
};

export function PhotosRoute({ onNavigate, search = "" }: PhotosRouteProps) {
  const query = searchQueryFrom(search);
  return (
    <PhotosPage
      onClearSearch={onNavigate ? () => onNavigate("/photos") : undefined}
      onOpenCleanup={onNavigate ? () => onNavigate("/photos/cleanup") : undefined}
      onSearchAllSpaces={onNavigate ? () => onNavigate(searchPath(query, true)) : undefined}
      onSearchEverywhere={onNavigate ? () => onNavigate(searchPath(query)) : undefined}
      query={query}
    />
  );
}
