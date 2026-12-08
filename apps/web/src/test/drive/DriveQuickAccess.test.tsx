import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { DriveAsset, DriveQuickAccess as DriveQuickAccessData } from "../../api/drive";
import { DriveQuickAccess } from "../../features/drive/explorer/DriveQuickAccess";
import type { QuickAccessState } from "../../features/drive/explorer/useQuickAccess";

const now = new Date(2026, 11, 6, 12, 0);

function asset(id: string, filename: string, created: Date, updated: Date = created): DriveAsset {
  return {
    created_at: created.toISOString(),
    favorite: false,
    filename,
    folder_id: null,
    id,
    kind: "document",
    mime_type: filename.endsWith(".jpg") ? "image/jpeg" : "application/pdf",
    mode: "drive",
    processing_state: "ready",
    sha256: id,
    size_bytes: 1024,
    updated_at: updated.toISOString(),
  };
}

function folder(id: string, name: string, itemCount: number) {
  const stamp = "2026-01-01T00:00:00Z";
  return {
    folder: { created_at: stamp, id, name, parent_id: null, pin_position: 1, updated_at: stamp },
    item_count: itemCount,
  };
}

const recent = [
  asset("a1", "Estatuto Tributario.pdf", new Date(2026, 10, 1, 8, 0), new Date(2026, 11, 6, 9, 41)),
  asset("a2", "IMG_2041.jpg", new Date(2026, 11, 5, 21, 5)),
  asset("a3", "Notas.pdf", new Date(2026, 11, 3, 10, 0)),
  asset("a4", "Taller.pdf", new Date(2026, 11, 2, 10, 0)),
  asset("a5", "Quinto.pdf", new Date(2026, 11, 1, 10, 0)),
];

function state(data: DriveQuickAccessData | null): QuickAccessState {
  return {
    data,
    error: null,
    isPinned: () => false,
    loading: false,
    pin: async () => {},
    refetch: async () => {},
    unpin: async () => {},
  };
}

function renderQuick(data: DriveQuickAccessData | null, collapsed = false) {
  const props = {
    onCollapsedChange: vi.fn(),
    onNavigate: vi.fn(),
    onOpenAsset: vi.fn(),
    onUnpin: vi.fn(),
    thumbnailUrl: vi.fn((item: DriveAsset) => `/thumb/${item.id}`),
  };
  const view = render(<DriveQuickAccess collapsed={collapsed} now={now} quickAccess={state(data)} {...props} />);
  return { ...props, ...view };
}

describe("DriveQuickAccess", () => {
  it("renders nothing without data or when both lists are empty", () => {
    const { container, rerender } = renderQuick(null);
    expect(container).toBeEmptyDOMElement();

    rerender(
      <DriveQuickAccess
        collapsed={false}
        onCollapsedChange={vi.fn()}
        onNavigate={vi.fn()}
        onOpenAsset={vi.fn()}
        onUnpin={vi.fn()}
        quickAccess={state({ pinned: [], recent: [], starred: [recent[0]] })}
        thumbnailUrl={() => null}
      />,
    );
    expect(container).toBeEmptyDOMElement();
  });

  it("shows up to four recent files with the reason and opens them", () => {
    const { onOpenAsset } = renderQuick({ pinned: [], recent, starred: [] });

    expect(screen.getByRole("region", { name: "Acceso rápido" })).toBeInTheDocument();
    expect(screen.getByText("Según lo que modificas y subes")).toBeInTheDocument();
    const list = screen.getByRole("list", { name: "Archivos recientes" });
    expect(within(list).getAllByRole("listitem")).toHaveLength(4);
    expect(screen.queryByText("Quinto.pdf")).not.toBeInTheDocument();

    const modified = screen.getByRole("button", { name: "Abrir Estatuto Tributario.pdf" });
    expect(modified).toHaveAccessibleDescription("Modificado hoy, 9:41");
    expect(screen.getByRole("button", { name: "Abrir IMG_2041.jpg" })).toHaveAccessibleDescription(
      "Subido ayer, 21:05",
    );
    expect(screen.getByRole("button", { name: "Abrir Notas.pdf" })).toHaveAccessibleDescription(/^Subido el 3 dic/);

    fireEvent.click(modified);
    expect(onOpenAsset).toHaveBeenCalledWith(recent[0]);
  });

  it("uses the thumbnail for previewable files", () => {
    const { container, thumbnailUrl } = renderQuick({ pinned: [], recent: [recent[1]], starred: [] });
    expect(thumbnailUrl).toHaveBeenCalledWith(recent[1]);
    expect(container.querySelector('img[src="/thumb/a2"]')).not.toBeNull();
  });

  it("toggles collapsed and shows only the header while collapsed", () => {
    const data = { pinned: [folder("f1", "Facturas", 38)], recent, starred: [] };
    const first = renderQuick(data);
    const hide = screen.getByRole("button", { name: "Ocultar" });
    expect(hide).toHaveAttribute("aria-expanded", "true");
    fireEvent.click(hide);
    expect(first.onCollapsedChange).toHaveBeenCalledWith(true);
    first.unmount();

    const second = renderQuick(data, true);
    const show = screen.getByRole("button", { name: "Mostrar" });
    expect(show).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("list")).not.toBeInTheDocument();
    expect(screen.queryByText("Carpetas fijadas")).not.toBeInTheDocument();
    fireEvent.click(show);
    expect(second.onCollapsedChange).toHaveBeenCalledWith(false);
  });

  it("lists pinned folders with counts, navigation and unpin", () => {
    const { onNavigate, onUnpin } = renderQuick({
      pinned: [folder("f1", "Facturas 2026", 38), folder("f2", "Proyecto", 1)],
      recent: [],
      starred: [],
    });

    const pinned = screen.getByRole("list", { name: "Carpetas fijadas" });
    expect(within(pinned).getByText("38 elementos")).toBeInTheDocument();
    expect(within(pinned).getByText("1 elemento")).toBeInTheDocument();

    fireEvent.click(within(pinned).getByRole("button", { name: /Facturas 2026/ }));
    expect(onNavigate).toHaveBeenCalledWith("f1");

    const unpinButtons = within(pinned).getAllByRole("button", { name: "Quitar de fijadas" });
    fireEvent.click(unpinButtons[1]);
    expect(onUnpin).toHaveBeenCalledWith("f2");
    expect(onNavigate).toHaveBeenCalledTimes(1);
  });

  it("opens a context menu on a pinned folder", async () => {
    const { onNavigate, onUnpin } = renderQuick({ pinned: [folder("f1", "Facturas", 3)], recent, starred: [] });

    fireEvent.contextMenu(screen.getByRole("button", { name: /Facturas/ }));
    const menu = await screen.findByRole("menu", { name: "Acciones Facturas" });
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Abrir" }));
    expect(onNavigate).toHaveBeenCalledWith("f1");
    await waitFor(() => expect(screen.queryByRole("menu")).not.toBeInTheDocument());

    fireEvent.contextMenu(screen.getByRole("button", { name: /Facturas/ }));
    const again = await screen.findByRole("menu", { name: "Acciones Facturas" });
    fireEvent.click(within(again).getByRole("menuitem", { name: "Quitar de fijadas" }));
    expect(onUnpin).toHaveBeenCalledWith("f1");
  });

  it("hints how to pin when there are no pinned folders", () => {
    renderQuick({ pinned: [], recent, starred: [] });
    expect(screen.getByText("Fija carpetas con clic derecho › Fijar o arrastrándolas a «Fijadas»")).toBeInTheDocument();
    expect(screen.queryByText("Carpetas fijadas")).not.toBeInTheDocument();
  });
});
