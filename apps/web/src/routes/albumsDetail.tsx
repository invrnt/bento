import { AlbumDetailPage } from "../features/albums/AlbumDetailPage";
import { splitSpacePath } from "../lib/spacePath";

export function AlbumDetailRoute() {
  return <AlbumDetailPage albumId={albumIdFromPath()} />;
}

function albumIdFromPath(): string {
  return decodeURIComponent(
    splitSpacePath(window.location.pathname).pathname.replace("/albums/", "").replace(/\/$/, ""),
  );
}
