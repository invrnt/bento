import type { esDriveRename } from "../es/driveRename";

// English copy for the Drive explorer inline rename. Keep parity with ../es/driveRename.ts.
export const enDriveRename: Record<keyof typeof esDriveRename, string> = {
  "drive.rename.cancel": "cancel",
  "drive.rename.enterKey": "Enter",
  "drive.rename.escapeKey": "Esc",
  "drive.rename.label": "New name for {name}",
  "drive.rename.pinned": "Pinned",
  "drive.rename.save": "save",
};
