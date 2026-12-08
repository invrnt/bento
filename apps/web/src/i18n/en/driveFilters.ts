import type { esDriveFilters } from "../es/driveFilters";

// English copy for the Drive explorer filter chips. Keep parity with ../es/driveFilters.ts.
export const enDriveFilters: Record<keyof typeof esDriveFilters, string> = {
  "drive.filters.clear": "Clear",
  "drive.filters.clearLabel": "Clear all filters",
  "drive.filters.kind": "Type",
  "drive.filters.kind.any": "All types",
  "drive.filters.kindCount": "Type ({count})",
  "drive.filters.label": "Filters",
  "drive.filters.modified": "Modified",
  "drive.filters.modified.any": "Any date",
  "drive.filters.modified.month": "Last 30 days",
  "drive.filters.modified.today": "Today",
  "drive.filters.modified.week": "Last 7 days",
  "drive.filters.modified.year": "Last year",
  "drive.filters.remove": "Remove filter {label}",
  "drive.filters.size": "Size",
  "drive.filters.size.any": "Any size",
  "drive.filters.size.large": "Large (100 MB or more)",
  "drive.filters.size.medium": "Medium (1–100 MB)",
  "drive.filters.size.small": "Small (under 1 MB)",
};
