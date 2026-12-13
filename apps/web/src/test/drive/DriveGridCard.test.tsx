import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { DriveGridCardProps } from "../../features/drive/DriveEntryCards";
import { DriveGridCard } from "../../features/drive/DriveEntryCards";
import type { EntryHandlers } from "../../features/drive/driveHandlers";
import type { DriveEntry } from "../../features/drive/driveModel";

function makeHandlers(): EntryHandlers {
  return {
    activate: vi.fn(),
    addToAlbum: vi.fn(),
    albums: { status: "idle" },
    browserTabs: true,
    contextHeading: () => undefined,
    contextItems: () => [],
    copyLink: vi.fn(),
    copyName: vi.fn(),
    createAlbum: vi.fn(),
    createFolder: vi.fn(),
    cut: vi.fn(),
    delete: vi.fn(),
    download: vi.fn(),
    dragItems: () => [],
    folderPath: [],
    isSelected: () => false,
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

const file: DriveEntry = { id: "a1", kind: "asset", name: "factura.pdf", updatedAt: "2026-12-01T10:00:00Z" };
const folder: DriveEntry = { id: "f1", kind: "folder", name: "Impuestos", updatedAt: "2026-12-01T10:00:00Z" };

type Extra = Partial<DriveGridCardProps>;

function renderCard(entry: DriveEntry, extra: Extra = {}) {
  const handlers = makeHandlers();
  const props = {
    cut: false,
    entry,
    handlers,
    index: 3,
    onToggleSelection: vi.fn(),
    searchMode: false,
    selected: false,
    selectionMode: false,
    ...extra,
  };
  const view = render(<DriveGridCard {...props} />);
  return { handlers, props, view };
}

describe("DriveGridCard", () => {
  it("opens through the card button and keeps the entry index", () => {
    const { handlers } = renderCard(file);
    const open = screen.getByRole("button", { name: "Abrir factura.pdf" });
    expect(open).toHaveAttribute("data-entry-index", "3");
    expect(open).toHaveTextContent("factura.pdf");
    fireEvent.click(open);
    expect(handlers.activate).toHaveBeenCalledTimes(1);
    expect(open.closest("article")).toHaveAttribute("draggable", "true");
  });

  it("swaps the name for an inline editor outside the open button while renaming", () => {
    const onRenameSubmit = vi.fn();
    const { handlers } = renderCard(file, { onRenameCancel: vi.fn(), onRenameSubmit, renaming: true });
    const input = screen.getByRole("textbox", { name: "Nuevo nombre de factura.pdf" });
    const open = screen.getByRole("button", { name: "Abrir factura.pdf" });
    expect(open).not.toContainElement(input);
    expect(input).toHaveFocus();
    expect(open.closest("article")).toHaveAttribute("draggable", "false");

    fireEvent.click(input);
    expect(handlers.activate).not.toHaveBeenCalled();

    fireEvent.change(input, { target: { value: "factura 2026.pdf" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onRenameSubmit).toHaveBeenCalledWith("factura 2026.pdf");
  });

  it("cancels the rename with Escape", () => {
    const onRenameCancel = vi.fn();
    renderCard(folder, { onRenameCancel, onRenameSubmit: vi.fn(), renaming: true });
    fireEvent.keyDown(screen.getByRole("textbox", { name: "Nuevo nombre de Impuestos" }), { key: "Escape" });
    expect(onRenameCancel).toHaveBeenCalledTimes(1);
  });

  it("marks pinned folders only", () => {
    renderCard(folder, { pinned: true });
    expect(screen.getByText("Fijada")).toHaveClass("sr-only");
  });

  it("does not mark files as pinned", () => {
    renderCard(file, { pinned: true });
    expect(screen.queryByText("Fijada")).not.toBeInTheDocument();
  });

  it("dims cut entries, rings the selection and renders compact density", () => {
    renderCard(file, { cut: true, density: "compact", selected: true });
    const article = screen.getByRole("button", { name: "Abrir factura.pdf" }).closest("article");
    expect(article).toHaveClass("opacity-50", "ring-accent", "p-1");
    expect(screen.getByRole("checkbox", { name: /factura\.pdf/ })).toBeChecked();
  });
});
