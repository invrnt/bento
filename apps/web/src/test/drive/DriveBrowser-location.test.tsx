import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { DriveApi, DriveAsset, DriveFolder, DriveItemsResponse, DriveSearchItem } from "../../api/drive";
import { DriveBrowser } from "../../features/drive/DriveBrowser";
import { openDriveFolder, revealKeyFromHistory } from "../../features/drive/driveLocation";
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

const readme: DriveAsset = { ...invoice, filename: "README.md", folder_id: "folder_docs", id: "asset_readme" };
const notes: DriveAsset = { ...invoice, filename: "notas.txt", folder_id: "folder_docs", id: "asset_notes" };

function hit(overrides: Partial<DriveSearchItem>): DriveSearchItem {
  return {
    asset_id: null,
    id: "hit",
    processing_state: "indexed",
    reason: "nombre de archivo",
    score: 1,
    subtitle: null,
    thumbnail_url: null,
    title: "",
    type: "asset",
    ...overrides,
  };
}

function createApi(items: DriveSearchItem[]): DriveApi {
  return {
    createFolder: vi.fn(),
    deleteAsset: vi.fn(),
    deleteFolder: vi.fn(),
    downloadUrl: (assetId) => `/api/assets/${assetId}/download`,
    listItems: vi.fn(
      async ({ folderId }): Promise<DriveItemsResponse> =>
        folderId === "folder_docs"
          ? {
              breadcrumbs: [{ folder_id: "folder_docs", name: "Documentos" }],
              items: [
                { asset: notes, type: "asset" },
                { asset: readme, type: "asset" },
              ],
              next_cursor: null,
            }
          : {
              breadcrumbs: [],
              items: [
                { folder, type: "folder" },
                { asset: invoice, type: "asset" },
              ],
              next_cursor: null,
            },
    ),
    moveAsset: vi.fn(),
    moveFolder: vi.fn(),
    ...explorerApiFakes(),
    previewUrl: (assetId) => `/api/assets/${assetId}/preview`,
    renameAsset: vi.fn(),
    renameFolder: vi.fn(),
    search: vi.fn(async () => ({ facets: [], items, next_cursor: null })),
    thumbnailUrl: (assetId) => `/api/assets/${assetId}/thumbnail`,
    uploadFiles: vi.fn(),
  };
}

async function search(query: string) {
  fireEvent.change(screen.getByLabelText("Buscar en esta carpeta"), { target: { value: query } });
  fireEvent.click(screen.getByRole("button", { name: "Buscar" }));
}

async function entryMenu(name: string) {
  fireEvent.contextMenu(await screen.findByRole("button", { name: `Abrir ${name}` }));
  return screen.findByRole("menu", { name: `Acciones ${name}` });
}

describe("Abrir ubicación on Drive search results", () => {
  it("opens the folder that holds a result and selects it there", async () => {
    const api = createApi([hit({ asset_id: "asset_readme", folder_id: "folder_docs", title: "README.md" })]);
    const onNavigate = vi.fn();
    render(<DriveBrowser api={api} browserTabs onNavigate={onNavigate} />);
    await screen.findByText("factura.pdf");
    await search("readme");

    const menu = await entryMenu("README.md");
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Abrir ubicación del archivo" }));

    expect(onNavigate).toHaveBeenCalledWith("folder_docs", "asset:asset_readme");
    await screen.findByText("notas.txt");
    await waitFor(() => expect(screen.getByRole("checkbox", { name: "Deseleccionar README.md" })).toBeChecked());
    expect(screen.getByRole("checkbox", { name: "Seleccionar notas.txt" })).not.toBeChecked();
    await waitFor(() => expect(screen.getByRole("button", { name: "Abrir README.md" })).toHaveFocus());
    expect(screen.getByLabelText("Buscar en esta carpeta")).toHaveValue("");
  });

  it("stays in the open folder when the result is already there", async () => {
    const api = createApi([hit({ asset_id: "asset_invoice", folder_id: null, title: "factura.pdf" })]);
    const onNavigate = vi.fn();
    render(<DriveBrowser api={api} browserTabs onNavigate={onNavigate} />);
    await screen.findByRole("button", { name: "Abrir Documentos" });
    await search("factura");
    await waitFor(() => expect(screen.queryByRole("button", { name: "Abrir Documentos" })).not.toBeInTheDocument());

    const menu = await entryMenu("factura.pdf");
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Abrir ubicación del archivo" }));

    expect(await screen.findByRole("button", { name: "Abrir Documentos" })).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("checkbox", { name: "Deseleccionar factura.pdf" })).toBeChecked());
    expect(onNavigate).not.toHaveBeenCalled();
  });

  it("names the folder's location for a folder result", async () => {
    const api = createApi([hit({ folder_id: null, id: "folder_docs", title: "Documentos", type: "folder" })]);
    render(<DriveBrowser api={api} browserTabs />);
    await screen.findByText("factura.pdf");
    await search("docu");
    await waitFor(() => expect(screen.queryByText("factura.pdf")).not.toBeInTheDocument());

    const menu = await entryMenu("Documentos");
    expect(within(menu).getByRole("menuitem", { name: "Abrir ubicación de la carpeta" })).toBeInTheDocument();
  });

  it("leaves the action out of folder listings, where the open folder is the location", async () => {
    render(<DriveBrowser api={createApi([])} browserTabs />);
    await screen.findByText("factura.pdf");

    const menu = await entryMenu("factura.pdf");
    expect(within(menu).queryByRole("menuitem", { name: /Abrir ubicación/ })).not.toBeInTheDocument();
  });

  it("lists a file once however many of its parts matched, folders first, and no albums", async () => {
    const api = createApi([
      hit({ asset_id: "asset_readme", folder_id: "folder_docs", id: "asset_readme", title: "README.md" }),
      hit({ asset_id: "asset_readme", folder_id: "folder_docs", id: "ocr_1", title: "README.md", type: "ocr_block" }),
      hit({ id: "album_trip", title: "Viaje", type: "album" }),
      hit({ folder_id: null, id: "folder_docs", title: "Documentos", type: "folder" }),
    ]);
    render(<DriveBrowser api={api} browserTabs />);
    await screen.findByText("factura.pdf");
    await search("readme");
    await waitFor(() => expect(screen.queryByText("factura.pdf")).not.toBeInTheDocument());

    const opens = screen.getAllByRole("button", { name: /^Abrir / }).map((button) => button.getAttribute("aria-label"));
    expect(opens).toEqual(["Abrir Documentos", "Abrir README.md"]);
    expect(screen.queryByText("Viaje")).not.toBeInTheDocument();
  });

  it("selects the entry the route asks to reveal once its folder lists it", async () => {
    render(<DriveBrowser api={createApi([])} initialFolderId="folder_docs" revealKey="asset:asset_readme" />);

    await waitFor(() => expect(screen.getByRole("checkbox", { name: "Deseleccionar README.md" })).toBeChecked());
    expect(screen.getByText("1 seleccionado")).toBeInTheDocument();
  });

  it("carries the entry to reveal in the history entry of the folder", () => {
    const listener = vi.fn();
    window.addEventListener("popstate", listener);
    try {
      openDriveFolder("folder_docs", "asset:asset_readme");
      expect(window.location.pathname).toBe("/drive/folders/folder_docs");
      expect(revealKeyFromHistory()).toBe("asset:asset_readme");
      expect(listener).toHaveBeenCalled();

      openDriveFolder(null);
      expect(window.location.pathname).toBe("/drive");
      expect(revealKeyFromHistory()).toBeNull();
    } finally {
      window.removeEventListener("popstate", listener);
    }
  });
});
