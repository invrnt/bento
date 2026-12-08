import type { esDriveNav } from "../es/driveNav";

// English copy for the Drive explorer navigation pane: Fijadas, Recientes, Destacados. Keep parity with ../es/driveNav.ts.
export const enDriveNav: Record<keyof typeof esDriveNav, string> = {
  "drive.nav.error": "Couldn't load.",
  "drive.nav.folders": "Folders",
  "drive.nav.label": "Drive navigation",
  "drive.nav.loading": "Loading…",
  "drive.nav.moveDown": "Move down",
  "drive.nav.moveUp": "Move up",
  "drive.nav.pin": "Pin",
  "drive.nav.pinned": "Pinned",
  "drive.nav.pinnedEmpty": "Drag a folder here or right-click › Pin",
  "drive.nav.recent": "Recent",
  "drive.nav.recentEmpty": "No recent files",
  "drive.nav.retry": "Retry",
  "drive.nav.starred": "Starred",
  "drive.nav.starredEmpty": "No starred files",
  "drive.nav.unpin": "Remove from pinned",
  "drive.nav.yesterday": "yesterday",
};
