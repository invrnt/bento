import { t } from "../../../i18n/dictionary";
import { kindLabels } from "../driveBrowserModel";
import type { DriveEntry } from "../driveModel";
import { entryFileKind } from "./driveFilters";
import type { DriveSortState } from "./types";

/** Client-side Drive sort for search results and optimistic lists. Contract: docs/design/drive-explorer.md. */

const nameCollator = new Intl.Collator(t("app.locale"), { numeric: true, sensitivity: "base" });

function compareNames(a: DriveEntry, b: DriveEntry): number {
  return nameCollator.compare(a.name, b.name);
}

function timeOf(entry: DriveEntry): number {
  const time = entry.updatedAt ? new Date(entry.updatedAt).getTime() : Number.NaN;
  return Number.isNaN(time) ? 0 : time;
}

/** Files by bytes, folders by their item count. */
function sizeOf(entry: DriveEntry): number {
  const value = entry.kind === "folder" ? entry.itemCount : entry.sizeBytes;
  return typeof value === "number" && Number.isFinite(value) ? value : 0;
}

function kindLabelOf(entry: DriveEntry): string {
  return t(kindLabels[entryFileKind(entry)]);
}

function compareBy(sort: DriveSortState["sort"], a: DriveEntry, b: DriveEntry): number {
  switch (sort) {
    case "modified":
      return timeOf(a) - timeOf(b) || compareNames(a, b);
    case "size":
      return sizeOf(a) - sizeOf(b) || compareNames(a, b);
    case "kind":
      return nameCollator.compare(kindLabelOf(a), kindLabelOf(b)) || compareNames(a, b);
    default:
      return compareNames(a, b);
  }
}

/** Returns a new, stably sorted array; folders always come first, whatever the order. */
export function sortDriveEntries(entries: DriveEntry[], { order, sort }: DriveSortState): DriveEntry[] {
  const direction = order === "desc" ? -1 : 1;

  return entries
    .map((entry, index) => ({ entry, index }))
    .sort((a, b) => {
      const folderFirst = Number(b.entry.kind === "folder") - Number(a.entry.kind === "folder");
      return folderFirst || direction * compareBy(sort, a.entry, b.entry) || a.index - b.index;
    })
    .map(({ entry }) => entry);
}
