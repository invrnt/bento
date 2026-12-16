import type { esDownloads } from "../es/downloads";

// English copy for desktop downloads; keep parity with ../es/downloads.ts.
export const enDownloads: Record<keyof typeof esDownloads, string> = {
  "downloads.trayLabel": "Downloads",
  "downloads.progress": "Downloading {done} of {total}",
  "downloads.done.one": "{count} file downloaded",
  "downloads.done.other": "{count} files downloaded",
  "downloads.failed.one": "{count} download failed",
  "downloads.failed.other": "{count} downloads failed",
  "downloads.cancelledSummary": "Downloads cancelled",
  "downloads.state.queued": "Waiting",
  "downloads.state.preparing": "Preparing…",
  "downloads.state.downloading": "{done} of {total}",
  "downloads.state.downloadingUnknown": "{done}",
  "downloads.state.completed": "Done · {size}",
  "downloads.state.cancelled": "Cancelled",
  "downloads.error.disk_full": "The disk is full",
  "downloads.error.not_writable": "Bento cannot write to that folder",
  "downloads.error.not_found": "The file is no longer in your cloud",
  "downloads.error.name_conflict": "There are too many files with that name",
  "downloads.error.failed": "Could not download",
  "downloads.cancel": "Cancel download of {name}",
  "downloads.showInFolder": "Show {name} in its folder",
  "downloads.collapse": "Collapse downloads",
  "downloads.expand": "Show downloads",
  "downloads.close": "Close downloads",
  "downloads.startFailed": "The download could not start",
  "prefs.askWhereToSave.label": "Ask where to save each download",
  "prefs.askWhereToSave.body":
    "When off, files go straight to your Downloads folder. When you pick several, Bento asks for a folder.",
};
