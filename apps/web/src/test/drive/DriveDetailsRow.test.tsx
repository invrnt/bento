import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { DriveAsset } from "../../api/drive";
import type { EntryHandlers } from "../../features/drive/driveHandlers";
import type { DriveEntry } from "../../features/drive/driveModel";
import { formatBytes } from "../../features/drive/driveModel";
import type { DriveDetailsRowProps } from "../../features/drive/explorer/DriveDetailsRow";
import { DriveDetailsRow } from "../../features/drive/explorer/DriveDetailsRow";
import type { InlineRenameProps } from "../../features/drive/explorer/InlineRename";
import { formatDate } from "../../lib/format";

// InlineRename has its own tests; a plain input stands in for it here.
vi.mock("../../features/drive/explorer/InlineRename", () => ({
  InlineRename: ({ label, onCancel, onSubmit, value }: InlineRenameProps) => (
    <input
      aria-label={label}
      defaultValue={value}
      onKeyDown={(event) => {
        if (event.key === "Enter") {
          onSubmit(event.currentTarget.value);
        } else if (event.key === "Escape") {
          onCancel();
        }
      }}
    />
  ),
}));

function handlers(): EntryHandlers {
  return {
    activate: vi.fn(),
    addToAlbum: vi.fn(),
    albums: { status: "idle" },
    browserTabs: true,
    contextHeading: vi.fn(() => undefined),
    contextItems: vi.fn(() => []),
    copyLink: vi.fn(),
    copyName: vi.fn(),
    createAlbum: vi.fn(),
    createFolder: vi.fn(),
    cut: vi.fn(),
    delete: vi.fn(),
    download: vi.fn(),
    dragItems: vi.fn(() => []),
    folderPath: [],
    isSelected: vi.fn(() => false),
    loadAlbums: vi.fn(),
    move: vi.fn(),
    moveInto: vi.fn(),
    navigate: vi.fn(),
    onContextOpen: vi.fn(),
    openInNewTab: vi.fn(),
    openLocation: vi.fn(),
    quickLook: vi.fn(),
    rename: vi.fn(),
    share: vi.fn(),
    toggleFavorite: vi.fn(),
    isPinned: vi.fn(() => false),
    togglePin: vi.fn(),
    toggleSelection: vi.fn(),
  };
}

function asset(overrides: Partial<DriveAsset> = {}): DriveAsset {
  return {
    created_at: "2026-12-01T10:00:00Z",
    favorite: false,
    filename: "factura.pdf",
    folder_id: null,
    id: "asset-1",
    kind: "document",
    mime_type: "application/pdf",
    mode: "drive",
    processing_state: "indexed",
    remote_state: "remote",
    sha256: "abc",
    size_bytes: 2048,
    updated_at: "2026-12-01T10:00:00Z",
    ...overrides,
  };
}

const fileEntry: DriveEntry = {
  asset: asset(),
  id: "asset-1",
  kind: "asset",
  mimeType: "application/pdf",
  name: "factura.pdf",
  processingState: "indexed",
  sizeBytes: 2048,
  updatedAt: "2026-12-01T10:00:00Z",
};

const folderEntry: DriveEntry = {
  id: "folder-1",
  itemCount: 8,
  kind: "folder",
  name: "Talleres",
  updatedAt: "2026-11-28T10:00:00Z",
};

function renderRow(overrides: Partial<DriveDetailsRowProps> = {}) {
  const props: DriveDetailsRowProps = {
    cut: false,
    density: "comfortable",
    entry: fileEntry,
    handlers: handlers(),
    index: 3,
    onRenameCancel: vi.fn(),
    onRenameSubmit: vi.fn(),
    onToggleSelection: vi.fn(),
    renaming: false,
    searchMode: false,
    selected: false,
    selectionMode: false,
    ...overrides,
  };
  const view = render(<DriveDetailsRow {...props} />);
  return { ...view, props };
}

describe("DriveDetailsRow", () => {
  it("shows a file's date, kind, size and sync state, and its share and download actions", () => {
    const { props } = renderRow();

    expect(screen.getByText(formatDate(fileEntry.updatedAt))).toBeInTheDocument();
    expect(screen.getByText("PDF")).toBeInTheDocument();
    expect(screen.getByText(formatBytes(2048))).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "En Telegram" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Compartir" }));
    expect(props.handlers.share).toHaveBeenCalledWith(fileEntry);
    fireEvent.click(screen.getByRole("button", { name: "Descargar" }));
    expect(props.handlers.download).toHaveBeenCalledWith(fileEntry);
    expect(screen.getByRole("button", { name: "Acciones factura.pdf" })).toBeInTheDocument();
  });

  it("shows a folder's item count and no file actions or sync state", () => {
    renderRow({ entry: folderEntry });

    expect(screen.getByText("8 elementos")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Compartir" })).not.toBeInTheDocument();
    expect(screen.queryByRole("img", { name: "En Telegram" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Acciones Talleres" })).toBeInTheDocument();
  });

  it("uses the singular for one item and a dash for an unknown count", () => {
    const { unmount } = renderRow({ entry: { ...folderEntry, itemCount: 1 } });
    expect(screen.getByText("1 elemento")).toBeInTheDocument();
    unmount();

    renderRow({ entry: { ...folderEntry, itemCount: null } });
    expect(screen.getAllByText("—").length).toBeGreaterThan(0);
  });

  it("activates the entry with its index on click and exposes it for keyboard focus", () => {
    const { props } = renderRow();

    const open = screen.getByRole("button", { name: "Abrir factura.pdf" });
    expect(open).toHaveAttribute("data-entry-index", "3");
    fireEvent.click(open, { shiftKey: true });
    expect(props.handlers.activate).toHaveBeenCalledWith(fileEntry, 3, expect.objectContaining({ shiftKey: true }));
  });

  it("dims cut entries with a marker and highlights selected ones with a checked box", () => {
    const { container, props } = renderRow({ cut: true, selected: true });

    const row = container.querySelector("article");
    expect(row).toHaveClass("opacity-50");
    expect(row).toHaveClass("bg-accent-soft");
    expect(screen.getByText("Cortado")).toBeInTheDocument();

    const checkbox = screen.getByRole("checkbox", { name: "Deseleccionar factura.pdf" });
    expect(checkbox).toBeChecked();
    fireEvent.click(checkbox);
    expect(props.onToggleSelection).toHaveBeenCalledWith(fileEntry, 3, false);
  });

  it("sizes the row by density", () => {
    const { container, unmount } = renderRow({ density: "comfortable" });
    expect(container.querySelector("article")).toHaveStyle({ height: "56px" });
    unmount();

    const compact = renderRow({ density: "compact" });
    expect(compact.container.querySelector("article")).toHaveStyle({ height: "40px" });
  });

  it("shows why a search result matched", () => {
    renderRow({ entry: { ...fileEntry, reason: "Coincide con el texto" }, searchMode: true });
    expect(screen.getByText("Coincide con el texto")).toBeInTheDocument();
  });

  it("swaps the name for an inline editor while renaming", () => {
    const { container, props } = renderRow({ renaming: true });

    expect(screen.queryByRole("button", { name: "Abrir factura.pdf" })).not.toBeInTheDocument();
    expect(container.querySelector("article")).toHaveAttribute("draggable", "false");
    const input = screen.getByRole("textbox", { name: "Nuevo nombre de factura.pdf" });
    expect(input).toHaveValue("factura.pdf");

    fireEvent.change(input, { target: { value: "recibo.pdf" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(props.onRenameSubmit).toHaveBeenCalledWith("recibo.pdf");
    fireEvent.keyDown(input, { key: "Escape" });
    expect(props.onRenameCancel).toHaveBeenCalledOnce();
  });

  it("is draggable when not renaming", () => {
    const { container } = renderRow();
    expect(container.querySelector("article")).toHaveAttribute("draggable", "true");
  });
});
