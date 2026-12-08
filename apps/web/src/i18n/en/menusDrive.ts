import type { esMenusDrive } from "../es/menusDrive";

// English context-menu copy for drive. Keep parity with ../es/menusDrive.ts.
export const enMenusDrive: Record<keyof typeof esMenusDrive, string> = {
  "drive.menu.addedToAlbum": "“{name}” added to “{album}”",
  "drive.menu.albumFailed": "Couldn't add it to the album.",
  "drive.menu.background": "Actions for this folder",
  "drive.menu.copyFailed": "Couldn't copy to the clipboard.",
  "drive.menu.copyLink": "Copy link",
  "drive.menu.copyName": "Copy name",
  "drive.menu.favorited": "Added to favorites",
  "drive.menu.linkCopied": "Link copied",
  "drive.menu.nameCopied": "Name copied",
  "drive.menu.newAlbum": "New album…",
  "drive.menu.newSubfolder": "New subfolder",
  "drive.menu.openInNewTab": "Open in new tab",
  "drive.menu.refresh": "Refresh",
  "drive.menu.selectionHeading": "{count} items selected",
  "drive.menu.shortcutDelete": "Del",
  "drive.menu.unfavorited": "Removed from favorites",
  "drive.menu.unselect": "Remove from selection",
  "drive.menu.viewGrid": "View as grid",
  "drive.menu.viewList": "View as list",
};
