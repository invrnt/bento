import type { DriveSort, SortOrder } from "../../../api/drive";
import type { FileTypeKind } from "../fileType";

/** Shared Drive explorer types. Contract: docs/design/drive-explorer.md. */

export type DriveLayout = "grid" | "list";
export type DriveDensity = "comfortable" | "compact";
export type DriveSortState = { order: SortOrder; sort: DriveSort };
/** Search in the open folder (and below) or in all of Drive. */
export type SearchScope = "everywhere" | "folder";

export type ModifiedFilter = "any" | "month" | "today" | "week" | "year";
/** small < 1 MB ≤ medium < 100 MB ≤ large. Folders never match a size filter other than "any". */
export type SizeFilter = "any" | "large" | "medium" | "small";
export type DriveFilters = { kinds: FileTypeKind[]; modified: ModifiedFilter; size: SizeFilter };

export const emptyDriveFilters: DriveFilters = { kinds: [], modified: "any", size: "any" };
export const defaultDriveSort: DriveSortState = { order: "asc", sort: "name" };

/** Grid geometry per density; shared by the virtual grid, keyboard focus and marquee hit-testing. */
export function gridLayoutFor(density: DriveDensity) {
  return density === "compact"
    ? ({ gap: 10, kind: "grid", minColumnWidth: 136, rowHeight: 168 } as const)
    : ({ gap: 12, kind: "grid", minColumnWidth: 168, rowHeight: 204 } as const);
}

/** Details (list) row height per density. */
export function listRowHeightFor(density: DriveDensity): number {
  return density === "compact" ? 40 : 56;
}
