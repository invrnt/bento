import { vi } from "vitest";

import type { DriveApi, DriveFolder } from "../../api/drive";

const pinned: DriveFolder = {
  created_at: "2026-01-01T00:00:00Z",
  id: "folder_pinned",
  name: "Fijada",
  parent_id: null,
  pin_position: 1,
  updated_at: "2026-01-01T00:00:00Z",
};

/** The Drive explorer endpoints (pins, quick access, path resolution, upload plan) with empty defaults, for `DriveApi` fakes. */
export function explorerApiFakes(): Pick<
  DriveApi,
  "pinFolder" | "planUpload" | "quickAccess" | "resolvePath" | "unpinFolder"
> {
  return {
    pinFolder: vi.fn(async ({ folderId, position }) => ({ ...pinned, id: folderId, pin_position: position ?? 1 })),
    planUpload: vi.fn(async ({ paths }: { paths: string[] }) => ({
      kept: paths.map((_, index) => index),
      skipped: [],
    })),
    quickAccess: vi.fn(async () => ({ pinned: [], recent: [], starred: [] })),
    resolvePath: vi.fn(async (path: string) => ({ folder: null, kind: "folder", path })),
    unpinFolder: vi.fn(async (folderId: string) => ({ ...pinned, id: folderId, pin_position: null })),
  };
}
