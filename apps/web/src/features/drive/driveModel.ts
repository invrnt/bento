import type { DriveAsset, DriveFolder, DriveItem, DriveSearchItem } from "../../api/drive";
import { absoluteApiPath } from "../../api/drive";
import { t } from "../../i18n/dictionary";
import { formatMessage } from "../../lib/format";

export type DriveEntryKind = "asset" | "folder";

export type DriveEntry = {
  asset?: DriveAsset;
  folder?: DriveFolder;
  id: string;
  /** Folders from a listing: live direct children. */
  itemCount?: number | null;
  kind: DriveEntryKind;
  mimeType?: string;
  name: string;
  /**
   * Search results: the folder that holds the entry (null is Root), for "Abrir ubicación". `undefined` in a folder
   * listing, where the open folder is the location, and for results whose folder the search did not report.
   */
  parentId?: string | null;
  processingState?: string | null;
  /** Search results: where the entry is and, when it was not found by a name, why it matched. */
  reason?: string;
  sizeBytes?: number;
  /** Search results: the space the entry is in, when the search said so. */
  spaceId?: string;
  thumbnailUrl?: string | null;
  updatedAt: string;
};

export function entryFromItem(item: DriveItem): DriveEntry {
  if (item.type === "folder") {
    const folder = item.folder;

    return {
      folder,
      id: folder.id,
      itemCount: item.item_count ?? null,
      kind: "folder",
      name: folder.name,
      updatedAt: folder.updated_at,
    };
  }

  const asset = item.asset;

  return {
    asset,
    id: asset.id,
    kind: "asset",
    mimeType: asset.mime_type,
    name: asset.filename,
    processingState: asset.processing_state,
    sizeBytes: asset.size_bytes,
    thumbnailUrl:
      asset.thumbnail_url && asset.processing_state !== "thumbnail_pending"
        ? absoluteApiPath(asset.thumbnail_url)
        : null,
    updatedAt: asset.updated_at,
  };
}

export function entryFromSearchItem(item: DriveSearchItem): DriveEntry {
  const parentId = item.folder_id;
  if (item.type === "folder") {
    return {
      id: item.id,
      kind: "folder",
      name: item.title,
      parentId,
      processingState: item.processing_state,
      reason: searchResultContext(item),
      ...(item.space_id ? { spaceId: item.space_id } : {}),
      thumbnailUrl: null,
      updatedAt: item.updated_at ?? "",
    };
  }

  return {
    id: item.asset_id ?? item.id,
    kind: "asset",
    mimeType: item.mime_type ?? undefined,
    name: item.title,
    parentId,
    processingState: item.processing_state,
    reason: searchResultContext(item),
    sizeBytes: item.size_bytes ?? undefined,
    ...(item.space_id ? { spaceId: item.space_id } : {}),
    thumbnailUrl: item.thumbnail_url ? absoluteApiPath(item.thumbnail_url) : null,
    updatedAt: item.updated_at ?? "",
  };
}

/**
 * The entries of a search response: one per file or folder (a PDF found by its name and by a text block is one file),
 * folders first like a folder listing, each group in the server's relevance order. Album hits are left out: an album
 * is not a Drive entry (`albumsFromSearchItems` lists them).
 */
export function entriesFromSearchItems(items: DriveSearchItem[]): DriveEntry[] {
  const seen = new Set<string>();
  const folders: DriveEntry[] = [];
  const files: DriveEntry[] = [];
  for (const item of items) {
    if (item.type !== "folder" && !item.asset_id) {
      continue;
    }
    const entry = entryFromSearchItem(item);
    const key = `${entry.kind}:${entry.id}`;
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    (entry.kind === "folder" ? folders : files).push(entry);
  }
  return [...folders, ...files];
}

/** The albums a search found by their title. */
export function albumsFromSearchItems(
  items: DriveSearchItem[],
): Array<{ id: string; spaceId?: string; title: string }> {
  return items
    .filter((item) => item.type === "album")
    .map((item) => ({ id: item.id, title: item.title, ...(item.space_id ? { spaceId: item.space_id } : {}) }));
}

/**
 * The line under a result's name: its folder and, when the name is not what matched, what did. Built from the
 * response's codes (`match_reasons`), not from its Spanish `reason` sentence, so it follows the app's language.
 */
export function searchResultContext(
  item: Pick<DriveSearchItem, "folder_id" | "folder_name" | "match_reasons" | "type">,
): string | undefined {
  const location =
    item.folder_id === undefined
      ? ""
      : item.folder_id === null
        ? t("drive.search.inRoot")
        : item.folder_name
          ? formatMessage("drive.search.inFolder", { folder: item.folder_name })
          : "";
  const reasons = item.match_reasons ?? [];
  const byName = reasons.includes("filename") || item.type === "folder";
  const match =
    reasons.includes("ocr_text") || reasons.includes("indexed_text")
      ? t("drive.search.match.text")
      : reasons.includes("semantic") && !byName
        ? t("drive.search.match.related")
        : "";
  return [location, match].filter(Boolean).join(" · ") || undefined;
}

export function isIndexingState(state: string | null | undefined): boolean {
  return Boolean(
    state &&
      !["indexed", "failed", "failed_partial"].includes(state) &&
      (state.endsWith("_pending") || state === "created" || state === "blob_stored" || state === "metadata_extracted"),
  );
}

export function isPartialFailureState(state: string | null | undefined): boolean {
  return state === "failed_partial";
}

/** Sizes use the shared, locale-aware formatter. */
export { formatBytes } from "../../lib/format";
