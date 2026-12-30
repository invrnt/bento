import type { esBackup } from "../es/backup";

// English copy for trying Bento without Telegram and turning on the backup; keep parity with ../es/backup.ts.
export const enBackup: Record<keyof typeof esBackup, string> = {
  "backup.activate": "Turn on backup",
  "backup.notNow": "Not now",
  "backup.sidebar.title": "No backup",
  "backup.sidebar.body": "{count} files are only on this computer.",
  "backup.sidebar.bodyOne": "{count} file is only on this computer.",
  "backup.sidebar.empty": "What you save stays only on this computer until you turn on backup.",
  "backup.banner.title": "Back up your {count} files for free in your Telegram",
  "backup.banner.titleOne": "Back up your file for free in your Telegram",
  "backup.banner.body": "Right now they only exist on this computer. If it breaks or gets lost, they go with it.",
  "backup.dialog.title": "Turn on your free backup",
  "backup.dialog.body": "Scan the code with Telegram and you're done. It's stored encrypted: Telegram can't read it.",
  "backup.dialog.point1": "Your files upload encrypted in the background, with nothing else to do.",
  "backup.dialog.point2": "Nothing is deleted from this computer. You can keep using Bento.",
  "backup.dialog.point3": "Free, with no storage limit.",
  "backup.dialog.creatingTitle": "Turning on your backup",
  "backup.dialog.creatingBody": "We're setting up your encrypted cloud in your Telegram. It takes a few seconds.",
  "backup.done": "Backup is on. Your files are uploading encrypted to your Telegram.",
  "backup.done.saveKit": "Save kit",
  "firstRun.welcome.startBackup": "Start with Telegram backup",
  "firstRun.welcome.recommended": "Recommended",
  "firstRun.welcome.try": "Try without an account",
  "firstRun.welcome.tryNote": "Without an account, your files stay only on this computer until you turn on backup.",
};
