import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { ActionContextMenu } from "./ActionContextMenu";
import type { MenuItem } from "./Menu";
import { Menu } from "./Menu";

function items(onRename: () => void, onAlbum: () => void): MenuItem[] {
  return [
    { id: "rename", label: "Renombrar", onSelect: onRename, shortcut: "F2" },
    {
      id: "album",
      items: [{ id: "trip", label: "Viaje", onSelect: onAlbum }],
      label: "Añadir a álbum",
    },
  ];
}

describe("context menus", () => {
  it("flattens submenus under a heading in the dropdown menu and shows shortcuts", () => {
    const onAlbum = vi.fn();
    render(<Menu items={items(vi.fn(), onAlbum)} label="Acciones" trigger="…" />);

    fireEvent.click(screen.getByRole("button", { name: "Acciones" }));

    expect(screen.getByRole("menuitem", { name: "Renombrar" })).toHaveTextContent("F2");
    expect(screen.getByText("Añadir a álbum")).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Añadir a álbum" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("menuitem", { name: "Viaje" }));
    expect(onAlbum).toHaveBeenCalledOnce();
  });

  it("opens on right click with a heading, lazy items, a shortcut and a submenu", () => {
    const onRename = vi.fn();
    const build = vi.fn(() => items(onRename, vi.fn()));
    const onOpenChange = vi.fn();
    render(
      <ActionContextMenu heading="3 elementos" items={build} label="Acciones de foto" onOpenChange={onOpenChange}>
        <div>foto.jpg</div>
      </ActionContextMenu>,
    );

    expect(build).not.toHaveBeenCalled();
    fireEvent.contextMenu(screen.getByText("foto.jpg"));

    expect(onOpenChange).toHaveBeenCalledWith(true);
    expect(screen.getByRole("menu", { name: "Acciones de foto" })).toBeInTheDocument();
    expect(screen.getByText("3 elementos")).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Renombrar" })).toHaveTextContent("F2");
    expect(screen.getByRole("menuitem", { name: "Añadir a álbum" })).toHaveAttribute("aria-haspopup", "menu");

    fireEvent.click(screen.getByRole("menuitem", { name: "Renombrar" }));
    expect(onRename).toHaveBeenCalledOnce();
  });

  it("lets the innermost surface own the right click", () => {
    render(
      <ActionContextMenu items={[{ id: "new", label: "Nueva carpeta", onSelect: vi.fn() }]} label="Carpeta">
        <div>
          <ActionContextMenu items={[{ id: "open", label: "Abrir", onSelect: vi.fn() }]} label="Archivo">
            <div>factura.pdf</div>
          </ActionContextMenu>
        </div>
      </ActionContextMenu>,
    );

    fireEvent.contextMenu(screen.getByText("factura.pdf"));

    expect(screen.getByRole("menu", { name: "Archivo" })).toBeInTheDocument();
    expect(screen.queryByRole("menu", { name: "Carpeta" })).not.toBeInTheDocument();
  });
});
