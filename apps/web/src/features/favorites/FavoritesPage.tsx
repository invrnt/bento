import { PhotosPage } from "../photos/PhotosPage";
import type { PhotosPageProps } from "../photos/PhotosPage";

/** Favoritos is the server-side `favorites` view of the same timeline grid. */
export function FavoritesPage(props: Omit<PhotosPageProps, "fixedFilter">) {
  return <PhotosPage {...props} fixedFilter="favorites" />;
}
