import type { esMenusAlbums } from "../es/menusAlbums";

// English context-menu copy for albums. Keep parity with ../es/menusAlbums.ts.
export const enMenusAlbums: Record<keyof typeof esMenusAlbums, string> = {
  "menus.albums.label": "Actions for album {album}",
  "menus.albums.rename": "Rename…",
  "menus.albums.copyName": "Copy name",
  "menus.albums.copied": "Name copied",
  "menus.albums.copyFailed": "Couldn't copy the name.",
  "menus.albums.delete": "Delete album",
  "menus.albums.renameTitle": "Rename album",
  "menus.albums.nameLabel": "Album name",
  "menus.albums.nameRequired": "Type a name for the album.",
  "menus.albums.renamed": "Album renamed to “{album}”",
  "menus.albums.renameError": "Couldn't rename the album.",
  "menus.albums.deleteTitle": "Delete album",
  "menus.albums.deleteBody":
    "The album “{album}” will be deleted on all your devices. Its photos and videos stay in your library.",
  "menus.albums.deleteConfirm": "Delete album",
  "menus.albums.deleted": "Album “{album}” deleted",
  "menus.albums.deleteError": "Couldn't delete the album.",
};
