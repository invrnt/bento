import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { DriveAsset, DriveFolder } from "../../api/drive";
import type { DriveEntry } from "../../features/drive/driveModel";
import type { DriveDetailsPaneActions } from "../../features/drive/explorer/DriveDetailsPane";
import { DriveDetailsPane } from "../../features/drive/explorer/DriveDetailsPane";

const asset: DriveAsset = {
  created_at: "2026-08-14T15:12:00Z",
  favorite: false,
  filename: "Estatuto Tributario.pdf",
  folder_id: "folder_tax",
  id: "asset_tax",
  kind: "document",
  mime_type: "application/pdf",
  mode: "drive",
  processing_state: "indexed",
  sha256: "abc",
  size_bytes: 3041226,
  updated_at: "2026-12-01T14:41:00Z",
};

const folder: DriveFolder = {
  created_at: "2026-01-01T00:00:00Z",
  id: "folder_law",
  name: "Leyes",
  parent_id: null,
  updated_at: "2026-11-02T10:00:00Z",
};

function fileEntry(overrides: Partial<DriveAsset> = {}, entry: Partial<DriveEntry> = {}): DriveEntry {
  const merged = { ...asset, ...overrides };
  return {
    asset: merged,
    id: merged.id,
    kind: "asset",
    mimeType: merged.mime_type,
    name: merged.filename,
    sizeBytes: merged.size_bytes,
    thumbnailUrl: null,
    updatedAt: merged.updated_at,
    ...entry,
  };
}

const folderEntry: DriveEntry = {
  folder,
  id: folder.id,
  itemCount: 8,
  kind: "folder",
  name: folder.name,
  updatedAt: folder.updated_at,
};

function makeActions(pinned = false): DriveDetailsPaneActions {
  return {
    download: vi.fn(),
    isPinned: vi.fn(() => pinned),
    open: vi.fn(),
    rename: vi.fn(),
    share: vi.fn(),
    toggleFavorite: vi.fn(),
    togglePin: vi.fn(),
  };
}

function renderPane(entries: DriveEntry[], actions = makeActions(), onClose = vi.fn()) {
  render(
    <DriveDetailsPane
      actions={actions}
      entries={entries}
      folderSummary={{ itemCount: 24, name: "Contaduría Pública", totalBytes: 3565158 }}
      location="Universidad › Contaduría Pública"
      onClose={onClose}
    />,
  );
  return screen.getByRole("complementary", { name: "Panel de detalles" });
}

function definition(pane: HTMLElement, term: string): string {
  const dt = within(pane).getByText(term, { selector: "dt" });
  return dt.nextElementSibling?.textContent ?? "";
}

const dateTime = (value: string) =>
  new Intl.DateTimeFormat("es", { dateStyle: "medium", timeStyle: "short" }).format(new Date(value));

describe("DriveDetailsPane", () => {
  it("summarises the open folder when nothing is selected and closes", () => {
    const onClose = vi.fn();
    const pane = renderPane([], makeActions(), onClose);

    expect(within(pane).getByText("Contaduría Pública")).toBeInTheDocument();
    expect(within(pane).getByText("24 elementos · 3,4 MB")).toBeInTheDocument();
    expect(within(pane).getByText("Selecciona un elemento para ver sus detalles")).toBeInTheDocument();

    fireEvent.click(within(pane).getByRole("button", { name: "Cerrar panel de detalles" }));
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("shows one file's preview, metadata and actions", () => {
    const actions = makeActions();
    const entry = fileEntry(
      { height: 1080, locally_available: true, taken_at: "2026-08-10T12:00:00Z", width: 1920 },
      { thumbnailUrl: "/thumbs/tax.webp" },
    );
    const pane = renderPane([entry], actions);

    expect(pane.querySelector("img")).toHaveAttribute("src", "/thumbs/tax.webp");
    expect(within(pane).getByText("Estatuto Tributario.pdf")).toBeInTheDocument();
    expect(within(pane).getByText("PDF · 2,9 MB")).toBeInTheDocument();
    expect(within(pane).queryByRole("img", { name: "Destacado" })).not.toBeInTheDocument();

    expect(definition(pane, "Tipo")).toBe("PDF");
    expect(definition(pane, "Tamaño")).toBe("2,9 MB (3.041.226 bytes)");
    expect(definition(pane, "Ubicación")).toBe("Universidad › Contaduría Pública");
    expect(definition(pane, "Creado")).toBe(dateTime(asset.created_at));
    expect(definition(pane, "Modificado")).toBe(dateTime(asset.updated_at));
    expect(definition(pane, "Fecha de captura")).toBe(dateTime("2026-08-10T12:00:00Z"));
    expect(definition(pane, "Dimensiones")).toBe("1920 × 1080");
    expect(within(pane).getByText("Estado", { selector: "dt" })).toBeInTheDocument();
    expect(within(pane).getByText("Disponible sin conexión")).toBeInTheDocument();

    fireEvent.click(within(pane).getByRole("button", { name: "Abrir" }));
    fireEvent.click(within(pane).getByRole("button", { name: "Compartir" }));
    fireEvent.click(within(pane).getByRole("button", { name: "Descargar" }));
    fireEvent.click(within(pane).getByRole("button", { name: "Destacar" }));
    fireEvent.click(within(pane).getByRole("button", { name: "Renombrar" }));
    expect(actions.open).toHaveBeenCalledWith(entry);
    expect(actions.share).toHaveBeenCalledWith(entry);
    expect(actions.download).toHaveBeenCalledWith(entry);
    expect(actions.toggleFavorite).toHaveBeenCalledWith(entry);
    expect(actions.rename).toHaveBeenCalledWith(entry);
  });

  it("falls back to the file icon, hides missing fields and marks favourites", () => {
    const pane = renderPane([fileEntry({ favorite: true })]);

    expect(pane.querySelector("img")).toBeNull();
    expect(pane.querySelector('[data-file-type="pdf"]')).not.toBeNull();
    expect(within(pane).getByRole("img", { name: "Destacado" })).toBeInTheDocument();
    expect(within(pane).getByRole("button", { name: "Quitar destacado" })).toBeInTheDocument();
    expect(within(pane).queryByText("Fecha de captura")).not.toBeInTheDocument();
    expect(within(pane).queryByText("Dimensiones")).not.toBeInTheDocument();
    expect(within(pane).queryByText("Disponible sin conexión")).not.toBeInTheDocument();
  });

  it("shows a folder with its count, pin toggle and rename", () => {
    const actions = makeActions(true);
    const pane = renderPane([folderEntry], actions);

    expect(within(pane).getByText("Leyes")).toBeInTheDocument();
    expect(within(pane).getByText("8 elementos")).toBeInTheDocument();
    expect(definition(pane, "Ubicación")).toBe("Universidad › Contaduría Pública");
    expect(definition(pane, "Modificado")).toBe(dateTime(folder.updated_at));
    expect(within(pane).queryByRole("button", { name: "Compartir" })).not.toBeInTheDocument();

    fireEvent.click(within(pane).getByRole("button", { name: "Quitar de fijadas" }));
    fireEvent.click(within(pane).getByRole("button", { name: "Abrir" }));
    fireEvent.click(within(pane).getByRole("button", { name: "Renombrar" }));
    expect(actions.togglePin).toHaveBeenCalledWith(folderEntry);
    expect(actions.open).toHaveBeenCalledWith(folderEntry);
    expect(actions.rename).toHaveBeenCalledWith(folderEntry);
  });

  it("offers to pin a folder that is not pinned", () => {
    const pane = renderPane([folderEntry], makeActions(false));

    expect(within(pane).getByRole("button", { name: "Fijar" })).toBeInTheDocument();
  });

  it("summarises several entries with total size, kinds and the first names", () => {
    const files = Array.from({ length: 5 }, (_, index) =>
      fileEntry({ filename: `doc-${index}.pdf`, id: `asset_${index}`, size_bytes: 1024 * 1024 }),
    );
    const folders = [folderEntry, { ...folderEntry, id: "folder_two", name: "Otra" }];
    const pane = renderPane([...files, ...folders]);

    expect(within(pane).getByText("7 elementos seleccionados")).toBeInTheDocument();
    expect(definition(pane, "Tamaño total")).toBe("5 MB");

    const kinds = within(pane).getByRole("list", { name: "Tipos" });
    const rows = within(kinds)
      .getAllByRole("listitem")
      .map((row) => row.textContent);
    expect(rows).toEqual(["PDF5", "Carpeta2"]);

    expect(within(pane).getByText("doc-0.pdf")).toBeInTheDocument();
    expect(within(pane).getByText("doc-4.pdf")).toBeInTheDocument();
    expect(within(pane).queryByText("Leyes")).not.toBeInTheDocument();
    expect(within(pane).getByText("y 2 más")).toBeInTheDocument();
  });
});
