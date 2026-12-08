import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { DriveFilterChips } from "../../features/drive/explorer/DriveFilterChips";
import type { DriveFilters } from "../../features/drive/explorer/types";
import { emptyDriveFilters } from "../../features/drive/explorer/types";

function renderChips(filters: DriveFilters = emptyDriveFilters) {
  const onChange = vi.fn<(filters: DriveFilters) => void>();
  render(<DriveFilterChips filters={filters} onChange={onChange} />);
  return onChange;
}

describe("DriveFilterChips", () => {
  it("renders a labelled toolbar with the three filter menus and no clear button when idle", () => {
    renderChips();

    const toolbar = screen.getByRole("toolbar", { name: "Filtros" });
    expect(within(toolbar).getByRole("button", { name: "Tipo" })).toHaveAttribute("aria-haspopup", "menu");
    expect(within(toolbar).getByRole("button", { name: "Modificado" })).toBeInTheDocument();
    expect(within(toolbar).getByRole("button", { name: "Tamaño" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Limpiar todos los filtros" })).not.toBeInTheDocument();
  });

  it("adds a kind from the Tipo menu", () => {
    const onChange = renderChips();

    fireEvent.click(screen.getByRole("button", { name: "Tipo" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "PDF" }));

    expect(onChange).toHaveBeenCalledWith({ ...emptyDriveFilters, kinds: ["pdf"] });
  });

  it("toggles a selected kind off and keeps the others in menu order", () => {
    const onChange = renderChips({ ...emptyDriveFilters, kinds: ["pdf"] });

    fireEvent.click(screen.getByRole("button", { name: "Tipo (1)" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Imagen" }));
    expect(onChange).toHaveBeenLastCalledWith({ ...emptyDriveFilters, kinds: ["image", "pdf"] });

    fireEvent.click(screen.getByRole("button", { name: "Tipo (1)" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "PDF" }));
    expect(onChange).toHaveBeenLastCalledWith({ ...emptyDriveFilters, kinds: [] });
  });

  it("picks a single modified and size option", () => {
    const onChange = renderChips();

    fireEvent.click(screen.getByRole("button", { name: "Modificado" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Últimos 7 días" }));
    expect(onChange).toHaveBeenLastCalledWith({ ...emptyDriveFilters, modified: "week" });

    fireEvent.click(screen.getByRole("button", { name: "Tamaño" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Grande (100 MB o más)" }));
    expect(onChange).toHaveBeenLastCalledWith({ ...emptyDriveFilters, size: "large" });
  });

  it("shows active filters as removable chips", () => {
    const filters: DriveFilters = { kinds: ["pdf", "image"], modified: "week", size: "small" };
    const onChange = renderChips(filters);

    fireEvent.click(screen.getByRole("button", { name: "Quitar filtro PDF" }));
    expect(onChange).toHaveBeenLastCalledWith({ ...filters, kinds: ["image"] });

    fireEvent.click(screen.getByRole("button", { name: "Quitar filtro Últimos 7 días" }));
    expect(onChange).toHaveBeenLastCalledWith({ ...filters, modified: "any" });

    fireEvent.click(screen.getByRole("button", { name: "Quitar filtro Pequeño (menos de 1 MB)" }));
    expect(onChange).toHaveBeenLastCalledWith({ ...filters, size: "any" });
  });

  it("clears every filter", () => {
    const onChange = renderChips({ kinds: ["video"], modified: "today", size: "large" });

    const clear = screen.getByRole("button", { name: "Limpiar todos los filtros" });
    expect(clear).toHaveTextContent("Limpiar");
    fireEvent.click(clear);

    expect(onChange).toHaveBeenCalledWith(emptyDriveFilters);
  });

  it("closes the menu with Escape and returns focus to the chip", () => {
    renderChips();

    const trigger = screen.getByRole("button", { name: "Modificado" });
    fireEvent.click(trigger);
    expect(screen.getByRole("menu", { name: "Modificado" })).toBeInTheDocument();

    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });
});
