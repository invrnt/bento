import type { esMenusPhotos } from "../es/menusPhotos";

// English context-menu copy for photos. Keep parity with ../es/menusPhotos.ts.
export const enMenusPhotos: Record<keyof typeof esMenusPhotos, string> = {
  "menus.photos.open": "Open",
  "menus.photos.favorite": "Add to favorites",
  "menus.photos.unfavorite": "Remove from favorites",
};
