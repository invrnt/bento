import type { DriveApi, DriveBreadcrumb } from "../../api/drive";
import type { MessageKey } from "../../i18n/dictionary";
import { t } from "../../i18n/dictionary";
import type { QuickLookItem } from "../quicklook/quickLookModel";
import { quickLookKind } from "../quicklook/quickLookModel";
import type { DriveEntry } from "./driveModel";
import { formatBytes } from "./driveModel";
import type { FileTypeKind } from "./fileType";
import { getFileTypeKind } from "./fileType";
import type { MarqueeLayout } from "./marquee";

export type LayoutMode = "grid" | "list";

export const gridMarqueeLayout = {
  gap: 12,
  kind: "grid",
  minColumnWidth: 168,
  rowHeight: 204,
} as const satisfies MarqueeLayout;
export const listMarqueeLayout = { kind: "list", rowHeight: 56 } as const satisfies MarqueeLayout;

export const listColumns =
  "grid-cols-[1rem_minmax(0,1fr)_2rem] sm:grid-cols-[1rem_minmax(0,1fr)_8.5rem_5.5rem_2rem] lg:grid-cols-[1rem_minmax(0,1fr)_8.5rem_5.5rem_8rem_2rem]";

export type PendingAction =
  /** `parentId` (with its name for the dialog) creates inside another folder than the open one. */
  | { parentId?: string | null; parentName?: string; type: "create-folder" }
  | { entry: DriveEntry; type: "create-album" }
  | { entries: DriveEntry[]; type: "bulk-move" }
  | { entry: DriveEntry; type: "move" }
  | { entry: DriveEntry; type: "rename" };

export function movingEntries(action: PendingAction): DriveEntry[] | null {
  if (action.type === "move") {
    return [action.entry];
  }
  return action.type === "bulk-move" ? action.entries : null;
}

const kindLabels: Record<FileTypeKind, MessageKey> = {
  archive: "drive.kind.archive",
  audio: "drive.kind.audio",
  docx: "drive.kind.docx",
  folder: "drive.kind.folder",
  image: "drive.kind.image",
  other: "drive.kind.other",
  pdf: "drive.kind.pdf",
  presentation: "drive.kind.presentation",
  spreadsheet: "drive.kind.spreadsheet",
  text: "drive.kind.text",
  video: "drive.kind.video",
};

export function entryKindLabel(entry: DriveEntry): string {
  return t(kindLabels[getFileTypeKind(entry.kind, entry.name, entry.mimeType)]);
}

export function entryMeta(entry: DriveEntry): string {
  if (entry.kind === "folder") {
    return t("drive.item.folder");
  }

  return [entryKindLabel(entry), formatBytes(entry.sizeBytes)].filter(Boolean).join(" · ");
}

/** Selection key: folder and asset ids live in separate namespaces. */
export function entryKey(entry: DriveEntry): string {
  return `${entry.kind}:${entry.id}`;
}

export function driveQuickLookItem(api: DriveApi, entry: DriveEntry): QuickLookItem {
  return {
    downloadUrl: api.downloadUrl(entry.id),
    id: entry.id,
    kind: quickLookKind(entry.name, entry.mimeType),
    name: entry.name,
    posterUrl: entry.thumbnailUrl,
    previewUrl: api.previewUrl(entry.id),
    sizeBytes: entry.sizeBytes ?? null,
  };
}

export function openInNewTab(url: string) {
  window.open(url, "_blank", "noopener,noreferrer");
}

export function normalizeBreadcrumbs(items: DriveBreadcrumb[] | undefined, folderId: string | null): DriveBreadcrumb[] {
  if (items && items.length > 0) {
    return [{ folder_id: null, name: t("drive.root") }, ...items.filter((item) => item.folder_id !== null)];
  }

  return [
    { folder_id: null, name: t("drive.root") },
    ...(folderId ? [{ folder_id: folderId, name: t("drive.currentFolder") }] : []),
  ];
}

/** The folder ids of a breadcrumb trail, without Root. */
export function breadcrumbFolderIds(breadcrumbs: readonly DriveBreadcrumb[]): string[] {
  return breadcrumbs.flatMap((item) => (item.folder_id ? [item.folder_id] : []));
}
