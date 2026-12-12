import type { DriveApi, DriveUploadSkipped } from "../../api/drive";
import type { UploadSelection } from "./folderUpload";

const GITIGNORE = ".gitignore";
/** Same cap as the engine (`MAX_GITIGNORE_BYTES`): a bigger `.gitignore` is not read. */
const MAX_GITIGNORE_BYTES = 1024 * 1024;

/**
 * Drops developer bulk (`node_modules`, `.git`, Python environments, build output, caches) and `.gitignore`d paths
 * from a picked folder. The engine decides (`POST /drive/upload-plan`); a selection with no folders goes through as is.
 */
export async function withoutDeveloperFiles(
  api: DriveApi,
  selection: UploadSelection,
): Promise<{ selection: UploadSelection; skipped: DriveUploadSkipped[] }> {
  if (!selection.files.some((entry) => entry.relativePath.includes("/"))) {
    return { selection, skipped: [] };
  }

  const gitignores: Record<string, string> = {};
  for (const entry of selection.files) {
    // A `.gitignore` only the engine can read (`localPath`, a long Windows path) is not sent: its rules don't apply.
    if (baseName(entry.relativePath) === GITIGNORE && entry.file && entry.file.size <= MAX_GITIGNORE_BYTES) {
      gitignores[entry.relativePath] = await entry.file.text();
    }
  }
  const plan = await api.planUpload({ gitignores, paths: selection.files.map((entry) => entry.relativePath) });
  if (plan.skipped.length === 0) {
    return { selection, skipped: [] };
  }

  const skippedFolders = plan.skipped.map((entry) => entry.path);
  return {
    selection: {
      ...selection,
      directories: selection.directories.filter((directory) => !isInside(directory, skippedFolders)),
      files: plan.kept.flatMap((index) => selection.files[index] ?? []),
      // An entry the browser could not read inside a skipped folder (often a deep `node_modules` path) is no failure.
      unreadable: selection.unreadable?.filter((entry) => !isInside(entry.relativePath, skippedFolders)),
    },
    skipped: plan.skipped,
  };
}

function isInside(path: string, roots: string[]): boolean {
  return roots.some((root) => path === root || path.startsWith(`${root}/`));
}

function baseName(path: string): string {
  return path.slice(path.lastIndexOf("/") + 1);
}
