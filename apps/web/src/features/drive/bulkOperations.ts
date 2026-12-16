import type { DriveApi } from "../../api/drive";
import { downloadAssets } from "../downloads/assetDownloads";
import { settleDeletes } from "../trash/undoableDelete";
import type { DriveEntry, DriveEntryKind } from "./driveModel";

/** Moves entries to trash one by one and reports which ids moved (for a partial-failure undo). */
export function trashDriveEntries(
  api: DriveApi,
  entries: DriveEntry[],
): Promise<{ failed: number; trashedIds: string[] }> {
  const byId = new Map(entries.map((entry) => [entry.id, entry]));

  return settleDeletes(Array.from(byId.keys()), (id) =>
    byId.get(id)?.kind === "folder" ? api.deleteFolder(id) : api.deleteAsset(id),
  );
}

export function downloadableDriveEntries(entries: DriveEntry[]): DriveEntry[] {
  return entries.filter((entry) => entry.kind === "asset");
}

export function downloadDriveEntries(api: DriveApi, entries: DriveEntry[]): void {
  void downloadAssets(
    downloadableDriveEntries(entries).map((entry) => ({
      href: api.downloadUrl(entry.id),
      id: entry.id,
      name: entry.name,
      sizeBytes: entry.sizeBytes,
    })),
  );
}

export type MoveTarget = { id: string; kind: DriveEntryKind };

/** Moves each entry on its own so a partial failure still reports what moved. */
export async function settleMoves<T extends MoveTarget>(
  api: DriveApi,
  items: T[],
  targetFolderId: string | null,
): Promise<{ errors: unknown[]; moved: T[] }> {
  const results = await Promise.allSettled(
    items.map((item) =>
      item.kind === "folder"
        ? api.moveFolder({ folderId: item.id, parentId: targetFolderId })
        : api.moveAsset({ assetId: item.id, folderId: targetFolderId }),
    ),
  );
  return {
    errors: results.flatMap((result) => (result.status === "rejected" ? [result.reason] : [])),
    moved: items.filter((_, index) => results[index].status === "fulfilled"),
  };
}
