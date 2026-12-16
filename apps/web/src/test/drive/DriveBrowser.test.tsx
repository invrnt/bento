import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "../../api/client";
import type { DriveApi, DriveAsset, DriveFolder, DriveItemsResponse, DriveSearchResponse } from "../../api/drive";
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
  processing_state: "thumbnail_pending",
  sha256: "abc",
  size_bytes: 2048,
  updated_at: "2026-01-01T00:00:00Z",
};

const textAsset: DriveAsset = {
  ...asset,
  filename: "README.md",
  id: "asset_readme",
  mime_type: "text/markdown",
};

const imageAsset: DriveAsset = {
  ...asset,
  filename: "foto.jpg",
  id: "asset_photo",
  kind: "image",
  mime_type: "image/jpeg",
  processing_state: "indexed",
  thumbnail_url: "/api/assets/asset_photo/thumbnail",
};

function createApi(overrides: Partial<DriveApi> = {}): DriveApi {
  return {
    createFolder: vi.fn(async ({ name, parentId }) => ({
      created_at: "2026-01-01T00:00:00Z",
      id: "folder_new",
      name,
      parent_id: parentId,
      updated_at: "2026-01-01T00:00:00Z",
    })),
    deleteAsset: vi.fn(async () => asset),
    deleteFolder: vi.fn(async () => folder),
    downloadUrl: (assetId) => `/api/assets/${assetId}/download`,
    listItems: vi.fn(
      async (): Promise<DriveItemsResponse> => ({
        breadcrumbs: [],
        items: [
          { folder, type: "folder" },
          { asset, type: "asset" },
        ],
        next_cursor: null,
      }),
    ),
    moveAsset: vi.fn(async () => asset),
    moveFolder: vi.fn(async () => folder),
    ...explorerApiFakes(),
    previewUrl: (assetId) => `/api/assets/${assetId}/preview`,
    renameAsset: vi.fn(async ({ name }) => ({ ...asset, filename: name })),
    renameFolder: vi.fn(async ({ name }) => ({ ...folder, name })),
    search: vi.fn(
      async (): Promise<DriveSearchResponse> => ({
        facets: [],
        items: [],
        next_cursor: null,
      }),
    ),
    thumbnailUrl: (assetId) => `/api/assets/${assetId}/thumbnail`,
    uploadFiles: vi.fn(async () => [asset]),
    ...overrides,
  };
}

/** jsdom lacks PointerEvent; marquee selection reads `pointerId`, `pointerType` and the mouse coordinates. */
function stubPointerEvent() {
  class TestPointerEvent extends MouseEvent {
    pointerId: number;
    pointerType: string;
    constructor(type: string, init: PointerEventInit = {}) {
      super(type, init);
      this.pointerId = init.pointerId ?? 1;
      this.pointerType = init.pointerType ?? "mouse";
    }
  }
  vi.stubGlobal("PointerEvent", TestPointerEvent);
}

function renderDrive(props: DriveBrowserProps) {
  return render(
    <>
      <DriveBrowser {...props} />
      <ToastViewport />
    </>,
  );
}

describe("DriveBrowser", () => {
  afterEach(() => {
    act(() => clearToasts());
    vi.unstubAllGlobals();
  });

  it("renders folder listings with breadcrumbs and toggles list layout", async () => {
    const api = createApi();
    render(<DriveBrowser api={api} />);

    expect(await screen.findByRole("heading", { name: "Drive" })).toBeInTheDocument();
    const path = screen.getByRole("navigation", { name: "Ruta de Drive" });
    expect(within(path).getByText("Raíz")).toBeInTheDocument();
    expect(await screen.findAllByText("Documentos")).not.toHaveLength(0);
    expect(screen.getByRole("tree", { name: "Árbol de archivos de Drive" })).toBeInTheDocument();
    expect(screen.getByText("factura.pdf")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Abrir factura.pdf" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("radio", { name: "Lista" }));

    expect(screen.getByRole("columnheader", { name: /Nombre/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Abrir factura.pdf" })).toBeInTheDocument();
  });

  it("uploads files from the file picker and drag-and-drop", async () => {
    const api = createApi();
    render(<DriveBrowser api={api} />);
    await screen.findByText("factura.pdf");

    const picker = screen.getByTestId("drive-file-input");
    const picked = new File(["uno"], "uno.txt", { type: "text/plain" });
    fireEvent.change(picker, { target: { files: [picked] } });

    await waitFor(() => expect(api.uploadFiles).toHaveBeenCalledWith({ files: [picked], folderId: null }));

    const dropped = new File(["dos"], "dos.txt", { type: "text/plain" });
    fireEvent.drop(screen.getByRole("region", { name: "Drive" }), {
      dataTransfer: { files: [dropped] },
    });

    await waitFor(() => expect(api.uploadFiles).toHaveBeenCalledWith({ files: [dropped], folderId: null }));
  });

  it("uploads a selected folder into newly created nested folders", async () => {
    const createFolder = vi.fn(async ({ name, parentId }: { name: string; parentId: string | null }) => ({
      created_at: "2026-01-01T00:00:00Z",
      id: name === "Proyecto" ? "folder_project" : "folder_reports",
      name,
      parent_id: parentId,
      updated_at: "2026-01-01T00:00:00Z",
    }));
    const api = createApi({ createFolder });
    render(<DriveBrowser api={api} />);
    await screen.findByText("factura.pdf");

    const report = new File(["report"], "informe.pdf", { type: "application/pdf" });
    Object.defineProperty(report, "webkitRelativePath", { value: "Proyecto/Informes/informe.pdf" });
    fireEvent.change(screen.getByTestId("drive-folder-input"), { target: { files: [report] } });

    await waitFor(() => expect(createFolder).toHaveBeenCalledTimes(2));
    expect(createFolder).toHaveBeenNthCalledWith(1, { name: "Proyecto", parentId: null });
    expect(createFolder).toHaveBeenNthCalledWith(2, { name: "Informes", parentId: "folder_project" });
    await waitFor(() => expect(api.uploadFiles).toHaveBeenCalledWith({ files: [report], folderId: "folder_reports" }));
    expect(await screen.findByText("Carga finalizada")).toBeInTheDocument();
  });

  it("leaves developer folders out of a folder upload and says what it skipped", async () => {
    const planUpload = vi.fn(async () => ({
      kept: [0, 1],
      skipped: [{ files: 1, path: "Proyecto/node_modules", reason: "dependencies" as const }],
    }));
    const api = createApi({ planUpload });
    render(<DriveBrowser api={api} />);
    await screen.findByText("factura.pdf");

    const ignore = relativeFile(".gitignore", "Proyecto/.gitignore", "*.log\n");
    const main = relativeFile("main.go", "Proyecto/main.go");
    const bulk = relativeFile("index.js", "Proyecto/node_modules/react/index.js");
    fireEvent.change(screen.getByTestId("drive-folder-input"), { target: { files: [ignore, main, bulk] } });

    await waitFor(() =>
      expect(planUpload).toHaveBeenCalledWith({
        gitignores: { "Proyecto/.gitignore": "*.log\n" },
        paths: ["Proyecto/.gitignore", "Proyecto/main.go", "Proyecto/node_modules/react/index.js"],
      }),
    );
    expect(await screen.findByText("Carga finalizada")).toBeInTheDocument();
    const uploaded = vi.mocked(api.uploadFiles).mock.calls.flatMap(([input]) => input.files);
    expect(uploaded).toHaveLength(2);
    expect(uploaded).not.toContain(bulk);
    expect(screen.getByTestId("upload-skipped")).toHaveTextContent("1 archivo omitido por ser de desarrollo");
    expect(screen.getByTestId("upload-skipped")).toHaveTextContent("Proyecto/node_modules · dependencias");
  });

  it("renames assets and folders from the action menu", async () => {
    const api = createApi();
    const assetView = render(<DriveBrowser api={api} />);
    await screen.findByText("factura.pdf");

    openMenu("Acciones factura.pdf");
    fireEvent.click(screen.getByRole("menuitem", { name: "Renombrar" }));
    const assetName = await screen.findByLabelText("Nuevo nombre de factura.pdf");
    fireEvent.change(assetName, { target: { value: "recibo.pdf" } });
    fireEvent.keyDown(assetName, { key: "Enter" });

    await waitFor(() => expect(api.renameAsset).toHaveBeenCalledWith({ assetId: "asset_invoice", name: "recibo.pdf" }));
    assetView.unmount();

    const folderView = render(<DriveBrowser api={api} />);
    await screen.findAllByText("Documentos");

    openMenu("Acciones Documentos");
    fireEvent.click(screen.getByRole("menuitem", { name: "Renombrar" }));
    const folderName = await screen.findByLabelText("Nuevo nombre de Documentos");
    fireEvent.change(folderName, { target: { value: "Archivo" } });
    fireEvent.keyDown(folderName, { key: "Enter" });

    await waitFor(() => expect(api.renameFolder).toHaveBeenCalledWith({ folderId: "folder_docs", name: "Archivo" }));
    folderView.unmount();
  });

  it("moves a file with the folder picker of the Move dialog", async () => {
    const api = createApi();
    renderDrive({ api });
    await screen.findByText("factura.pdf");

    openMenu("Acciones factura.pdf");
    fireEvent.click(screen.getByRole("menuitem", { name: "Mover" }));
    const picker = await screen.findByRole("tree", { name: "Carpeta de destino" });
    const moveHere = screen.getByRole("button", { name: "Mover aquí" });
    expect(moveHere).toBeDisabled();

    fireEvent.click(await within(picker).findByRole("treeitem", { name: "Documentos" }));
    expect(within(picker).getByRole("treeitem", { name: "Documentos" })).toHaveAttribute("aria-selected", "true");
    fireEvent.click(moveHere);

    await waitFor(() =>
      expect(api.moveAsset).toHaveBeenCalledWith({ assetId: "asset_invoice", folderId: "folder_docs" }),
    );
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(await screen.findByText("«factura.pdf» se movió a Documentos")).toBeInTheDocument();
  });

  it("keeps a folder out of its own subtree and its current place in the picker", async () => {
    const api = createApi();
    renderDrive({ api });
    await screen.findByText("factura.pdf");

    openMenu("Acciones Documentos");
    fireEvent.click(screen.getByRole("menuitem", { name: "Mover" }));
    const picker = await screen.findByRole("tree", { name: "Carpeta de destino" });
    const self = await within(picker).findByRole("treeitem", { name: "Documentos" });
    expect(self).toHaveAttribute("aria-disabled", "true");
    expect(self).not.toHaveAttribute("aria-expanded");

    fireEvent.click(self);
    fireEvent.click(within(picker).getByRole("treeitem", { name: "Raíz" }));
    // Documentos is already in the root.
    expect(screen.getByRole("button", { name: "Mover aquí" })).toBeDisabled();
    expect(api.moveFolder).not.toHaveBeenCalled();
  });

  it("chooses the destination with the keyboard and confirms with Enter", async () => {
    const api = createApi();
    renderDrive({ api });
    await screen.findByText("factura.pdf");

    openMenu("Acciones factura.pdf");
    fireEvent.click(screen.getByRole("menuitem", { name: "Mover" }));
    const picker = await screen.findByRole("tree", { name: "Carpeta de destino" });
    await within(picker).findByRole("treeitem", { name: "Documentos" });
    const root = within(picker).getByRole("treeitem", { name: "Raíz" });
    expect(root).toHaveAttribute("tabindex", "0");

    act(() => root.focus());
    fireEvent.keyDown(picker, { key: "ArrowDown" });
    const docs = within(picker).getByRole("treeitem", { name: "Documentos" });
    expect(docs).toHaveFocus();
    fireEvent.keyDown(picker, { key: "Enter" });
    expect(docs).toHaveAttribute("aria-selected", "true");
    fireEvent.keyDown(picker, { key: "Enter" });

    await waitFor(() =>
      expect(api.moveAsset).toHaveBeenCalledWith({ assetId: "asset_invoice", folderId: "folder_docs" }),
    );
  });

  it("moves a file into a folder by drag and drop and undoes from the toast", async () => {
    const api = createApi();
    renderDrive({ api });
    await screen.findByText("factura.pdf");

    const dataTransfer = fakeDataTransfer();
    const file = cardFor("factura.pdf");
    const folderCard = cardFor("Documentos");
    fireEvent.dragStart(file, { dataTransfer });
    fireEvent.dragOver(folderCard, { dataTransfer });
    expect(folderCard).toHaveAttribute("data-drop-target");
    expect(screen.queryByText("Suelta para subir y organizar")).not.toBeInTheDocument();
    fireEvent.drop(folderCard, { dataTransfer });
    fireEvent.dragEnd(file, { dataTransfer });

    await waitFor(() =>
      expect(api.moveAsset).toHaveBeenCalledWith({ assetId: "asset_invoice", folderId: "folder_docs" }),
    );
    expect(api.uploadFiles).not.toHaveBeenCalled();
    fireEvent.click(await screen.findByRole("button", { name: "Deshacer" }));

    await waitFor(() => expect(api.moveAsset).toHaveBeenLastCalledWith({ assetId: "asset_invoice", folderId: null }));
    expect(await screen.findByText("Movimiento deshecho")).toBeInTheDocument();
  });

  it("moves a dragged file into a folder of the tree", async () => {
    const api = createApi();
    renderDrive({ api });
    await screen.findByText("factura.pdf");

    const tree = screen.getByRole("tree", { name: "Árbol de archivos de Drive" });
    const node = (await within(tree).findByRole("button", { name: "Documentos" })).parentElement as HTMLElement;
    const dataTransfer = fakeDataTransfer();
    fireEvent.dragStart(cardFor("factura.pdf"), { dataTransfer });
    fireEvent.dragOver(node, { dataTransfer });
    fireEvent.drop(node, { dataTransfer });

    await waitFor(() =>
      expect(api.moveAsset).toHaveBeenCalledWith({ assetId: "asset_invoice", folderId: "folder_docs" }),
    );
    expect(await screen.findByText("«factura.pdf» se movió a Documentos")).toBeInTheDocument();
  });

  it("moves a dragged file up the path by dropping it on a breadcrumb", async () => {
    const nested: DriveAsset = { ...asset, folder_id: "folder_docs" };
    const api = createApi({
      listItems: vi.fn(async ({ folderId }) => ({
        breadcrumbs: folderId ? [{ folder_id: "folder_docs", name: "Documentos" }] : [],
        items: folderId ? [{ asset: nested, type: "asset" as const }] : [{ folder, type: "folder" as const }],
        next_cursor: null,
      })),
    });
    renderDrive({ api, initialFolderId: "folder_docs" });
    await screen.findByText("factura.pdf");

    const path = screen.getByRole("navigation", { name: "Ruta de Drive" });
    const current = within(path).getByText("Documentos", { selector: "span" }).closest("[aria-current]")
      ?.parentElement as HTMLElement;
    const root = within(path).getByRole("button", { name: "Raíz" }).parentElement as HTMLElement;
    const dataTransfer = fakeDataTransfer();
    fireEvent.dragStart(cardFor("factura.pdf"), { dataTransfer });
    // Already there.
    fireEvent.dragOver(current, { dataTransfer });
    expect(current).not.toHaveAttribute("data-drop-target");
    fireEvent.dragOver(root, { dataTransfer });
    expect(root).toHaveAttribute("data-drop-target");
    fireEvent.drop(root, { dataTransfer });

    await waitFor(() => expect(api.moveAsset).toHaveBeenCalledWith({ assetId: "asset_invoice", folderId: null }));
    expect(await screen.findByText("«factura.pdf» se movió a Raíz")).toBeInTheDocument();
  });

  it("refuses to drop a folder onto itself or where it already is", async () => {
    const api = createApi();
    renderDrive({ api });
    await screen.findByText("factura.pdf");

    const dataTransfer = fakeDataTransfer();
    const folderCard = cardFor("Documentos");
    fireEvent.dragStart(folderCard, { dataTransfer });
    fireEvent.dragOver(folderCard, { dataTransfer });
    expect(folderCard).not.toHaveAttribute("data-drop-target");
    fireEvent.drop(folderCard, { dataTransfer });

    fireEvent.dragStart(folderCard, { dataTransfer });
    const tree = screen.getByRole("tree", { name: "Árbol de archivos de Drive" });
    const root = within(tree).getByRole("button", { name: "Raíz" }).parentElement as HTMLElement;
    fireEvent.drop(root, { dataTransfer });

    expect(api.moveFolder).not.toHaveBeenCalled();
  });

  it("drags the whole selection, skipping the folder it is dropped on", async () => {
    const api = createApi();
    renderDrive({ api });
    await screen.findByText("factura.pdf");

    fireEvent.click(screen.getByRole("checkbox", { name: "Seleccionar factura.pdf" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "Seleccionar Documentos" }));
    const dataTransfer = fakeDataTransfer();
    fireEvent.dragStart(cardFor("factura.pdf"), { dataTransfer });
    fireEvent.drop(cardFor("Documentos"), { dataTransfer });

    await waitFor(() =>
      expect(api.moveAsset).toHaveBeenCalledWith({ assetId: "asset_invoice", folderId: "folder_docs" }),
    );
    expect(api.moveFolder).not.toHaveBeenCalled();
  });

  it("explains a refused folder move", async () => {
    const archive: DriveFolder = { ...folder, id: "folder_archive", name: "Archivo" };
    const api = createApi({
      listItems: vi.fn(async () => ({
        breadcrumbs: [],
        items: [
          { folder, type: "folder" as const },
          { folder: archive, type: "folder" as const },
        ],
        next_cursor: null,
      })),
      moveFolder: vi.fn(async () => {
        throw new ApiError("Conflict", 409, { error: { code: "invalid_folder_move", message: "cycle" } });
      }),
    });
    renderDrive({ api });
    await screen.findByRole("button", { name: "Abrir Archivo" });

    const dataTransfer = fakeDataTransfer();
    fireEvent.dragStart(cardFor("Documentos"), { dataTransfer });
    fireEvent.drop(cardFor("Archivo"), { dataTransfer });

    await waitFor(() =>
      expect(api.moveFolder).toHaveBeenCalledWith({ folderId: "folder_docs", parentId: "folder_archive" }),
    );
    expect(
      await screen.findByText("Una carpeta no se puede mover dentro de sí misma ni de sus subcarpetas."),
    ).toBeInTheDocument();
  });

  it("moves assets and folders to trash at once and undoes from the toast", async () => {
    const api = createApi();
    const restoreFromTrash = vi.fn(async () => ({ restored: 1 }));
    const assetView = renderDrive({ api, restoreFromTrash });
    await screen.findByText("factura.pdf");

    openMenu("Acciones factura.pdf");
    fireEvent.click(screen.getByRole("menuitem", { name: "Eliminar" }));

    await waitFor(() => expect(api.deleteAsset).toHaveBeenCalledWith("asset_invoice"));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    const toasts = screen.getByRole("region", { name: "Notificaciones" });
    expect(await within(toasts).findByText("Movido a la papelera")).toBeInTheDocument();

    fireEvent.click(within(toasts).getByRole("button", { name: "Deshacer" }));
    await waitFor(() => expect(restoreFromTrash).toHaveBeenCalledWith(["asset_invoice"]));
    expect(await within(toasts).findByText("Listo, está otra vez en su sitio")).toBeInTheDocument();
    assetView.unmount();

    const folderView = renderDrive({ api, restoreFromTrash });
    await screen.findAllByText("Documentos");

    openMenu("Acciones Documentos");
    fireEvent.click(screen.getByRole("menuitem", { name: "Eliminar" }));

    await waitFor(() => expect(api.deleteFolder).toHaveBeenCalledWith("folder_docs"));
    folderView.unmount();
  });

  it("undoes the latest delete with Ctrl+Z", async () => {
    const api = createApi();
    const restoreFromTrash = vi.fn(async () => ({ restored: 1 }));
    renderDrive({ api, restoreFromTrash });
    await screen.findByText("factura.pdf");

    openMenu("Acciones factura.pdf");
    fireEvent.click(screen.getByRole("menuitem", { name: "Eliminar" }));
    await screen.findByText("Movido a la papelera");

    fireEvent.keyDown(document.body, { ctrlKey: true, key: "z" });

    await waitFor(() => expect(restoreFromTrash).toHaveBeenCalledWith(["asset_invoice"]));
  });

  it("selects entries by dragging a rectangle over empty space and clears on a plain click", async () => {
    stubPointerEvent();
    render(<DriveBrowser api={createApi()} />);
    await screen.findByText("factura.pdf");
    fireEvent.click(screen.getByRole("radio", { name: "Lista" }));

    const scroller = screen.getByTestId("drive-entries").firstElementChild as HTMLElement;
    Object.defineProperty(scroller, "clientWidth", { configurable: true, value: 600 });
    Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 400 });
    Object.defineProperty(scroller, "scrollHeight", { configurable: true, value: 400 });

    fireEvent.pointerDown(scroller, { button: 0, clientX: 300, clientY: 300, pointerType: "mouse" });
    fireEvent.pointerMove(window, { clientX: 10, clientY: 90 });
    expect(screen.getByTestId("drive-marquee")).toBeInTheDocument();
    expect(screen.getByText("1 seleccionado")).toBeInTheDocument();
    fireEvent.pointerMove(window, { clientX: 10, clientY: 10 });
    expect(screen.getByText("2 seleccionados")).toBeInTheDocument();
    fireEvent.pointerUp(window, { clientX: 10, clientY: 10 });
    expect(screen.queryByTestId("drive-marquee")).not.toBeInTheDocument();
    expect(screen.getByText("2 seleccionados")).toBeInTheDocument();

    fireEvent.pointerDown(scroller, { button: 0, clientX: 300, clientY: 300, pointerType: "mouse" });
    fireEvent.pointerUp(window, { clientX: 300, clientY: 300 });
    expect(screen.queryByText("2 seleccionados")).not.toBeInTheDocument();
  });

  it("cancels a rectangle selection with Escape", async () => {
    stubPointerEvent();
    render(<DriveBrowser api={createApi()} />);
    await screen.findByText("factura.pdf");
    fireEvent.click(screen.getByRole("radio", { name: "Lista" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "Seleccionar factura.pdf" }));

    const scroller = screen.getByTestId("drive-entries").firstElementChild as HTMLElement;
    Object.defineProperty(scroller, "clientWidth", { configurable: true, value: 600 });
    Object.defineProperty(scroller, "scrollHeight", { configurable: true, value: 400 });

    fireEvent.pointerDown(scroller, { button: 0, clientX: 300, clientY: 300, pointerType: "mouse" });
    fireEvent.pointerMove(window, { clientX: 10, clientY: 10 });
    expect(screen.getByText("2 seleccionados")).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByTestId("drive-marquee")).not.toBeInTheDocument();
    expect(screen.getByText("1 seleccionado")).toBeInTheDocument();
  });

  it("selects files and folders together and moves them in bulk", async () => {
    const archive: DriveFolder = { ...folder, id: "folder_archive", name: "Archivo" };
    const api = createApi({
      listItems: vi.fn(async () => ({
        breadcrumbs: [],
        items: [
          { folder, type: "folder" as const },
          { folder: archive, type: "folder" as const },
          { asset, type: "asset" as const },
        ],
        next_cursor: null,
      })),
    });
    render(<DriveBrowser api={api} />);
    await screen.findByText("factura.pdf");

    fireEvent.click(screen.getByRole("checkbox", { name: "Seleccionar Documentos" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "Seleccionar factura.pdf" }));
    expect(screen.getByText("2 seleccionados")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Mover seleccionados" }));
    const picker = await screen.findByRole("tree", { name: "Carpeta de destino" });
    fireEvent.click(await within(picker).findByRole("treeitem", { name: "Archivo" }));
    submitDialog("Mover aquí");

    await waitFor(() => {
      expect(api.moveFolder).toHaveBeenCalledWith({ folderId: "folder_docs", parentId: "folder_archive" });
      expect(api.moveAsset).toHaveBeenCalledWith({ assetId: "asset_invoice", folderId: "folder_archive" });
    });
    expect(screen.queryByText("2 seleccionados")).not.toBeInTheDocument();
  });

  it("moves selected files and folders to trash in bulk, keeping partial failures undoable", async () => {
    const api = createApi({ deleteFolder: vi.fn(async () => Promise.reject(new Error("busy"))) });
    const restoreFromTrash = vi.fn(async () => ({ restored: 1 }));
    renderDrive({ api, restoreFromTrash });
    await screen.findByText("factura.pdf");

    fireEvent.click(screen.getByRole("checkbox", { name: "Seleccionar Documentos" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "Seleccionar factura.pdf" }));
    fireEvent.click(screen.getByRole("button", { name: "Eliminar seleccionados" }));

    await waitFor(() => {
      expect(api.deleteFolder).toHaveBeenCalledWith("folder_docs");
      expect(api.deleteAsset).toHaveBeenCalledWith("asset_invoice");
    });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(await screen.findByText("Movido a la papelera")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("1 elemento no se pudo mover a la papelera.");
    expect(screen.queryByText("2 seleccionados")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Deshacer" }));
    await waitFor(() => expect(restoreFromTrash).toHaveBeenCalledWith(["asset_invoice"]));
  });

  it("downloads selected assets without trying to download selected folders", async () => {
    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);
    const api = createApi();

    try {
      render(<DriveBrowser api={api} />);
      await screen.findByText("factura.pdf");

      fireEvent.click(screen.getByRole("checkbox", { name: "Seleccionar Documentos" }));
      fireEvent.click(screen.getByRole("checkbox", { name: "Seleccionar factura.pdf" }));
      fireEvent.click(screen.getByRole("button", { name: "Descargar seleccionados" }));

      expect(openSpy).toHaveBeenCalledWith("/api/assets/asset_invoice/download", "_blank", "noopener,noreferrer");
    } finally {
      openSpy.mockRestore();
    }
  });

  it("exposes file actions in the contextual menu", async () => {
    const api = createApi();
    render(<DriveBrowser api={api} />);
    await screen.findByText("factura.pdf");

    fireEvent.click(screen.getByRole("button", { name: "Acciones factura.pdf" }));
    expect(screen.getByRole("menuitem", { name: "Vista rápida" })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Enviar por Telegram…" })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Descargar" })).toBeInTheDocument();
  });

  it("opens the same file actions with the right mouse button", async () => {
    const api = createApi();
    render(<DriveBrowser api={api} />);
    await screen.findByText("factura.pdf");

    fireEvent.contextMenu(screen.getByRole("button", { name: "Abrir factura.pdf" }));

    expect(await screen.findByRole("menuitem", { name: "Vista rápida" })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Enviar por Telegram…" })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Descargar" })).toBeInTheDocument();
  });

  it("loads Markdown and plain text into Quick Look from the streaming endpoint", async () => {
    const fetchMock = vi.fn(async () => ({
      blob: async () => new Blob(),
      ok: true,
      status: 200,
      text: async () => "# Bento\n\nconst answer = 42;",
    }));
    vi.stubGlobal("fetch", fetchMock);
    const api = createApi({
      listItems: vi.fn(
        async (): Promise<DriveItemsResponse> => ({
          breadcrumbs: [],
          items: [{ asset: textAsset, type: "asset" }],
          next_cursor: null,
        }),
      ),
    });

    try {
      render(<DriveBrowser api={api} />);
      await screen.findByText("README.md");
      fireEvent.click(screen.getByRole("button", { name: "Abrir README.md" }));

      expect(await screen.findByText(/# Bento/)).toBeInTheDocument();
      expect(fetchMock).toHaveBeenCalledWith(
        "/api/assets/asset_readme/content",
        expect.objectContaining({ headers: { Range: "bytes=0-262143" }, signal: expect.any(AbortSignal) }),
      );
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("loads PDFs into Quick Look as an embedded preview", async () => {
    const fetchMock = vi.fn(async () => ({
      arrayBuffer: async () => new TextEncoder().encode("pdf").buffer,
      blob: async () => new Blob(["pdf"], { type: "application/pdf" }),
      ok: true,
      status: 200,
      text: async () => "",
    }));
    const createObjectURL = vi.fn(() => "blob:pdf-preview");
    const revokeObjectURL = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
    vi.stubGlobal("URL", { createObjectURL, revokeObjectURL });

    try {
      const api = createApi();
      render(<DriveBrowser api={api} />);
      await screen.findByText("factura.pdf");
      fireEvent.click(screen.getByRole("button", { name: "Abrir factura.pdf" }));

      expect(await screen.findByTitle("factura.pdf · Vista rápida")).toHaveAttribute(
        "src",
        "blob:pdf-preview#navpanes=0",
      );
      expect(fetchMock).toHaveBeenCalledWith(
        "/api/assets/asset_invoice/content",
        expect.objectContaining({ signal: expect.any(AbortSignal) }),
      );
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("opens images in a large centered viewer when the card is tapped", async () => {
    const api = createApi({
      listItems: vi.fn(
        async (): Promise<DriveItemsResponse> => ({
          breadcrumbs: [],
          items: [{ asset: imageAsset, type: "asset" }],
          next_cursor: null,
        }),
      ),
    });

    const view = render(<DriveBrowser api={api} />);
    await screen.findByText("foto.jpg");
    expect(view.container.querySelector('[data-file-type="image"] img')).toHaveClass(
      "h-full",
      "w-full",
      "object-cover",
    );
    fireEvent.click(screen.getByRole("button", { name: "Abrir foto.jpg" }));

    expect(await screen.findByRole("dialog")).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "foto.jpg" })).toHaveAttribute("src", "/api/assets/asset_photo/preview");

    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("opens the context menu with the keyboard and returns focus on escape", async () => {
    const api = createApi();
    render(<DriveBrowser api={api} />);
    await screen.findByText("factura.pdf");

    const menuButton = screen.getByRole("button", { name: "Acciones factura.pdf" });
    menuButton.focus();
    fireEvent.click(menuButton);

    expect(screen.getByRole("menuitem", { name: "Vista rápida" })).toHaveFocus();

    fireEvent.keyDown(document, { key: "Escape" });

    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(menuButton).toHaveFocus();
  });

  it("opens Quick Look with Space on a focused file and walks files with the arrows", async () => {
    const api = createApi({
      listItems: vi.fn(
        async (): Promise<DriveItemsResponse> => ({
          breadcrumbs: [],
          items: [
            { folder, type: "folder" },
            { asset: imageAsset, type: "asset" },
            { asset: { ...imageAsset, filename: "playa.jpg", id: "asset_beach" }, type: "asset" },
          ],
          next_cursor: null,
        }),
      ),
    });
    renderDrive({ api });
    await screen.findByText("foto.jpg");

    const folderButton = screen.getByRole("button", { name: "Abrir Documentos" });
    fireEvent.keyDown(folderButton, { key: " " });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    fireEvent.keyDown(screen.getByRole("button", { name: "Abrir foto.jpg" }), { key: " " });
    const viewer = await screen.findByRole("dialog", { name: "foto.jpg" });
    expect(within(viewer).getByText(/1 de 2/)).toBeInTheDocument();

    fireEvent.keyDown(viewer, { key: "ArrowRight" });
    expect(await screen.findByRole("dialog", { name: "playa.jpg" })).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "playa.jpg" })).toHaveAttribute("src", "/api/assets/asset_beach/preview");

    fireEvent.keyDown(screen.getByRole("dialog"), { key: " " });
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  });

  it("opens the share dialog from the file menu", async () => {
    const listChats = vi.fn(async () => ({ items: [{ id: 1, kind: "saved" as const, title: "Saved Messages" }] }));
    renderDrive({ api: createApi(), shareApi: { listChats } });
    await screen.findByText("factura.pdf");

    openMenu("Acciones factura.pdf");
    fireEvent.click(screen.getByRole("menuitem", { name: "Enviar por Telegram…" }));

    const dialog = await screen.findByRole("dialog", { name: "Enviar por Telegram" });
    expect(within(dialog).getByText("factura.pdf")).toBeInTheDocument();
    expect(await within(dialog).findByRole("radio", { name: /Mensajes guardados/ })).toBeInTheDocument();
  });

  it("offers folder upload and Telegram import in the add menu", async () => {
    const listChats = vi.fn(async () => ({ items: [] }));
    renderDrive({ api: createApi(), importApi: { listChats } });
    await screen.findByText("factura.pdf");

    fireEvent.click(screen.getByRole("button", { name: "Más formas de añadir" }));
    expect(screen.getByRole("menuitem", { name: "Subir carpeta" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("menuitem", { name: "Importar de Telegram…" }));

    expect(await screen.findByRole("dialog", { name: "Importar de Telegram" })).toBeInTheDocument();
    await waitFor(() => expect(listChats).toHaveBeenCalled());
  });

  it("calls Drive scoped search with the current folder id", async () => {
    const api = createApi({
      search: vi.fn(
        async (): Promise<DriveSearchResponse> => ({
          facets: [],
          items: [
            {
              asset_id: "asset_invoice",
              id: "hit_invoice",
              processing_state: "indexed",
              reason: "nombre de archivo",
              score: 1,
              subtitle: null,
              thumbnail_url: null,
              title: "factura.pdf",
              type: "asset",
            },
          ],
          next_cursor: null,
        }),
      ),
    });

    render(<DriveBrowser api={api} initialFolderId="folder_docs" />);
    await screen.findByText("factura.pdf");

    fireEvent.change(screen.getByLabelText("Buscar en esta carpeta"), { target: { value: "factura" } });
    fireEvent.click(screen.getByRole("button", { name: "Buscar" }));

    await waitFor(() => expect(api.search).toHaveBeenCalledWith({ folderId: "folder_docs", query: "factura" }));
    expect(await screen.findByRole("button", { name: "Abrir factura.pdf" })).toBeInTheDocument();
  });
});

function openMenu(name: string) {
  const button = screen.getByRole("button", { name });
  fireEvent.click(button);
}

function submitDialog(name: string) {
  const dialog = screen.getByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name }));
}

function cardFor(name: string): HTMLElement {
  return screen.getByRole("button", { name: `Abrir ${name}` }).closest("article") as HTMLElement;
}

function fakeDataTransfer() {
  return { dropEffect: "none", effectAllowed: "all", files: [], items: [], setData: vi.fn(), types: [] };
}

function relativeFile(name: string, relativePath: string, contents = "x"): File {
  const file = new File([contents], name);
  Object.defineProperty(file, "webkitRelativePath", { value: relativePath });
  return file;
}
