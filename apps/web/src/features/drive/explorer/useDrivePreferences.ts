import { useEffect, useState } from "react";

import type { DriveDensity, DriveLayout, DriveSortState } from "./types";
import { defaultDriveSort } from "./types";

/** Per-viewer Drive view preferences, kept in `localStorage` (a convenience: defaults apply when it is unavailable). */
export type DrivePreferences = {
  density: DriveDensity;
  detailsOpen: boolean;
  layout: DriveLayout;
  quickAccessCollapsed: boolean;
  sort: DriveSortState;
};

const storageKey = "bento.drive.prefs";

export const defaultDrivePreferences: DrivePreferences = {
  density: "comfortable",
  detailsOpen: false,
  layout: "grid",
  quickAccessCollapsed: false,
  sort: defaultDriveSort,
};

export function readDrivePreferences(): DrivePreferences {
  try {
    const raw = window.localStorage.getItem(storageKey);
    if (!raw) {
      return defaultDrivePreferences;
    }
    const parsed = JSON.parse(raw) as Partial<DrivePreferences>;
    return {
      density: parsed.density === "compact" ? "compact" : "comfortable",
      detailsOpen: parsed.detailsOpen === true,
      layout: parsed.layout === "list" ? "list" : "grid",
      quickAccessCollapsed: parsed.quickAccessCollapsed === true,
      sort: isSort(parsed.sort) ? parsed.sort : defaultDriveSort,
    };
  } catch {
    return defaultDrivePreferences;
  }
}

function isSort(value: unknown): value is DriveSortState {
  if (!value || typeof value !== "object") return false;
  const { order, sort } = value as Record<string, unknown>;
  return (order === "asc" || order === "desc") && ["kind", "modified", "name", "size"].includes(String(sort));
}

export function useDrivePreferences() {
  const [preferences, setPreferences] = useState<DrivePreferences>(readDrivePreferences);

  useEffect(() => {
    try {
      window.localStorage.setItem(storageKey, JSON.stringify(preferences));
    } catch {
      // Private windows and blocked storage: preferences last for this visit only.
    }
  }, [preferences]);

  function update<K extends keyof DrivePreferences>(key: K, value: DrivePreferences[K]) {
    setPreferences((current) => ({ ...current, [key]: value }));
  }

  return { preferences, update };
}
