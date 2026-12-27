import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { DriveAsset, DriveFolder, DriveQuickAccess } from "../../api/drive";
import type { MenuItem } from "../../components/Menu";
import type { DriveDragItem } from "../../features/drive/dragMove";
import { endDriveDrag, startDriveDrag } from "../../features/drive/dragMove";
import { DriveNavPane } from "../../features/drive/explorer/DriveNavPane";
import type { QuickAccessState } from "../../features/drive/explorer/useQuickAccess";

function folder(id: string, name: string, position: number): DriveFolder {
  return {
    created_at: "2026-01-01T00:00:00Z",
    id,
    name,
    parent_id: null,
    pin_position: position,
    updated_at: "2026-01-01T00:00:00Z",
  };
}

function asset(id: string, filename: string, favorite = false): DriveAsset {
  return {
    created_at: "2026-01-01T00:00:00Z",
    favorite,
    filename,
    folder_id: null,
    id,
    kind: "document",
    mime_type: "application/pdf",
    mode: "drive",
    processing_state: "ready",
    sha256: id,
    size_bytes: 1024,
    updated_at: "2025-03-04T10:00:00Z",
  };
}

const sample: DriveQuickAccess = {
  pinned: [
    { folder: folder("a", "Alfa", 1), item_count: 2 },
    { folder: folder("b", "Beta", 2), item_count: 0 },
    { folder: folder("c", "Gamma", 3), item_count: 5 },
  ],
  recent: ["1", "2", "3", "4", "5", "6"].map((id) => asset(`r${id}`, `reciente-${id}.pdf`)),
  starred: [asset("s1", "estrella.pdf", true)],
};

function quickAccessState(overrides: Partial<QuickAccessState> = {}): QuickAccessState {
  return {
    data: sample,
    error: null,
    isPinned: (id) => sample.pinned.some((entry) => entry.folder.id === id),
    loading: false,
    pin: vi.fn(async () => {}),
    refetch: vi.fn(async () => {}),
    unpin: vi.fn(async () => {}),
    ...overrides,
  };
}

type Extra = { onPinError?: () => void; onUnpinError?: () => void };

function renderPane(quickAccess = quickAccessState(), extra: Extra = {}) {
  const onNavigate = vi.fn();
  const onOpenAsset = vi.fn();
  const folderMenu = vi.fn((target: { id: string | null; name: string }): MenuItem[] => [
    { id: "open", label: `Abrir ${target.name}` },
  ]);
  render(
    <DriveNavPane
      currentFolderId="b"
      folderMenu={folderMenu}
      onNavigate={onNavigate}
      onOpenAsset={onOpenAsset}
      quickAccess={quickAccess}
      tree={<p>árbol</p>}
      {...extra}
    />,
  );
  return { folderMenu, onNavigate, onOpenAsset, quickAccess };
}

function dataTransfer() {
  return { dropEffect: "none", effectAllowed: "all", setData: vi.fn(), types: [] as string[] };
}

/** Starts one of Drive's own drags, as a grid card or a tree row would. */
function DragSource({ items }: { items: DriveDragItem[] }) {
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: test drag source
    <div data-testid="source" draggable onDragStart={(event) => startDriveDrag(event, items)}>
      origen
    </div>
  );
}

afterEach(() => endDriveDrag());

describe("DriveNavPane", () => {
  it("lists pinned folders, recent and starred files, and the tree", () => {
    const { onNavigate, onOpenAsset } = renderPane();

    expect(screen.getByRole("complementary", { name: "Navegación de Drive" })).toBeInTheDocument();
    const pinned = screen.getByRole("list", { name: "Fijadas" });
    expect(
      within(pinned)
        .getAllByRole("button")
        .map((button) => button.textContent),
    ).toEqual(["Alfa", "Beta", "Gamma"]);
    expect(within(pinned).getByRole("button", { name: "Beta" })).toHaveAttribute("aria-current", "true");
    expect(within(pinned).getByRole("button", { name: "Alfa" })).not.toHaveAttribute("aria-current");

    fireEvent.click(within(pinned).getByRole("button", { name: "Alfa" }));
    expect(onNavigate).toHaveBeenCalledWith("a");

    expect(screen.getByText("reciente-5.pdf")).toBeInTheDocument();
    expect(screen.queryByText("reciente-6.pdf")).not.toBeInTheDocument();
    fireEvent.click(screen.getByText("reciente-2.pdf"));
    expect(onOpenAsset).toHaveBeenCalledWith(sample.recent[1]);

    fireEvent.click(screen.getByText("estrella.pdf"));
    expect(onOpenAsset).toHaveBeenLastCalledWith(sample.starred[0]);

    expect(screen.getByRole("heading", { name: "Carpetas" })).toBeInTheDocument();
    expect(screen.getByText("árbol")).toBeInTheDocument();
  });

  it("collapses and expands a section", () => {
    renderPane();

    const toggle = screen.getByRole("button", { name: "Recientes" });
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByText("reciente-1.pdf")).not.toBeVisible();
    fireEvent.click(toggle);
    expect(screen.getByText("reciente-1.pdf")).toBeVisible();
  });

  it("shows hints for empty sections and hides an empty starred list", () => {
    renderPane(quickAccessState({ data: { pinned: [], recent: [], starred: [] } }));

    expect(screen.getByText("Arrastra una carpeta aquí o usa clic derecho › Fijar")).toBeInTheDocument();
    expect(screen.getByText("Sin archivos recientes")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Destacados" })).not.toBeInTheDocument();
  });

  it("shows loading, then an error with a retry link", () => {
    const { unmount } = render(
      <DriveNavPane
        currentFolderId={null}
        folderMenu={() => []}
        onNavigate={vi.fn()}
        onOpenAsset={vi.fn()}
        quickAccess={quickAccessState({ data: null, loading: true })}
        tree={null}
      />,
    );
    expect(screen.getAllByText("Cargando…").length).toBeGreaterThan(0);
    unmount();

    const { quickAccess } = renderPane(quickAccessState({ data: null, error: new Error("offline") }));
    fireEvent.click(screen.getByRole("button", { name: "Reintentar" }));
    expect(quickAccess.refetch).toHaveBeenCalled();
  });

  it("offers the folder menu plus reorder and unpin entries on right-click", async () => {
    const onUnpinError = vi.fn();
    const unpin = vi.fn(async () => {
      throw new Error("nope");
    });
    const { folderMenu, quickAccess } = renderPane(quickAccessState({ unpin }), { onUnpinError });

    fireEvent.contextMenu(screen.getByRole("button", { name: "Alfa" }));
    const menu = await screen.findByRole("menu", { name: "Acciones Alfa" });
    expect(folderMenu).toHaveBeenLastCalledWith({ id: "a", name: "Alfa" });
    expect(within(menu).getByRole("menuitem", { name: "Abrir Alfa" })).toBeInTheDocument();
    expect(within(menu).getByRole("menuitem", { name: "Mover arriba" })).toHaveAttribute("aria-disabled", "true");

    fireEvent.click(within(menu).getByRole("menuitem", { name: "Mover abajo" }));
    expect(quickAccess.pin).toHaveBeenCalledWith({ id: "a", name: "Alfa" }, "c");
    await waitFor(() => expect(screen.queryByRole("menu")).not.toBeInTheDocument());

    fireEvent.contextMenu(screen.getByRole("button", { name: "Gamma" }));
    const gammaMenu = await screen.findByRole("menu", { name: "Acciones Gamma" });
    fireEvent.click(within(gammaMenu).getByRole("menuitem", { name: "Quitar de fijadas" }));
    expect(unpin).toHaveBeenCalledWith("c");
    await waitFor(() => expect(onUnpinError).toHaveBeenCalled());
  });

  it("pins Drive folders dropped on the section, before the hovered row", async () => {
    const { quickAccess } = renderPane();
    render(
      <DragSource
        items={[
          { id: "x", kind: "folder", name: "Equis", parentId: null },
          { id: "f", kind: "asset", name: "foto.jpg", parentId: null },
        ]}
      />,
    );
    const transfer = dataTransfer();
    const target = screen.getByRole("button", { name: "Beta" });

    fireEvent.dragStart(screen.getByTestId("source"), { dataTransfer: transfer });
    fireEvent.dragOver(target, { dataTransfer: transfer });
    expect(screen.getByText("Fijar")).toBeInTheDocument();
    expect(screen.getByTestId("pinned-drop-line")).toBeInTheDocument();

    fireEvent.drop(target, { dataTransfer: transfer });
    await waitFor(() => expect(quickAccess.pin).toHaveBeenCalledTimes(1));
    expect(quickAccess.pin).toHaveBeenCalledWith({ id: "x", name: "Equis" }, "b");
    expect(screen.queryByText("Fijar")).not.toBeInTheDocument();
    expect(screen.queryByTestId("pinned-drop-line")).not.toBeInTheDocument();
  });

  it("pins at the end when dropped on the empty hint, and reports failures", async () => {
    const onPinError = vi.fn();
    const pin = vi.fn(async () => {
      throw new Error("nope");
    });
    renderPane(quickAccessState({ data: { pinned: [], recent: [], starred: [] }, pin }), { onPinError });
    render(<DragSource items={[{ id: "x", kind: "folder", name: "Equis", parentId: null }]} />);
    const transfer = dataTransfer();
    const hint = screen.getByText("Arrastra una carpeta aquí o usa clic derecho › Fijar");

    fireEvent.dragStart(screen.getByTestId("source"), { dataTransfer: transfer });
    fireEvent.dragOver(hint, { dataTransfer: transfer });
    fireEvent.drop(hint, { dataTransfer: transfer });

    await waitFor(() => expect(onPinError).toHaveBeenCalled());
    expect(pin).toHaveBeenCalledWith({ id: "x", name: "Equis" }, null);
  });

  it("ignores drags without folders", () => {
    const { quickAccess } = renderPane();
    render(<DragSource items={[{ id: "f", kind: "asset", name: "foto.jpg", parentId: null }]} />);
    const transfer = dataTransfer();
    const target = screen.getByRole("button", { name: "Beta" });

    fireEvent.dragStart(screen.getByTestId("source"), { dataTransfer: transfer });
    fireEvent.dragOver(target, { dataTransfer: transfer });
    expect(screen.queryByText("Fijar")).not.toBeInTheDocument();
    fireEvent.drop(target, { dataTransfer: transfer });
    expect(quickAccess.pin).not.toHaveBeenCalled();
  });

  it("reorders a pinned folder dragged within the list", async () => {
    const { quickAccess } = renderPane();
    const transfer = dataTransfer();
    const gamma = screen.getByRole("button", { name: "Gamma" });
    const alfa = screen.getByRole("button", { name: "Alfa" });

    fireEvent.dragStart(gamma, { dataTransfer: transfer });
    expect(transfer.setData).toHaveBeenCalledWith("application/x-bento-pinned-folder", "c");
    fireEvent.dragOver(alfa, { dataTransfer: transfer });
    // Reordering is not a new pin: no "Fijar" badge.
    expect(screen.queryByText("Fijar")).not.toBeInTheDocument();
    expect(screen.getByTestId("pinned-drop-line")).toBeInTheDocument();

    fireEvent.drop(alfa, { dataTransfer: transfer });
    await waitFor(() => expect(quickAccess.pin).toHaveBeenCalledWith({ id: "c", name: "Gamma" }, "a"));
  });
});
