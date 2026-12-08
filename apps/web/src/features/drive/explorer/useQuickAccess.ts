import { useCallback, useEffect, useRef, useState } from "react";

import type { DriveApi, DriveFolder, DrivePinnedFolder, DriveQuickAccess } from "../../../api/drive";

/** Pinned folders, recent and starred files, with optimistic pin changes. Contract: docs/design/drive-explorer.md. */
export type QuickAccessState = {
  data: DriveQuickAccess | null;
  error: Error | null;
  isPinned: (folderId: string) => boolean;
  loading: boolean;
  /** Pins at the end, or before `beforeFolderId` (reordering a pinned folder too). */
  pin: (folder: { id: string; name: string }, beforeFolderId?: string | null) => Promise<void>;
  refetch: () => Promise<void>;
  unpin: (folderId: string) => Promise<void>;
};

type QuickAccessApi = Pick<DriveApi, "pinFolder" | "quickAccess" | "unpinFolder">;

export function useQuickAccess(api: QuickAccessApi, reloadKey: number): QuickAccessState {
  const [data, setData] = useState<DriveQuickAccess | null>(null);
  const [error, setError] = useState<Error | null>(null);
  const [loading, setLoading] = useState(true);
  const apiRef = useRef(api);
  apiRef.current = api;
  const dataRef = useRef(data);
  dataRef.current = data;
  const requestRef = useRef(0);
  // Bumped by every pin change, so a listing fetched before it does not undo the optimistic update.
  const mutationRef = useRef(0);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  /** Applies an update and mirrors it into `dataRef` at once, so back-to-back pins see each other. */
  const update = useCallback((change: (current: DriveQuickAccess) => DriveQuickAccess) => {
    const current = dataRef.current;
    if (!current) {
      return;
    }
    const next = change(current);
    dataRef.current = next;
    setData(next);
  }, []);

  const load = useCallback(async ({ quiet = false }: { quiet?: boolean } = {}) => {
    const request = ++requestRef.current;
    const mutation = mutationRef.current;
    if (!quiet) {
      setLoading(true);
    }
    try {
      const response = await apiRef.current.quickAccess();
      // An older or partial server answer must not break the pane: missing lists are empty.
      const next: DriveQuickAccess = {
        pinned: Array.isArray(response?.pinned) ? response.pinned : [],
        recent: Array.isArray(response?.recent) ? response.recent : [],
        starred: Array.isArray(response?.starred) ? response.starred : [],
      };
      if (!mountedRef.current || request !== requestRef.current) {
        return;
      }
      if (mutation === mutationRef.current) {
        dataRef.current = next;
        setData(next);
      }
      setError(null);
    } catch (caught) {
      if (mountedRef.current && request === requestRef.current && !quiet) {
        setError(caught instanceof Error ? caught : new Error(String(caught)));
      }
    } finally {
      if (mountedRef.current && request === requestRef.current) {
        setLoading(false);
      }
    }
  }, []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: reloadKey is the refresh trigger; the api is read through a ref
  useEffect(() => {
    void load();
  }, [load, reloadKey]);

  const refetch = useCallback(() => load(), [load]);

  const isPinned = useCallback(
    (folderId: string) => Boolean(data?.pinned.some((entry) => entry.folder.id === folderId)),
    [data],
  );

  const pin = useCallback(
    async (folder: { id: string; name: string }, beforeFolderId?: string | null) => {
      const pinned = dataRef.current?.pinned ?? [];
      const previous = pinned.find((entry) => entry.folder.id === folder.id);
      if (beforeFolderId === folder.id || (previous && isAlreadyBefore(pinned, folder.id, beforeFolderId ?? null))) {
        return;
      }
      const position = pinPosition(pinned, folder.id, beforeFolderId ?? null);
      const optimistic: DrivePinnedFolder = previous
        ? { ...previous, folder: { ...previous.folder, pin_position: position } }
        : { folder: placeholderFolder(folder, position), item_count: 0 };
      mutationRef.current += 1;
      update((current) => ({ ...current, pinned: withPinned(current.pinned, optimistic) }));
      try {
        const saved = await apiRef.current.pinFolder({ folderId: folder.id, position });
        if (!mountedRef.current) {
          return;
        }
        update((current) => ({
          ...current,
          pinned: withPinned(current.pinned, {
            folder: { ...saved, pin_position: saved.pin_position ?? position },
            item_count: optimistic.item_count,
          }),
        }));
        if (!previous) {
          // A new pin needs its item count; refresh in the background.
          void load({ quiet: true });
        }
      } catch (caught) {
        if (mountedRef.current) {
          update((current) => {
            const without = current.pinned.filter((entry) => entry.folder.id !== folder.id);
            return { ...current, pinned: previous ? withPinned(without, previous) : without };
          });
        }
        throw caught;
      }
    },
    [load, update],
  );

  const unpin = useCallback(
    async (folderId: string) => {
      const previous = dataRef.current?.pinned.find((entry) => entry.folder.id === folderId);
      mutationRef.current += 1;
      update((current) => ({ ...current, pinned: current.pinned.filter((entry) => entry.folder.id !== folderId) }));
      try {
        await apiRef.current.unpinFolder(folderId);
      } catch (caught) {
        if (mountedRef.current && previous) {
          update((current) => ({ ...current, pinned: withPinned(current.pinned, previous) }));
        }
        throw caught;
      }
    },
    [update],
  );

  return { data, error, isPinned, loading, pin, refetch, unpin };
}

function positionOf(entry: DrivePinnedFolder, index: number): number {
  return entry.folder.pin_position ?? index + 1;
}

/**
 * Fractional index for `folderId` placed before `beforeFolderId` (or at the end): the midpoint between its new
 * neighbours, one below the first, or one above the last.
 */
export function pinPosition(pinned: DrivePinnedFolder[], folderId: string, beforeFolderId: string | null): number {
  const ordered = sortPinned(pinned).filter((entry) => entry.folder.id !== folderId);
  const positions = ordered.map(positionOf);
  const index = beforeFolderId === null ? -1 : ordered.findIndex((entry) => entry.folder.id === beforeFolderId);
  if (index === -1) {
    return positions.length > 0 ? positions[positions.length - 1] + 1 : 1;
  }
  if (index === 0) {
    return positions[0] - 1;
  }
  return (positions[index - 1] + positions[index]) / 2;
}

/** True when the pinned `folderId` already sits right before `beforeFolderId` (or last, for `null`). */
function isAlreadyBefore(pinned: DrivePinnedFolder[], folderId: string, beforeFolderId: string | null): boolean {
  const ordered = sortPinned(pinned);
  const index = ordered.findIndex((entry) => entry.folder.id === folderId);
  if (index === -1) {
    return false;
  }
  const next = ordered[index + 1];
  if (beforeFolderId === null) {
    return next === undefined;
  }
  return next?.folder.id === beforeFolderId;
}

function sortPinned(pinned: DrivePinnedFolder[]): DrivePinnedFolder[] {
  return pinned
    .map((entry, index) => ({ entry, position: positionOf(entry, index) }))
    .sort((a, b) => a.position - b.position)
    .map(({ entry }) => entry);
}

function withPinned(pinned: DrivePinnedFolder[], entry: DrivePinnedFolder): DrivePinnedFolder[] {
  return sortPinned([...pinned.filter((item) => item.folder.id !== entry.folder.id), entry]);
}

function placeholderFolder(folder: { id: string; name: string }, position: number): DriveFolder {
  const now = new Date().toISOString();
  return {
    created_at: now,
    id: folder.id,
    name: folder.name,
    parent_id: null,
    pin_position: position,
    updated_at: now,
  };
}
