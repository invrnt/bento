import type { esDriveQuick } from "../es/driveQuick";

// English copy for the Drive explorer root view: Acceso rápido and pinned cards. Keep parity with ../es/driveQuick.ts.
export const enDriveQuick: Record<keyof typeof esDriveQuick, string> = {
  "drive.quick.title": "Quick access",
  "drive.quick.subtitle": "Based on what you change and upload",
  "drive.quick.hide": "Hide",
  "drive.quick.show": "Show",
  "drive.quick.recent.label": "Recent files",
  "drive.quick.recent.open": "Open {name}",
  "drive.quick.reason.modified": "Modified {when}",
  "drive.quick.reason.uploaded": "Uploaded {when}",
  "drive.quick.when.today": "today, {time}",
  "drive.quick.when.yesterday": "yesterday, {time}",
  "drive.quick.when.date": "on {date}",
  "drive.quick.pinned.title": "Pinned folders",
  "drive.quick.pinned.count.one": "{count} item",
  "drive.quick.pinned.count.other": "{count} items",
  "drive.quick.pinned.empty": "Pin folders with right-click › Pin or by dragging them onto “Pinned”",
  "drive.quick.pinned.menu": "{name} actions",
  "drive.quick.pinned.open": "Open",
  "drive.quick.pinned.unpin": "Remove from pinned",
};
