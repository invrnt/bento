import { useState } from "react";

import type { DriveApi, DriveFolder } from "../../api/drive";

export const rootKey = "__root__";

export function folderKey(folderId: string | null): string {
  return folderId ?? rootKey;
}

export function folderIdFromKey(key: string): string | null {
  return key === rootKey ? null : key;
}

/** Lazily loads the subfolders of each folder (every page, sorted by name), keyed by `folderKey`. */
export function useFolderChildren(api: DriveApi) {
  const [children, setChildren] = useState<Record<string, DriveFolder[]>>({});
  const [loading, setLoading] = useState<Set<string>>(() => new Set());
  const [failed, setFailed] = useState<Set<string>>(() => new Set());

  async function load(folderId: string | null) {
    const key = folderKey(folderId);
    setLoading((current) => new Set(current).add(key));
    setFailed((current) => without(current, key));
    try {
      const folders: DriveFolder[] = [];
      let cursor: string | null = null;
      do {
        const page = await api.listItems({ cursor, folderId, limit: 100 });
        folders.push(...page.items.filter((item) => item.type === "folder").map((item) => item.folder));
        cursor = page.next_cursor;
      } while (cursor);
      folders.sort((left, right) => left.name.localeCompare(right.name, "es", { sensitivity: "base" }));
      setChildren((current) => ({ ...current, [key]: folders }));
    } catch {
      setFailed((current) => new Set(current).add(key));
    } finally {
      setLoading((current) => without(current, key));
    }
  }

  return { children, failed, load, loading, resetFailed: () => setFailed(new Set()) };
}

function without(values: Set<string>, value: string): Set<string> {
  const next = new Set(values);
  next.delete(value);
  return next;
}
