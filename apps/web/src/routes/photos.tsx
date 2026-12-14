import { PhotosPage } from "../features/photos/PhotosPage";
import { searchQueryFrom } from "./search";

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
      onSearchEverywhere={onNavigate ? () => onNavigate(`/search?q=${encodeURIComponent(query)}`) : undefined}
      query={query}
    />
  );
}
