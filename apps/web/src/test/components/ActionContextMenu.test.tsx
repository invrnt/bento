import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import { ActionContextMenu } from "../../components/ActionContextMenu";
import { Dialog } from "../../components/Dialog";

function Page() {
  const [open, setOpen] = useState(false);
  return (
    <>
      <ActionContextMenu items={[{ id: "copy", label: "Copiar", onSelect: () => setOpen(true) }]} label="Acciones">
        <div>
          <button type="button">uno.jpg</button>
          <button type="button">dos.jpg</button>
        </div>
      </ActionContextMenu>
      <Dialog onOpenChange={setOpen} open={open} title="Copiar a Familia">
        <button type="button">Aceptar</button>
      </Dialog>
    </>
  );
}

describe("ActionContextMenu", () => {
  it("gives the focus back to the item it was opened on when the dialog of its action closes", async () => {
    render(<Page />);
    fireEvent.contextMenu(screen.getByRole("button", { name: "dos.jpg" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Copiar" }));
    expect(await screen.findByRole("dialog", { name: "Copiar a Familia" })).toBeInTheDocument();
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await waitFor(() => expect(screen.getByRole("button", { name: "dos.jpg" })).toHaveFocus());
  });

  it("opens a submenu outside the menu it hangs from, which would cut it", async () => {
    const onSelect = vi.fn();
    render(
      <ActionContextMenu
        items={[{ id: "other", items: [{ id: "home", label: "Casa", onSelect }], label: "Copiar a otro espacio" }]}
        label="Acciones"
      >
        <button type="button">uno.jpg</button>
      </ActionContextMenu>,
    );
    fireEvent.contextMenu(screen.getByRole("button", { name: "uno.jpg" }));
    const menu = await screen.findByRole("menu", { name: "Acciones" });
    fireEvent.click(screen.getByRole("menuitem", { name: "Copiar a otro espacio" }));
    const home = await screen.findByRole("menuitem", { name: "Casa" });
    expect(menu).not.toContainElement(home);
    fireEvent.click(home);
    expect(onSelect).toHaveBeenCalledOnce();
  });
});
