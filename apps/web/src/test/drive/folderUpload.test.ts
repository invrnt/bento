import { describe, expect, it, vi } from "vitest";
import { ApiError } from "../../api/client";
import type { DriveApi, DriveAsset, DriveFolder, DriveItemsResponse } from "../../api/drive";
import { selectionFromDataTransfer, selectionFromFiles, uploadSelection } from "../../features/drive/folderUpload";
import { explorerApiFakes } from "./explorerApiFakes";

describe("folder upload", () => {
  it("keeps the full relative hierarchy from a folder picker", () => {
    const cover = relativeFile("cover.jpg", "Proyecto/cover.jpg");
    const report = relativeFile("report.pdf", "Proyecto/Documentos/2026/report.pdf");

    expect(selectionFromFiles([report, cover])).toEqual({
      directories: ["Proyecto", "Proyecto/Documentos", "Proyecto/Documentos/2026"],
      files: [
        { file: cover, relativePath: "Proyecto/cover.jpg" },
        { file: report, relativePath: "Proyecto/Documentos/2026/report.pdf" },
      ],
    });
  });

  it("walks dropped directories and preserves empty folders", async () => {
    const photo = new File(["image"], "photo.jpg", { type: "image/jpeg" });
    const photoEntry = fileEntry(photo);
    const emptyEntry = directoryEntry("Vacía", [[]]);
    const albumEntry = directoryEntry("Álbum", [[photoEntry, emptyEntry], []]);
    const item = { kind: "file", webkitGetAsEntry: () => albumEntry } as unknown as DataTransferItem;
    const dataTransfer = { files: [], items: [item] } as unknown as DataTransfer;

    await expect(selectionFromDataTransfer(dataTransfer)).resolves.toEqual({
      directories: ["Álbum", "Álbum/Vacía"],
      files: [{ file: photo, relativePath: "Álbum/photo.jpg" }],
      unreadable: [],
    });
  });

  it("keeps uploading a dropped folder when one file can't be read", async () => {
    // Chromium can't read Windows paths over 260 characters and rejects with NotFoundError.
    const photo = new File(["image"], "photo.jpg", { type: "image/jpeg" });
    const longName = `${"Trabajo de Gestión del Valor Ganado ".repeat(6)}.pdf`;
    const unreadableEntry = {
      file: (_success: (value: File) => void, error?: (reason: DOMException) => void) =>
        error?.(new DOMException("A requested file or directory could not be found", "NotFoundError")),
      isDirectory: false,
      isFile: true,
      name: longName,
    };
    const semesterEntry = directoryEntry("Semestre 4", [[fileEntry(photo), unreadableEntry], []]);
    const item = { kind: "file", webkitGetAsEntry: () => semesterEntry } as unknown as DataTransferItem;
    const dataTransfer = { files: [], items: [item] } as unknown as DataTransfer;

    const selection = await selectionFromDataTransfer(dataTransfer);

    expect(selection.files).toEqual([{ file: photo, relativePath: "Semestre 4/photo.jpg" }]);
    expect(selection.unreadable?.map((failure) => failure.relativePath)).toEqual([`Semestre 4/${longName}`]);
    expect(selection.unreadable?.[0].error.message).toContain("260");

    const uploadFiles = vi.fn(async () => [asset("asset_photo", "folder_Semestre 4")]);
    const summary = await uploadSelection({ api: driveApiMock({ uploadFiles }), destinationFolderId: null, selection });

    expect(uploadFiles).toHaveBeenCalledTimes(1);
    expect(summary.uploaded).toBe(1);
    expect(summary.failures.map((failure) => failure.relativePath)).toEqual([`Semestre 4/${longName}`]);
  });

  it("on the desktop, has the engine read a dropped file the web view can't", async () => {
    const photo = new File(["image"], "photo.jpg", { type: "image/jpeg" });
    const longName = "Trabajo__Ejercicios_EVM.pdf";
    const unreadableEntry = {
      file: (_success: (value: File) => void, error?: (reason: DOMException) => void) =>
        error?.(new DOMException("A requested file or directory could not be found", "NotFoundError")),
      isDirectory: false,
      isFile: true,
      name: longName,
    };
    const projectEntry = directoryEntry("Gestión de Proyectos", [[unreadableEntry], []]);
    const semesterEntry = directoryEntry("Semestre 4", [[fileEntry(photo), projectEntry], []]);
    const semesterFile = new File([], "Semestre 4");
    const item = {
      getAsFile: () => semesterFile,
      kind: "file",
      webkitGetAsEntry: () => semesterEntry,
    } as unknown as DataTransferItem;
    const dataTransfer = { files: [], items: [item] } as unknown as DataTransfer;
    const root = "C:\\Users\\grisa\\OneDrive - UNIR\\Ingeniería Informática\\Semestre 4";
    const pathForFile = vi.fn((file: File) => (file === semesterFile ? root : ""));

    const selection = await selectionFromDataTransfer(dataTransfer, { pathForFile });

    const localPath = `${root}\\Gestión de Proyectos\\${longName}`;
    expect(selection.unreadable).toEqual([]);
    expect(selection.files).toContainEqual({ localPath, relativePath: `Semestre 4/Gestión de Proyectos/${longName}` });

    const uploadFiles = vi.fn(async () => [asset("asset_photo", "folder_Semestre 4")]);
    const uploadLocalFile = vi.fn(async () => asset("asset_long", "folder_Gestión de Proyectos"));
    const summary = await uploadSelection({
      api: driveApiMock({ uploadFiles, uploadLocalFile }),
      destinationFolderId: null,
      selection,
    });

    expect(uploadLocalFile).toHaveBeenCalledWith({ folderId: "folder_Gestión de Proyectos", path: localPath });
    expect(summary).toEqual({ failures: [], skippedDuplicates: 0, uploaded: 2 });
  });

  it("retries a picked file through the engine only when the page couldn't send it", async () => {
    const unreadable = relativeFile("largo.pdf", "Semestre 5/largo.pdf");
    const refused = relativeFile("otro.pdf", "Semestre 5/otro.pdf");
    const pathForFile = (file: File) => `C:\\Semestre 5\\${file.name}`;
    const uploadFiles = vi.fn(async ({ files }: { files: File[] }) => {
      if (files[0] === unreadable) {
        throw new TypeError("Failed to fetch");
      }
      throw new ApiError("Folder not found", 404, null);
    });
    const uploadLocalFile = vi.fn(async () => asset("asset_long", "folder_Semestre 5"));

    const summary = await uploadSelection({
      api: driveApiMock({ uploadFiles, uploadLocalFile }),
      concurrency: 1,
      destinationFolderId: null,
      selection: selectionFromFiles([unreadable, refused], { pathForFile }),
    });

    expect(uploadLocalFile).toHaveBeenCalledTimes(1);
    expect(uploadLocalFile).toHaveBeenCalledWith({ folderId: "folder_Semestre 5", path: "C:\\Semestre 5\\largo.pdf" });
    expect(summary.uploaded).toBe(1);
    expect(summary.failures.map((failure) => failure.relativePath)).toEqual(["Semestre 5/otro.pdf"]);
  });

  it("reuses existing folders and creates nested folders before uploading", async () => {
    const existing = folder("folder_project", "Proyecto", null);
    const created = folder("folder_docs", "Documentos", existing.id);
    const uploadedAsset = asset("asset_report", created.id);
    const listItems = vi.fn(
      async ({ folderId }: { folderId: string | null }): Promise<DriveItemsResponse> => ({
        breadcrumbs: [],
        items: folderId === null ? [{ folder: existing, type: "folder" }] : [],
        next_cursor: null,
      }),
    );
    const createFolder = vi.fn(async () => created);
    const uploadFiles = vi.fn(async () => [uploadedAsset]);
    const progress = vi.fn();
    const api = driveApiMock({ createFolder, listItems, uploadFiles });
    const report = relativeFile("report.pdf", "Proyecto/Documentos/report.pdf");

    const summary = await uploadSelection({
      api,
      destinationFolderId: null,
      onProgress: progress,
      selection: selectionFromFiles([report]),
    });

    expect(createFolder).toHaveBeenCalledTimes(1);
    expect(createFolder).toHaveBeenCalledWith({ name: "Documentos", parentId: existing.id });
    expect(uploadFiles).toHaveBeenCalledWith({ files: [report], folderId: created.id });
    expect(progress).toHaveBeenLastCalledWith(expect.objectContaining({ completedFiles: 1, totalFiles: 1 }));
    expect(summary).toEqual({ failures: [], skippedDuplicates: 0, uploaded: 1 });
  });

  it("continues after individual upload failures and reports duplicate files", async () => {
    const first = new File(["one"], "one.txt", { type: "text/plain" });
    const second = new File(["two"], "two.txt", { type: "text/plain" });
    const uploadFiles = vi
      .fn()
      .mockResolvedValueOnce([{ ...asset("asset_existing", "somewhere_else"), duplicate: true }])
      .mockRejectedValueOnce(new Error("network unavailable"));
    const api = driveApiMock({ uploadFiles });

    const summary = await uploadSelection({
      api,
      concurrency: 1,
      destinationFolderId: null,
      selection: selectionFromFiles([first, second]),
    });

    expect(summary.uploaded).toBe(0);
    expect(summary.skippedDuplicates).toBe(1);
    expect(summary.failures).toHaveLength(1);
    expect(summary.failures[0].relativePath).toBe("two.txt");
  });
});

function relativeFile(name: string, relativePath: string): File {
  const file = new File([name], name);
  Object.defineProperty(file, "webkitRelativePath", { configurable: true, value: relativePath });
  return file;
}

function fileEntry(file: File) {
  return {
    file: (success: (value: File) => void) => success(file),
    isDirectory: false,
    isFile: true,
    name: file.name,
  };
}

function directoryEntry(name: string, batches: unknown[][]) {
  let index = 0;
  return {
    createReader: () => ({
      readEntries: (success: (entries: unknown[]) => void) => success(batches[index++] ?? []),
    }),
    isDirectory: true,
    isFile: false,
    name,
  };
}

function folder(id: string, name: string, parentId: string | null): DriveFolder {
  return {
    created_at: "2026-01-01T00:00:00Z",
    id,
    name,
    parent_id: parentId,
    updated_at: "2026-01-01T00:00:00Z",
  };
}

function asset(id: string, folderId: string | null): DriveAsset {
  return {
    created_at: "2026-01-01T00:00:00Z",
    favorite: false,
    filename: "report.pdf",
    folder_id: folderId,
    id,
    kind: "document",
    mime_type: "application/pdf",
    mode: "drive",
    processing_state: "blob_stored",
    sha256: "abc",
    size_bytes: 10,
    updated_at: "2026-01-01T00:00:00Z",
  };
}

function driveApiMock(overrides: Partial<DriveApi> = {}): DriveApi {
  return {
    createFolder: vi.fn(async ({ name, parentId }) => folder(`folder_${name}`, name, parentId)),
    deleteAsset: vi.fn(),
    deleteFolder: vi.fn(),
    downloadUrl: vi.fn(),
    listItems: vi.fn(async () => ({ breadcrumbs: [], items: [], next_cursor: null })),
    moveAsset: vi.fn(),
    moveFolder: vi.fn(),
    ...explorerApiFakes(),
    previewUrl: vi.fn(),
    renameAsset: vi.fn(),
    renameFolder: vi.fn(),
    search: vi.fn(),
    thumbnailUrl: vi.fn(),
    uploadFiles: vi.fn(async () => []),
    ...overrides,
  };
}
