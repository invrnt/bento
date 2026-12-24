import { AlbumsPage } from "../features/albums/AlbumsPage";
import { navigateTo } from "../lib/navigation";

export function AlbumsRoute() {
  return <AlbumsPage onOpenAlbum={(albumId) => navigateTo(`/albums/${encodeURIComponent(albumId)}`)} />;
}
