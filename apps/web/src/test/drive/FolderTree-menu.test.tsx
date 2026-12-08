import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { DriveApi, DriveFolder, DriveItemsResponse } from "../../api/drive";
import type { MenuItem } from "../../components/Menu";
import { FolderTree } from "../../features/drive/FolderTree";
import { explorerApiFakes } from "./explorerApiFakes";

const folder: DriveFolder = {
  created_at: "2026-01-01T00:00:00Z",
  id: "folder_docs",
  name: "Documentos",
  parent_id: null,
  updated_at: "2026-01-01T00:00:00Z",
};

function createApi(): DriveApi {
  return {
    createFolder: vi.fn(),
    deleteAsset: vi.fn(),
    deleteFolder: vi.fn(),
    downloadUrl: (assetId) => `/api/assets/${assetId}/download`,
    listItems: vi.fn(
      async ({ folderId }): Promise<DriveItemsResponse> => ({
        breadcrumbs: [],
        items: folderId === null ? [{ folder, type: "folder" }] : [],
        next_cursor: null,
      }),
    ),
    moveAsset: vi.fn(),
    moveFolder: vi.fn(),
    ...explorerApiFakes(),
    previewUrl: (assetId) => `/api/assets/${assetId}/preview`,
    renameAsset: vi.fn(),
    renameFolder: vi.fn(),
    search: vi.fn(),
    thumbnailUrl: (assetId) => `/api/assets/${assetId}/thumbnail`,
    uploadFiles: vi.fn(),
  };
}

function renderTree(folderMenu?: (target: { id: string | null; name: string }) => MenuItem[]) {
  const onNavigate = vi.fn();
  render(
    <FolderTree
      api={createApi()}
      breadcrumbs={[]}
      currentFolderId={null}
      folderMenu={folderMenu}
      onMoveItems={vi.fn()}
      onNavigate={onNavigate}
      reloadKey={0}
    />,
  );
  return { onNavigate };
}

describe("FolderTree context menu", () => {
  it("opens the folder menu on the Root row and on a folder row", async () => {
    const onOpen = vi.fn();
    const folderMenu = vi.fn((target: { id: string | null; name: string }): MenuItem[] => [
      { id: "open", label: `Abrir ${target.name}`, onSelect: () => onOpen(target.id) },
      { id: "new", label: "Nueva carpeta" },
    ]);
    const { onNavigate } = renderTree(folderMenu);

    const folderButton = await screen.findByRole("button", { name: "Documentos" });

    fireEvent.contextMenu(screen.getByRole("button", { name: "Raíz" }));
    const rootMenu = await screen.findByRole("menu", { name: "Acciones Raíz" });
    expect(folderMenu).toHaveBeenLastCalledWith({ id: null, name: "Raíz" });
    expect(within(rootMenu).getByRole("menuitem", { name: "Nueva carpeta" })).toBeInTheDocument();
    fireEvent.click(within(rootMenu).getByRole("menuitem", { name: "Abrir Raíz" }));
    expect(onOpen).toHaveBeenCalledWith(null);
    await waitFor(() => expect(screen.queryByRole("menu")).not.toBeInTheDocument());

    fireEvent.contextMenu(folderButton);
    const folderMenuElement = await screen.findByRole("menu", { name: "Acciones Documentos" });
    expect(folderMenu).toHaveBeenLastCalledWith({ id: "folder_docs", name: "Documentos" });
    fireEvent.click(within(folderMenuElement).getByRole("menuitem", { name: "Abrir Documentos" }));
    expect(onOpen).toHaveBeenLastCalledWith("folder_docs");

    // The row buttons keep working with the menu wrapper in place.
    fireEvent.click(folderButton);
    expect(onNavigate).toHaveBeenCalledWith("folder_docs");
  });

  it("renders no context menu without folderMenu", async () => {
    renderTree();

    const folderButton = await screen.findByRole("button", { name: "Documentos" });
    fireEvent.contextMenu(folderButton);
    fireEvent.contextMenu(screen.getByRole("button", { name: "Raíz" }));

    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(folderButton.parentElement).not.toHaveAttribute("data-state");
  });
});
