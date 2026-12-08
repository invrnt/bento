import type { esDriveTable } from "../es/driveTable";

// English copy for the Drive explorer details view (list) and sync state. Keep parity with ../es/driveTable.ts.
export const enDriveTable: Record<keyof typeof esDriveTable, string> = {
  "drive.table.columns": "List columns",
  "drive.table.cut": "Cut",
  "drive.table.items.one": "{count} item",
  "drive.table.items.other": "{count} items",
  "drive.table.rename": "New name for {name}",
  "drive.table.share": "Share",
  "drive.table.status": "Status",
  "drive.table.sync.failed": "Upload failed",
  "drive.table.sync.local": "Only on this device",
  "drive.table.sync.remote": "In Telegram",
  "drive.table.sync.uploading": "Uploading…",
};
