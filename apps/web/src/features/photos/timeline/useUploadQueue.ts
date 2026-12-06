import { useCallback, useRef, useState } from "react";

import type { PhotoAsset, PhotosApi } from "../../../api/photos";

export type UploadStatus = "queued" | "uploading" | "done" | "duplicate" | "failed";

export type UploadItem = {
  asset: PhotoAsset | null;
  id: string;
  name: string;
  status: UploadStatus;
};

export type UploadQueue = {
  add: (files: File[]) => void;
  clear: () => void;
  items: UploadItem[];
  retryFailed: () => void;
};

const concurrency = 2;
/** A returned asset created this long before its upload began was already in Bento. */
const duplicateSlackMs = 5000;

export function isMediaFile(file: File): boolean {
  return (
    file.type.startsWith("image/") ||
    file.type.startsWith("video/") ||
    /\.(heic|heif|dng|raw|cr2|nef|arw|mkv|mov)$/i.test(file.name)
  );
}

/**
 * Upload tray state: files go through `api.uploadPhoto` two at a time; a
 * duplicate is reported when the server hands back an existing asset.
 * `onSettled` runs once the queue drains, so the timeline refreshes calmly.
 */
export function useUploadQueue(api: PhotosApi, onSettled: (uploaded: PhotoAsset[]) => void): UploadQueue {
  const [items, setItems] = useState<UploadItem[]>([]);
  // The ref is the source of truth (no side effects inside state updaters); state mirrors it.
  const queue = useRef<UploadItem[]>([]);
  const files = useRef(new Map<string, File>());
  const active = useRef(0);
  const settled = useRef<PhotoAsset[]>([]);
  const sequence = useRef(0);
  const onSettledRef = useRef(onSettled);
  onSettledRef.current = onSettled;

  const commit = useCallback((next: UploadItem[]) => {
    queue.current = next;
    setItems(next);
  }, []);

  const update = useCallback(
    (id: string, patch: Partial<UploadItem>) => {
      commit(queue.current.map((item) => (item.id === id ? { ...item, ...patch } : item)));
    },
    [commit],
  );

  const pump = useCallback(() => {
    while (active.current < concurrency) {
      const item = queue.current.find((candidate) => candidate.status === "queued");
      const file = item ? files.current.get(item.id) : undefined;
      if (!item || !file) break;
      active.current += 1;
      update(item.id, { status: "uploading" });
      const startedAt = Date.now();
      api
        .uploadPhoto(file)
        .then((asset) => {
          const created = Date.parse(asset.created_at);
          const duplicate = Number.isFinite(created) && created < startedAt - duplicateSlackMs;
          settled.current.push(asset);
          files.current.delete(item.id);
          update(item.id, { asset, status: duplicate ? "duplicate" : "done" });
        })
        .catch(() => update(item.id, { status: "failed" }))
        .finally(() => {
          active.current -= 1;
          pump();
          const busy = queue.current.some((entry) => entry.status === "queued" || entry.status === "uploading");
          if (!busy && settled.current.length > 0) {
            const uploaded = settled.current;
            settled.current = [];
            onSettledRef.current(uploaded);
          }
        });
    }
  }, [api, update]);

  const add = useCallback(
    (incoming: File[]) => {
      const next = incoming.filter(isMediaFile).map((file): UploadItem => {
        sequence.current += 1;
        const id = `upload-${sequence.current}`;
        files.current.set(id, file);
        return { asset: null, id, name: file.name, status: "queued" };
      });
      if (next.length === 0) return;
      commit([...queue.current, ...next]);
      pump();
    },
    [commit, pump],
  );

  const retryFailed = useCallback(() => {
    commit(queue.current.map((item) => (item.status === "failed" ? { ...item, status: "queued" } : item)));
    pump();
  }, [commit, pump]);

  const clear = useCallback(() => {
    const keep = queue.current.filter((item) => item.status === "queued" || item.status === "uploading");
    for (const item of queue.current) {
      if (!keep.includes(item)) files.current.delete(item.id);
    }
    commit(keep);
  }, [commit]);

  return { add, clear, items, retryFailed };
}
