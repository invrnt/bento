import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { DriveApi, DriveAsset, DriveFolder, DriveItemsResponse } from "../../api/drive";
import { clearToasts, ToastViewport } from "../../components/Toast";
import { DriveBrowser } from "../../features/drive/DriveBrowser";
import { nextIndex } from "../../features/drive/useDriveKeyboard";
import { explorerApiFakes } from "./explorerApiFakes";

const folder: DriveFolder = {
  created_at: "2026-01-01T00:00:00Z",
  id: "folder_docs",
  name: "Documentos",
  parent_id: null,
  updated_at: "2026-01-01T00:00:00Z",
};

const invoice: DriveAsset = {
  created_at: "2026-01-01T00:00:00Z",
  favorite: false,
  filename: "factura.pdf",
  folder_id: null,
  id: "asset_invoice",
  kind: "document",
  mime_type: "application/pdf",
  mode: "drive",
  processing_state: "indexed",
  sha256: "abc",
  size_bytes: 2048,
  updated_at: "2026-01-01T00:00:00Z",
};

const notes: DriveAsset = { ...invoice, filename: "notas.txt", id: "asset_notes", mime_type: "text/plain" };

function createApi(overrides: Partial<DriveApi> = {}): DriveApi {
  return {
    createFolder: vi.fn(async ({ name, parentId }) => ({ ...folder, id: "folder_new", name, parent_id: parentId })),
    deleteAsset: vi.fn(async () => invoice),
    deleteFolder: vi.fn(async () => folder),
    downloadUrl: (assetId) => `/api/assets/${assetId}/download`,
    listItems: vi.fn(
      async ({ folderId }): Promise<DriveItemsResponse> =>
        folderId === folder.id
          ? { breadcrumbs: [{ folder_id: folder.id, name: folder.name }], items: [], next_cursor: null }
          : {
              breadcrumbs: [],
              items: [
                { folder, type: "folder" },
                { asset: invoice, type: "asset" },
                { asset: notes, type: "asset" },
              ],
              next_cursor: null,
            },
    ),
    moveAsset: vi.fn(async () => invoice),
    moveFolder: vi.fn(async () => folder),
    ...explorerApiFakes(),
    previewUrl: (assetId) => `/api/assets/${assetId}/preview`,
    renameAsset: vi.fn(async ({ name }) => ({ ...invoice, filename: name })),
    renameFolder: vi.fn(async ({ name }) => ({ ...folder, name })),
    search: vi.fn(async () => ({ facets: [], items: [], next_cursor: null })),
    thumbnailUrl: (assetId) => `/api/assets/${assetId}/thumbnail`,
    uploadFiles: vi.fn(async () => [invoice]),
    ...overrides,
  };
}

async function renderDrive(api: DriveApi = createApi()) {
  render(
    <>
      <DriveBrowser api={api} browserTabs />
      <ToastViewport />
    </>,
  );
  await screen.findByText("notas.txt");
  return api;
}

const entry = (name: string) => screen.getByRole("button", { name: `Abrir ${name}` });
const checkbox = (name: string) => screen.getByRole("checkbox", { name: new RegExp(`${name}$`) });
const press = (key: string, init: KeyboardEventInit = {}) =>
  fireEvent.keyDown(document.activeElement ?? document.body, { key, ...init });

describe("DriveBrowser keyboard", () => {
  afterEach(() => {
    act(() => clearToasts());
  });

  it("moves focus with arrows, Home/End and type-ahead", async () => {
    await renderDrive();

    press("ArrowRight");
    expect(entry("Documentos")).toHaveFocus();
    press("End");
    expect(entry("notas.txt")).toHaveFocus();
    press("Home");
    expect(entry("Documentos")).toHaveFocus();
    press("f");
    expect(entry("factura.pdf")).toHaveFocus();
    press("a");
    expect(entry("factura.pdf")).toHaveFocus();
    // A pause starts a new prefix.
    const now = Date.now();
    vi.spyOn(Date, "now").mockReturnValue(now + 2000);
    press("n");
    expect(entry("notas.txt")).toHaveFocus();
    vi.restoreAllMocks();
  });

  it("selects with Mod+A, Shift+arrows, Mod+click and Shift+click, and clears with Escape", async () => {
    await renderDrive();

    press("a", { ctrlKey: true });
    expect(checkbox("notas.txt")).toBeChecked();
    expect(checkbox("Documentos")).toBeChecked();
    press("Escape");
    expect(checkbox("notas.txt")).not.toBeChecked();

    entry("Documentos").focus();
    press("ArrowRight");
    press("ArrowRight", { shiftKey: true });
    expect(checkbox("factura.pdf")).toBeChecked();
    expect(checkbox("notas.txt")).toBeChecked();
    expect(checkbox("Documentos")).not.toBeChecked();
    press("Escape");

    fireEvent.click(entry("Documentos"), { ctrlKey: true });
    expect(checkbox("Documentos")).toBeChecked();
    fireEvent.click(entry("notas.txt"), { shiftKey: true });
    expect(checkbox("factura.pdf")).toBeChecked();
    expect(checkbox("notas.txt")).toBeChecked();
  });

  it("Shift+click on a checkbox checks the whole range from the last checkbox clicked", async () => {
    await renderDrive();

    fireEvent.click(checkbox("Documentos"));
    fireEvent.click(checkbox("notas.txt"), { shiftKey: true });
    expect(checkbox("Documentos")).toBeChecked();
    expect(checkbox("factura.pdf")).toBeChecked();
    expect(checkbox("notas.txt")).toBeChecked();

    // Shift+click on a checked box clears the range from the anchor.
    fireEvent.click(checkbox("factura.pdf"), { shiftKey: true });
    expect(checkbox("Documentos")).not.toBeChecked();
    expect(checkbox("factura.pdf")).not.toBeChecked();
    expect(checkbox("notas.txt")).toBeChecked();
  });

  it("Shift+click on an entry selects the range from the last checkbox clicked", async () => {
    await renderDrive();

    fireEvent.click(checkbox("notas.txt"));
    fireEvent.click(entry("Documentos"), { shiftKey: true });
    expect(checkbox("Documentos")).toBeChecked();
    expect(checkbox("factura.pdf")).toBeChecked();
    expect(checkbox("notas.txt")).toBeChecked();
  });

  it("renames with F2 and trashes with Delete", async () => {
    const api = await renderDrive();

    entry("factura.pdf").focus();
    press("F2");
    const input = await screen.findByLabelText("Nuevo nombre de factura.pdf");
    expect(input).toHaveValue("factura.pdf");
    fireEvent.keyDown(input, { key: "Escape" });
    await waitFor(() => expect(screen.queryByLabelText("Nuevo nombre de factura.pdf")).not.toBeInTheDocument());

    entry("notas.txt").focus();
    press("Delete");
    await waitFor(() => expect(api.deleteAsset).toHaveBeenCalledWith("asset_notes"));
  });

  it("cuts with Mod+X and pastes into another folder with Mod+V", async () => {
    const api = await renderDrive();

    entry("factura.pdf").focus();
    press("x", { ctrlKey: true });
    expect(await screen.findByText(/listo para mover/)).toBeInTheDocument();

    fireEvent.click(entry("Documentos"));
    await waitFor(() => expect(screen.queryByText("notas.txt")).not.toBeInTheDocument());
    press("v", { ctrlKey: true });

    await waitFor(() =>
      expect(api.moveAsset).toHaveBeenCalledWith({ assetId: "asset_invoice", folderId: "folder_docs" }),
    );
  });

  it("goes up a level with Alt+ArrowUp and opens the new-folder dialog with Shift+F", async () => {
    await renderDrive();

    fireEvent.click(entry("Documentos"));
    await waitFor(() => expect(screen.queryByText("notas.txt")).not.toBeInTheDocument());
    press("ArrowUp", { altKey: true });
    await waitFor(() => expect(entry("Documentos")).toHaveFocus());

    press("F", { shiftKey: true });
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
  });

  it("ignores shortcuts typed into the search field", async () => {
    await renderDrive();

    const search = screen.getByRole("searchbox");
    search.focus();
    press("a", { ctrlKey: true });
    press("F", { shiftKey: true });
    expect(checkbox("notas.txt")).not.toBeChecked();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});

describe("nextIndex", () => {
  it("follows grid columns and stops at the edges", () => {
    expect(nextIndex("ArrowDown", 0, 5, 3)).toBe(3);
    expect(nextIndex("ArrowDown", 2, 5, 3)).toBe(4);
    expect(nextIndex("ArrowDown", 4, 5, 3)).toBe(4);
    expect(nextIndex("ArrowUp", 4, 5, 3)).toBe(1);
    expect(nextIndex("ArrowUp", 1, 5, 3)).toBe(1);
    expect(nextIndex("ArrowRight", 4, 5, 3)).toBe(4);
    expect(nextIndex("ArrowLeft", -1, 5, 3)).toBe(0);
    expect(nextIndex("End", -1, 5, 3)).toBe(4);
    expect(nextIndex("Home", 3, 0, 3)).toBe(-1);
  });
});
