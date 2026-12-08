import type { MessageKey } from "../../../i18n/dictionary";
import type { DriveEntry } from "../driveModel";
import type { FileTypeKind } from "../fileType";
import { getFileTypeKind } from "../fileType";
import type { DriveFilters, ModifiedFilter, SizeFilter } from "./types";

/** Client-side Drive filters (kind, modified date, size). Contract: docs/design/drive-explorer.md. */

const MB = 1024 * 1024;
const DAY_MS = 24 * 60 * 60 * 1000;

/** Kinds offered by the Tipo filter, in menu order. */
export const filterableKinds: readonly FileTypeKind[] = [
  "folder",
  "image",
  "video",
  "audio",
  "pdf",
  "docx",
  "spreadsheet",
  "presentation",
  "text",
  "archive",
  "other",
];

export const modifiedFilterOptions: readonly ModifiedFilter[] = ["any", "today", "week", "month", "year"];
export const sizeFilterOptions: readonly SizeFilter[] = ["any", "small", "medium", "large"];

export const modifiedFilterLabels: Record<ModifiedFilter, MessageKey> = {
  any: "drive.filters.modified.any",
  month: "drive.filters.modified.month",
  today: "drive.filters.modified.today",
  week: "drive.filters.modified.week",
  year: "drive.filters.modified.year",
};

export const sizeFilterLabels: Record<SizeFilter, MessageKey> = {
  any: "drive.filters.size.any",
  large: "drive.filters.size.large",
  medium: "drive.filters.size.medium",
  small: "drive.filters.size.small",
};

export function hasActiveFilters(filters: DriveFilters): boolean {
  return filters.kinds.length > 0 || filters.modified !== "any" || filters.size !== "any";
}

/** Number of active filter values (each selected kind counts once). */
export function activeFilterCount(filters: DriveFilters): number {
  return filters.kinds.length + (filters.modified === "any" ? 0 : 1) + (filters.size === "any" ? 0 : 1);
}

export function entryFileKind(entry: DriveEntry): FileTypeKind {
  return getFileTypeKind(entry.kind, entry.name, entry.mimeType);
}

function startOfLocalDay(date: Date): number {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
}

function matchesModified(entry: DriveEntry, modified: ModifiedFilter, now: Date): boolean {
  if (modified === "any") {
    return true;
  }

  const time = entry.updatedAt ? new Date(entry.updatedAt).getTime() : Number.NaN;
  if (Number.isNaN(time)) {
    return false;
  }

  if (modified === "today") {
    const start = startOfLocalDay(now);
    return time >= start && time < startOfLocalDay(new Date(start + DAY_MS * 1.5));
  }

  const days = modified === "week" ? 7 : modified === "month" ? 30 : 365;
  return time >= now.getTime() - days * DAY_MS;
}

function matchesSize(entry: DriveEntry, size: SizeFilter): boolean {
  if (size === "any") {
    return true;
  }

  if (entry.kind === "folder" || entry.sizeBytes === undefined || !Number.isFinite(entry.sizeBytes)) {
    return false;
  }

  if (size === "small") {
    return entry.sizeBytes < MB;
  }

  return size === "medium" ? entry.sizeBytes >= MB && entry.sizeBytes < 100 * MB : entry.sizeBytes >= 100 * MB;
}

/** Keeps the entries that match every active filter; returns a new array and keeps the input order. */
export function applyDriveFilters(entries: DriveEntry[], filters: DriveFilters, now: Date = new Date()): DriveEntry[] {
  if (!hasActiveFilters(filters)) {
    return entries.slice();
  }

  const kinds = new Set(filters.kinds);

  return entries.filter(
    (entry) =>
      (kinds.size === 0 || kinds.has(entryFileKind(entry))) &&
      matchesModified(entry, filters.modified, now) &&
      matchesSize(entry, filters.size),
  );
}
