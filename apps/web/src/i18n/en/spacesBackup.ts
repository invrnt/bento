// English copy of the backup destination picker;
// merged into `en` in ../dictionary.ts. Keep parity with ../es/spacesBackup.ts.
import type { esSpacesBackup } from "../es/spacesBackup";

export const enSpacesBackup: Record<keyof typeof esSpacesBackup, string> = {
  "spaceBackup.cancel": "Cancel",
  "spaceBackup.choose": "Choose a space…",
  "spaceBackup.confirm": "Save to {space}",
  "spaceBackup.dialog.before": "Include what the folder already had",
  "spaceBackup.dialog.beforeHint":
    "Also adds the earlier files Bento has not saved yet. What it already saved stays where it is.",
  "spaceBackup.dialog.checking": "Checking what is left to save…",
  "spaceBackup.dialog.endedAll": "Everything in the folder that is not saved yet goes too.",
  "spaceBackup.dialog.endedSince": "What arrived in the folder since {date} and is not saved yet goes too.",
  "spaceBackup.dialog.fixed":
    "What Bento already found in the folder stays in the space it had before, also if you edit it later.",
  "spaceBackup.dialog.newOneShot": "What is left to import from “{folder}” will be saved to {space}.",
  "spaceBackup.dialog.newOnly": "New photos and files in “{folder}” will be saved to {space}.",
  "spaceBackup.dialog.onlyYou": "Only you will see them.",
  "spaceBackup.dialog.onward": "The change only counts for the ones that arrive from now on.",
  "spaceBackup.dialog.preparing": "Preparing… The change is being saved.",
  "spaceBackup.dialog.title": "Save “{folder}” to {space}?",
  "spaceBackup.dialog.visible": "Everyone in {space} will see them.",
  "spaceBackup.dialog.waiting.one":
    "It will also send to {space} {count} file left without a copy when its space ended.",
  "spaceBackup.dialog.waiting.other":
    "It will also send to {space} {count} files left without a copy when their space ended.",
  "spaceBackup.done": "Done: “{folder}” is now saved to {space}",
  "spaceBackup.done.newOnly": "Done: only what is new in “{folder}” will be saved to {space}",
  "spaceBackup.ended": "That space is no longer there. Choose where to save this folder.",
  "spaceBackup.ended.named": "{space} is no longer there. Choose where to save this folder.",
  "spaceBackup.error.checkFailed": "Could not check what is left to save. Try again before choosing.",
  "spaceBackup.error.generic": "The destination could not be changed. Try again in a moment.",
  "spaceBackup.error.notApplied":
    "The change was not applied: the folder changed meanwhile. Check what it says now and try again.",
  "spaceBackup.error.notReady": "{space} is not ready yet: its keys are on their way. Try again in a moment.",
  "spaceBackup.error.spaceGone": "That space is no longer on this device. Choose another one.",
  "spaceBackup.label": "Save to",
  "spaceBackup.labelFor": "Save “{folder}” to",
  "spaceBackup.visible": "Everyone in {space} sees it.",
  "spaceBackup.waiting.one":
    "{count} file was left without a copy when its space ended. Choose where to save it. What is new goes to {space}.",
  "spaceBackup.waiting.other":
    "{count} files were left without a copy when their space ended. Choose where to save them. What is new goes to {space}.",
  "spaceBackup.waitingKeys": "Waiting for the keys of {space}. It will go on by itself when they arrive.",
};
