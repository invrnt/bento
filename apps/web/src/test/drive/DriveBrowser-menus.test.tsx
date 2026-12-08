import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Album } from "../../api/albums";
import type { DriveApi, DriveAsset, DriveFolder, DriveItemsResponse } from "../../api/drive";
import type { PhotoAsset } from "../../api/photos";
import { clearToasts, ToastViewport } from "../../components/Toast";
import type { DriveBrowserProps } from "../../features/drive/DriveBrowser";
import { DriveBrowser } from "../../features/drive/DriveBrowser";
import { explorerApiFakes } from "./explorerApiFakes";

const folder: DriveFolder = {
  created_at: "2026-01-01T00:00:00Z",
  id: "folder_docs",
  name: "Documentos",
  parent_id: null,
  updated_at: "2026-01-01T00:00:00Z",
};

const asset: DriveAsset = {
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

const imageAsset: DriveAsset = {
  ...asset,
  filename: "foto.jpg",
  id: "asset_photo",
  kind: "image",
  mime_type: "image/jpeg",
};

const album: Album = {
  asset_ids: [],
  created_at: "2026-01-01T00:00:00Z",
  id: "album_1",
  title: "Viaje",
  updated_at: "2026-01-01T00:00:00Z",
};

function listing(items: DriveItemsResponse["items"], breadcrumbs: DriveItemsResponse["breadcrumbs"] = []) {
  return vi.fn(async (): Promise<DriveItemsResponse> => ({ breadcrumbs, items, next_cursor: null }));
}

function createApi(overrides: Partial<DriveApi> = {}): DriveApi {
  return {
    createFolder: vi.fn(async ({ name, parentId }) => ({ ...folder, id: "folder_new", name, parent_id: parentId })),
    deleteAsset: vi.fn(async () => asset),
    deleteFolder: vi.fn(async () => folder),
    downloadUrl: (assetId) => `/api/assets/${assetId}/download`,
    listItems: listing([
      { folder, type: "folder" },
      { asset, type: "asset" },
    ]),
    moveAsset: vi.fn(async () => asset),
    moveFolder: vi.fn(async () => folder),
    ...explorerApiFakes(),
    previewUrl: (assetId) => `/api/assets/${assetId}/preview`,
    renameAsset: vi.fn(async ({ name }) => ({ ...asset, filename: name })),
    renameFolder: vi.fn(async ({ name }) => ({ ...folder, name })),
    search: vi.fn(async () => ({ facets: [], items: [], next_cursor: null })),
    thumbnailUrl: (assetId) => `/api/assets/${assetId}/thumbnail`,
    uploadFiles: vi.fn(async () => [asset]),
    ...overrides,
  };
}

function renderDrive(props: DriveBrowserProps) {
  return render(
    <>
      <DriveBrowser browserTabs {...props} />
      <ToastViewport />
    </>,
  );
}

function rightClickEntry(name: string) {
  fireEvent.contextMenu(screen.getByRole("button", { name: `Abrir ${name}` }));
}

describe("DriveBrowser context menus", () => {
  afterEach(() => {
    act(() => clearToasts());
  });

  it("acts on the whole selection when right-clicking a selected entry", async () => {
    const api = createApi();
    renderDrive({ api });
    await screen.findByText("factura.pdf");

    fireEvent.click(screen.getByRole("checkbox", { name: "Seleccionar Documentos" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "Seleccionar factura.pdf" }));
    rightClickEntry("factura.pdf");

    const menu = await screen.findByRole("menu", { name: "Acciones factura.pdf" });
    expect(within(menu).getByText("2 elementos seleccionados")).toBeInTheDocument();
    expect(within(menu).getByRole("menuitem", { name: "Descargar" })).toBeInTheDocument();
    expect(within(menu).getByRole("menuitem", { name: "Mover" })).toBeInTheDocument();
    expect(within(menu).getByRole("menuitem", { name: "Limpiar selección" })).toBeInTheDocument();
    expect(within(menu).queryByRole("menuitem", { name: "Vista rápida" })).not.toBeInTheDocument();

    fireEvent.click(within(menu).getByRole("menuitem", { name: /^Eliminar/ }));

    await waitFor(() => {
      expect(api.deleteFolder).toHaveBeenCalledWith("folder_docs");
      expect(api.deleteAsset).toHaveBeenCalledWith("asset_invoice");
    });
    expect(screen.queryByText("2 seleccionados")).not.toBeInTheDocument();
  });

  it("drops the selection and shows the single-entry menu when right-clicking outside it", async () => {
    renderDrive({ api: createApi() });
    await screen.findByText("factura.pdf");

    fireEvent.click(screen.getByRole("checkbox", { name: "Seleccionar Documentos" }));
    expect(screen.getByText("1 seleccionado")).toBeInTheDocument();
    rightClickEntry("factura.pdf");

    const menu = await screen.findByRole("menu", { name: "Acciones factura.pdf" });
    expect(within(menu).getByRole("menuitem", { name: "Vista rápida" })).toBeInTheDocument();
    expect(within(menu).queryByText(/elementos seleccionados/)).not.toBeInTheDocument();
    await waitFor(() => expect(screen.queryByText("1 seleccionado")).not.toBeInTheDocument());

    fireEvent.click(within(menu).getByRole("menuitem", { name: "Seleccionar" }));
    expect(await screen.findByText("1 seleccionado")).toBeInTheDocument();
  });

  it("opens a folder, copies its name and link from its menu", async () => {
    const copyToClipboard = vi.fn(async () => true);
    const api = createApi();
    renderDrive({ api, copyToClipboard });
    await screen.findByText("factura.pdf");

    rightClickEntry("Documentos");
    fireEvent.click(await screen.findByRole("menuitem", { name: "Copiar nombre" }));
    await waitFor(() => expect(copyToClipboard).toHaveBeenCalledWith("Documentos"));
    expect(await screen.findByText("Nombre copiado")).toBeInTheDocument();

    rightClickEntry("Documentos");
    expect(await screen.findByRole("menuitem", { name: "Abrir en una pestaña nueva" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("menuitem", { name: "Copiar enlace" }));
    await waitFor(() =>
      expect(copyToClipboard).toHaveBeenCalledWith(`${window.location.origin}/drive/folders/folder_docs`),
    );

    rightClickEntry("Documentos");
    fireEvent.click(await screen.findByRole("menuitem", { name: "Abrir" }));
    await waitFor(() =>
      expect(api.listItems).toHaveBeenCalledWith(expect.objectContaining({ folderId: "folder_docs" })),
    );
  });

  it("reports a refused copy and hides tab entries in the desktop host", async () => {
    const copyToClipboard = vi.fn(async () => false);
    renderDrive({ api: createApi(), browserTabs: false, copyToClipboard });
    await screen.findByText("factura.pdf");

    rightClickEntry("Documentos");
    expect(await screen.findByRole("menuitem", { name: "Copiar nombre" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Abrir en una pestaña nueva" })).not.toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Copiar enlace" })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("menuitem", { name: "Copiar nombre" }));
    expect(await screen.findByText("No se pudo copiar al portapapeles.")).toBeInTheDocument();
  });

  it("renames with F2 and trashes with Delete on the focused entry", async () => {
    const api = createApi();
    renderDrive({ api });
    await screen.findByText("factura.pdf");

    const entry = screen.getByRole("button", { name: "Abrir factura.pdf" });
    fireEvent.keyDown(entry, { key: "F2" });
    const input = await screen.findByLabelText("Nuevo nombre de factura.pdf");
    expect(input).toHaveValue("factura.pdf");
    fireEvent.keyDown(input, { key: "Escape" });
    await waitFor(() => expect(screen.queryByLabelText("Nuevo nombre de factura.pdf")).not.toBeInTheDocument());

    fireEvent.keyDown(entry, { key: "Delete" });
    await waitFor(() => expect(api.deleteAsset).toHaveBeenCalledWith("asset_invoice"));
  });

  it("marks photos as favorites and adds them to an album", async () => {
    const toggleFavorite = vi.fn(async () => ({}) as PhotoAsset);
    const albumsApi = {
      addAlbumItem: vi.fn(async () => ({ ...album, asset_ids: ["asset_photo"] })),
      createAlbum: vi.fn(async () => album),
      listAlbums: vi.fn(async () => ({ albums: [album], next_cursor: null })),
    };
    renderDrive({
      albumsApi,
      api: createApi({ listItems: listing([{ asset: imageAsset, type: "asset" }]) }),
      photosApi: { toggleFavorite },
    });
    await screen.findByText("foto.jpg");

    rightClickEntry("foto.jpg");
    fireEvent.click(await screen.findByRole("menuitem", { name: "Marcar favorito" }));
    await waitFor(() => expect(toggleFavorite).toHaveBeenCalledWith("asset_photo", true));

    rightClickEntry("foto.jpg");
    const submenu = await screen.findByRole("menuitem", { name: "Añadir a álbum" });
    await waitFor(() => expect(albumsApi.listAlbums).toHaveBeenCalledTimes(1));
    fireEvent.keyDown(submenu, { key: "ArrowRight" });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Viaje" }));

    await waitFor(() => expect(albumsApi.addAlbumItem).toHaveBeenCalledWith("album_1", "asset_photo"));
    expect(await screen.findByText("«foto.jpg» se añadió a «Viaje»")).toBeInTheDocument();
  });

  it("offers folder actions on empty space and creates a folder from there", async () => {
    const api = createApi();
    renderDrive({ api });
    await screen.findByText("factura.pdf");

    fireEvent.contextMenu(screen.getByTestId("drive-entries"));
    const menu = await screen.findByRole("menu", { name: "Acciones de esta carpeta" });
    for (const name of ["Subir archivos", "Subir carpeta", "Ver como lista", "Actualizar"]) {
      expect(within(menu).getByRole("menuitem", { name })).toBeInTheDocument();
    }
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Seleccionar todo" }));
    expect(await screen.findByText("2 seleccionados")).toBeInTheDocument();

    fireEvent.contextMenu(screen.getByTestId("drive-entries"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Ver como lista" }));
    expect(screen.getByRole("radio", { name: "Lista" })).toBeChecked();

    fireEvent.contextMenu(screen.getByTestId("drive-entries"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Nueva carpeta" }));
    const dialog = await screen.findByRole("dialog", { name: "Nueva carpeta" });
    fireEvent.change(within(dialog).getByLabelText("Nombre"), { target: { value: "Facturas" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Guardar" }));

    await waitFor(() => expect(api.createFolder).toHaveBeenCalledWith({ name: "Facturas", parentId: null }));
  });

  it("keeps the empty-space menu on an empty folder", async () => {
    renderDrive({ api: createApi({ listItems: listing([]) }) });
    await screen.findByText("Carpeta vacía");

    fireEvent.contextMenu(screen.getByTestId("drive-empty"));
    const menu = await screen.findByRole("menu", { name: "Acciones de esta carpeta" });
    expect(within(menu).getByRole("menuitem", { name: "Nueva carpeta" })).toBeInTheDocument();
    expect(within(menu).queryByRole("menuitem", { name: "Seleccionar todo" })).not.toBeInTheDocument();
  });

  it("creates a subfolder and deletes the open folder from its breadcrumb", async () => {
    const api = createApi({
      listItems: listing(
        [{ asset, type: "asset" }],
        [
          { folder_id: null, name: "Raíz" },
          { folder_id: "folder_docs", name: "Documentos" },
        ],
      ),
    });
    renderDrive({ api, initialFolderId: "folder_docs" });
    await screen.findByText("factura.pdf");
    const path = screen.getByRole("navigation", { name: "Ruta de Drive" });

    fireEvent.contextMenu(within(path).getByRole("button", { name: "Raíz" }));
    const rootMenu = await screen.findByRole("menu", { name: "Acciones Raíz" });
    expect(within(rootMenu).getByRole("menuitem", { name: "Nueva carpeta" })).toBeInTheDocument();
    expect(within(rootMenu).queryByRole("menuitem", { name: "Renombrar" })).not.toBeInTheDocument();
    fireEvent.keyDown(rootMenu, { key: "Escape" });

    fireEvent.contextMenu(within(path).getByText("Documentos"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Nueva subcarpeta" }));
    const dialog = await screen.findByRole("dialog", { name: "Nueva carpeta" });
    fireEvent.change(within(dialog).getByLabelText("Nombre"), { target: { value: "2026" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Guardar" }));
    await waitFor(() => expect(api.createFolder).toHaveBeenCalledWith({ name: "2026", parentId: "folder_docs" }));

    fireEvent.contextMenu(within(path).getByText("Documentos"));
    fireEvent.click(await screen.findByRole("menuitem", { name: /^Eliminar/ }));
    await waitFor(() => {
      expect(api.deleteFolder).toHaveBeenCalledWith("folder_docs");
      expect(api.listItems).toHaveBeenCalledWith(expect.objectContaining({ folderId: null }));
    });
  });
});
