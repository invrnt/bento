import { ApiError } from "../../api/client";
import type { DriveApi, DriveAsset, DriveFolder, DriveUploadSkipped } from "../../api/drive";
import { t } from "../../i18n/dictionary";

/**
 * A file to upload: read by the page (`file`) or, on the desktop, by the engine from its local path
 * (`localPath`). The web view can't read some files the engine can, such as Windows paths over 260 characters.
 */
export type UploadFileEntry = {
  file?: File;
  localPath?: string;
  relativePath: string;
};

export type LocalPathOptions = {
  /** Desktop bridge: the local path of a dropped or picked File, or "" when it has none. */
  pathForFile?: (file: File) => string;
};

export type UploadSelection = {
  directories: string[];
  files: UploadFileEntry[];
  /** Entries the browser listed but couldn't read (e.g. Windows paths over 260 characters). */
  unreadable?: UploadFailure[];
};

export type UploadPhase = "preparing" | "uploading";

export type UploadProgress = {
  completedFiles: number;
  currentPath: string | null;
  phase: UploadPhase;
  totalDirectories: number;
  totalFiles: number;
};

export type UploadFailure = {
  error: Error;
  relativePath: string;
};

export type UploadSummary = {
  /** Developer folders and `.gitignore`d paths left out of a folder upload. */
  excluded?: DriveUploadSkipped[];
  failures: UploadFailure[];
  skippedDuplicates: number;
  uploaded: number;
};

type FileSystemEntryLike = {
  isDirectory: boolean;
  isFile: boolean;
  name: string;
};

type FileSystemFileEntryLike = FileSystemEntryLike & {
  file: (success: (file: File) => void, error?: (error: DOMException) => void) => void;
};

type FileSystemDirectoryEntryLike = FileSystemEntryLike & {
  createReader: () => {
    readEntries: (success: (entries: FileSystemEntryLike[]) => void, error?: (error: DOMException) => void) => void;
  };
};

type EntryDataTransferItem = DataTransferItem & {
  getAsEntry?: () => FileSystemEntryLike | null;
  webkitGetAsEntry?: () => FileSystemEntryLike | null;
};

export async function selectionFromDataTransfer(
  dataTransfer: DataTransfer,
  options: LocalPathOptions = {},
): Promise<UploadSelection> {
  // Entries and local paths must be taken now: the DataTransfer is emptied once the drop handler awaits.
  const roots = Array.from(dataTransfer.items ?? [])
    .filter((item) => item.kind === "file")
    .map((item) => ({ entry: entryFromDataTransferItem(item), localPath: localPathOf(item.getAsFile?.(), options) }))
    .filter((root): root is { entry: FileSystemEntryLike; localPath: string | null } => root.entry !== null);

  if (roots.length === 0) {
    return selectionFromFiles(Array.from(dataTransfer.files ?? []), options);
  }

  const directories = new Set<string>();
  const files: UploadFileEntry[] = [];
  const unreadable: UploadFailure[] = [];

  for (const root of roots) {
    await walkEntry(root.entry, "", root.localPath, directories, files, unreadable);
  }

  return { ...normalizedSelection(directories, files), unreadable };
}

export function selectionFromFiles(files: File[], options: LocalPathOptions = {}): UploadSelection {
  const directories = new Set<string>();
  const entries = files.map((file): UploadFileEntry => {
    const browserPath = "webkitRelativePath" in file ? file.webkitRelativePath : "";
    const relativePath = normalizeRelativePath(browserPath || file.name);
    addParentDirectories(relativePath, directories);
    const localPath = localPathOf(file, options);
    return localPath ? { file, localPath, relativePath } : { file, relativePath };
  });

  return normalizedSelection(directories, entries);
}

export async function uploadSelection(input: {
  api: DriveApi;
  concurrency?: number;
  destinationFolderId: string | null;
  onProgress?: (progress: UploadProgress) => void;
  selection: UploadSelection;
}): Promise<UploadSummary> {
  const { api, destinationFolderId, onProgress, selection } = input;
  const concurrency = Math.max(1, Math.min(input.concurrency ?? 3, 5));
  const directories = allDirectories(selection);
  const folderIds = new Map<string, string | null>([["", destinationFolderId]]);
  const childFolderCache = new Map<string, DriveFolder[]>();

  onProgress?.({
    completedFiles: 0,
    currentPath: null,
    phase: "preparing",
    totalDirectories: directories.length,
    totalFiles: selection.files.length,
  });

  for (const directory of directories) {
    const parts = splitPath(directory);
    const name = parts.at(-1);
    const parentPath = parts.slice(0, -1).join("/");
    const parentId = folderIds.get(parentPath);

    if (!name || parentId === undefined) {
      throw new Error(`Invalid folder path: ${directory}`);
    }

    const siblings = await listChildFolders(api, parentId, childFolderCache);
    let folder = siblings.find((candidate) => candidate.name === name);
    if (!folder) {
      folder = await api.createFolder({ name, parentId });
      siblings.push(folder);
    }
    folderIds.set(directory, folder.id);
  }

  const failures: UploadFailure[] = [...(selection.unreadable ?? [])];
  let completedFiles = 0;
  let skippedDuplicates = 0;
  let uploaded = 0;
  let nextIndex = 0;

  async function worker() {
    while (nextIndex < selection.files.length) {
      const index = nextIndex;
      nextIndex += 1;
      const entry = selection.files[index];
      const parentPath = splitPath(entry.relativePath).slice(0, -1).join("/");
      const targetFolderId = folderIds.get(parentPath);

      onProgress?.({
        completedFiles,
        currentPath: entry.relativePath,
        phase: "uploading",
        totalDirectories: directories.length,
        totalFiles: selection.files.length,
      });

      try {
        if (targetFolderId === undefined) {
          throw new Error(`Missing destination folder for ${entry.relativePath}`);
        }
        const asset = await uploadEntry(api, entry, targetFolderId);
        if (isDuplicateOutsideDestination(asset, targetFolderId)) {
          skippedDuplicates += 1;
        } else {
          uploaded += 1;
        }
      } catch (error) {
        failures.push({ error: asError(error), relativePath: entry.relativePath });
      } finally {
        completedFiles += 1;
        onProgress?.({
          completedFiles,
          currentPath: entry.relativePath,
          phase: "uploading",
          totalDirectories: directories.length,
          totalFiles: selection.files.length,
        });
      }
    }
  }

  await Promise.all(Array.from({ length: Math.min(concurrency, selection.files.length) }, () => worker()));
  return { failures, skippedDuplicates, uploaded };
}

/** Uploads through the page; on the desktop falls back to the engine reading the local path. */
async function uploadEntry(api: DriveApi, entry: UploadFileEntry, folderId: string | null): Promise<DriveAsset> {
  const local = entry.localPath && api.uploadLocalFile ? { path: entry.localPath, upload: api.uploadLocalFile } : null;
  if (!entry.file) {
    if (!local) {
      throw new Error(t("drive.upload.unreadableFile"));
    }
    return local.upload({ folderId, path: local.path });
  }
  try {
    const [asset] = await api.uploadFiles({ files: [entry.file], folderId });
    return asset;
  } catch (error) {
    // An engine answer (ApiError) is final; a failure before it (the page couldn't read the file) gets one
    // more try with the engine reading it from disk.
    if (!local || error instanceof ApiError) {
      throw error;
    }
    return local.upload({ folderId, path: local.path });
  }
}

function localPathOf(file: File | null | undefined, options: LocalPathOptions): string | null {
  if (!file || !options.pathForFile) {
    return null;
  }
  try {
    return options.pathForFile(file) || null;
  } catch {
    return null;
  }
}

/** Joins a child name onto a local path with that path's own separator (`\` on Windows). */
function childLocalPath(parent: string | null, name: string): string | null {
  if (!parent) {
    return null;
  }
  const separator = parent.includes("\\") ? "\\" : "/";
  return parent.endsWith(separator) ? `${parent}${name}` : `${parent}${separator}${name}`;
}

function entryFromDataTransferItem(item: DataTransferItem): FileSystemEntryLike | null {
  const compatibleItem = item as EntryDataTransferItem;
  return compatibleItem.getAsEntry?.() ?? compatibleItem.webkitGetAsEntry?.() ?? null;
}

async function walkEntry(
  entry: FileSystemEntryLike,
  parentPath: string,
  localPath: string | null,
  directories: Set<string>,
  files: UploadFileEntry[],
  unreadable: UploadFailure[],
): Promise<void> {
  const relativePath = normalizeRelativePath(parentPath ? `${parentPath}/${entry.name}` : entry.name);

  // One unreadable entry (a path over Windows' 260-character limit, a cloud-only file that
  // can't be fetched) must not abort the whole folder: record it and keep walking.
  if (entry.isFile) {
    try {
      const file = await fileFromEntry(entry as FileSystemFileEntryLike);
      files.push({ file, relativePath });
    } catch (error) {
      if (localPath) {
        // The desktop engine reads it from disk instead (no 260-character limit there).
        files.push({ localPath, relativePath });
      } else {
        unreadable.push({ error: asError(error), relativePath });
      }
    }
    return;
  }

  if (!entry.isDirectory) {
    return;
  }

  directories.add(relativePath);
  let children: FileSystemEntryLike[];
  try {
    children = await entriesFromDirectory(entry as FileSystemDirectoryEntryLike);
  } catch (error) {
    unreadable.push({ error: asError(error), relativePath });
    return;
  }
  for (const child of children) {
    await walkEntry(child, relativePath, childLocalPath(localPath, child.name), directories, files, unreadable);
  }
}

function fileFromEntry(entry: FileSystemFileEntryLike): Promise<File> {
  return new Promise((resolve, reject) => entry.file(resolve, reject));
}

async function entriesFromDirectory(entry: FileSystemDirectoryEntryLike): Promise<FileSystemEntryLike[]> {
  const reader = entry.createReader();
  const entries: FileSystemEntryLike[] = [];

  while (true) {
    const batch = await new Promise<FileSystemEntryLike[]>((resolve, reject) => reader.readEntries(resolve, reject));
    if (batch.length === 0) {
      return entries;
    }
    entries.push(...batch);
  }
}

function normalizedSelection(directories: Set<string>, files: UploadFileEntry[]): UploadSelection {
  return {
    directories: Array.from(directories).sort(comparePaths),
    files: files.sort((left, right) => left.relativePath.localeCompare(right.relativePath, "es")),
  };
}

function allDirectories(selection: UploadSelection): string[] {
  const directories = new Set(selection.directories.map(normalizeRelativePath));
  for (const entry of selection.files) {
    addParentDirectories(entry.relativePath, directories);
  }
  return Array.from(directories).filter(Boolean).sort(comparePaths);
}

function addParentDirectories(path: string, directories: Set<string>) {
  const parts = splitPath(path).slice(0, -1);
  for (let index = 1; index <= parts.length; index += 1) {
    directories.add(parts.slice(0, index).join("/"));
  }
}

function normalizeRelativePath(path: string): string {
  const parts = path
    .replaceAll("\\", "/")
    .split("/")
    .filter((part) => part && part !== ".");
  if (parts.some((part) => part === "..")) {
    throw new Error("Parent path segments are not allowed");
  }
  return parts.join("/");
}

function splitPath(path: string): string[] {
  return normalizeRelativePath(path).split("/").filter(Boolean);
}

function comparePaths(left: string, right: string): number {
  const depthDifference = splitPath(left).length - splitPath(right).length;
  return depthDifference || left.localeCompare(right, "es");
}

async function listChildFolders(
  api: DriveApi,
  parentId: string | null,
  cache: Map<string, DriveFolder[]>,
): Promise<DriveFolder[]> {
  const cacheKey = parentId ?? "__root__";
  const cached = cache.get(cacheKey);
  if (cached) {
    return cached;
  }

  const folders: DriveFolder[] = [];
  let cursor: string | null = null;
  do {
    const page = await api.listItems({ cursor, folderId: parentId, limit: 100 });
    folders.push(...page.items.filter((item) => item.type === "folder").map((item) => item.folder));
    cursor = page.next_cursor;
  } while (cursor);

  cache.set(cacheKey, folders);
  return folders;
}

function isDuplicateOutsideDestination(asset: DriveAsset | undefined, folderId: string | null): boolean {
  return Boolean(asset?.duplicate && asset.folder_id !== folderId);
}

function asError(error: unknown): Error {
  // Chromium reports unreadable local files as NotFoundError/NotReadableError with an opaque
  // English message ("A requested file or directory could not be found…"); explain it instead.
  if (isUnreadableFileError(error)) {
    return new Error(t("drive.upload.unreadableFile"));
  }
  return error instanceof Error ? error : new Error(String(error));
}

function isUnreadableFileError(error: unknown): boolean {
  const name = typeof error === "object" && error !== null ? (error as { name?: unknown }).name : undefined;
  return name === "NotFoundError" || name === "NotReadableError";
}
