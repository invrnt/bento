import { fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { SpaceSwitcherProps } from "../../features/spaces/SpaceSwitcher";
import { SpaceSwitcher } from "../../features/spaces/SpaceSwitcher";
import { installBridge, removeBridge } from "../core/testkit";
import { makeJoin, makeSpace, makeSpacesData, personalSpace } from "./fixtures";

function renderSwitcher(overrides: Partial<SpaceSwitcherProps> = {}) {
  const props: SpaceSwitcherProps = {
    currentId: "personal",
    data: makeSpacesData(),
    loadFaces: vi.fn(async () => []),
    onCreate: vi.fn(),
    onDismiss: vi.fn(),
    onOpenPeople: vi.fn(),
    onSelect: vi.fn(),
    ...overrides,
  };
  render(<SpaceSwitcher {...props} />);
  return props;
}

const trigger = () => screen.getByRole("button", { name: /^Espacio actual/ });
const open = () => {
  fireEvent.click(trigger());
  return screen.getByRole("menu", { name: "Tus espacios" });
};

afterEach(() => removeBridge());

describe("SpaceSwitcher", () => {
  it("shows the shortcuts in the desktop app only: a browser keeps those keys", () => {
    renderSwitcher();
    const family = () => screen.getByRole("menuitemradio", { name: /^Familia/ });
    open();
    expect(family()).not.toHaveAttribute("aria-keyshortcuts");
    fireEvent.keyDown(family(), { key: "Escape" });

    installBridge();
    open();
    expect(family()).toHaveAttribute("aria-keyshortcuts", "Control+2");
  });

  it("tells a request that waits to be let in from one that waits for the access back", () => {
    renderSwitcher({
      data: makeSpacesData({
        joins: [
          makeJoin(),
          makeJoin({ id: "join_2", readmission: true, space: { color: "shu", name: "Casa" }, state: "joining" }),
        ],
      }),
    });
    const menu = open();
    expect(within(menu).getByText("Club de lectura · pendiente")).toBeInTheDocument();
    expect(within(menu).getByText("Casa · esperando el acceso")).toBeInTheDocument();
  });

  it("names the space on screen and lists the others with role and people", () => {
    const props = renderSwitcher();
    expect(trigger()).toHaveAccessibleName("Espacio actual: Mi espacio. Cambiar de espacio");
    expect(trigger()).toHaveAttribute("aria-expanded", "false");

    const menu = open();
    expect(trigger()).toHaveAttribute("aria-expanded", "true");
    expect(within(menu).getByRole("menuitemradio", { name: "Mi espacio, Solo tú" })).toBeChecked();
    const family = within(menu).getByRole("menuitemradio", { name: "Familia, Miembro · 4 personas" });
    expect(family).not.toBeChecked();
    expect(props.loadFaces).toHaveBeenCalledWith("spc_fam");

    fireEvent.click(family);
    expect(props.onSelect).toHaveBeenCalledWith("spc_fam");
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
  });

  it("works with the keyboard and gives the focus back", () => {
    renderSwitcher({ currentId: "spc_fam" });
    const menu = open();
    const family = within(menu).getByRole("menuitemradio", { name: /^Familia/ });
    expect(family).toHaveFocus();

    fireEvent.keyDown(family, { key: "ArrowDown" });
    expect(within(menu).getByRole("menuitem", { name: "Personas y ajustes" })).toHaveFocus();
    fireEvent.keyDown(document.activeElement!, { key: "End" });
    expect(within(menu).getByRole("menuitem", { name: "Crear un espacio compartido…" })).toHaveFocus();
    fireEvent.keyDown(document.activeElement!, { key: "ArrowDown" });
    expect(within(menu).getByRole("menuitemradio", { name: /^Mi espacio/ })).toHaveFocus();
    fireEvent.keyDown(document.activeElement!, { key: "ArrowUp" });
    expect(within(menu).getByRole("menuitem", { name: "Crear un espacio compartido…" })).toHaveFocus();

    fireEvent.keyDown(document.activeElement!, { key: "Escape" });
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(trigger()).toHaveFocus();
  });

  it("opens Personas y ajustes of the current shared space only", () => {
    const props = renderSwitcher({ currentId: "spc_fam" });
    fireEvent.click(within(open()).getByRole("menuitem", { name: "Personas y ajustes" }));
    expect(props.onOpenPeople).toHaveBeenCalledWith("spc_fam");
  });

  it("says in words what waits: requests, joins and ended spaces", () => {
    const ended = makeSpace({ id: "spc_old", name: "Oficina", state: "closed" });
    const props = renderSwitcher({
      data: makeSpacesData({
        joins: [makeJoin()],
        spaces: [personalSpace, makeSpace({ pending_requests: 2, role: "owner" }), ended],
      }),
    });
    expect(trigger()).toHaveAccessibleName(/Hay avisos$/);

    const menu = open();
    expect(within(menu).getByRole("menuitemradio", { name: /2 solicitudes pendientes/ })).toBeInTheDocument();
    expect(within(menu).getByRole("menuitem", { name: "Club de lectura · pendiente" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    fireEvent.click(within(menu).getByRole("menuitem", { name: /^Ana eliminó Oficina/ }));
    expect(props.onDismiss).toHaveBeenCalledWith(ended);
  });

  it("counts the requests in the limit and suggests cancelling one", () => {
    renderSwitcher({
      data: makeSpacesData({ canCreate: false, joins: [makeJoin()], limit: 2, spaces: [personalSpace, makeSpace()] }),
    });
    const create = within(open()).getByRole("menuitem", { name: /^Crear un espacio compartido/ });
    expect(create).toHaveTextContent("Entre tus espacios y tus solicitudes ya llegas a 2");
  });

  it("explains why another space cannot be created", () => {
    const props = renderSwitcher({ data: makeSpacesData({ canCreate: false, limit: 1 }) });
    const create = within(open()).getByRole("menuitem", { name: /^Crear un espacio compartido/ });
    expect(create).toHaveAttribute("aria-disabled", "true");
    expect(create).toHaveTextContent("Puedes tener hasta 1");
    fireEvent.click(create);
    expect(props.onCreate).not.toHaveBeenCalled();
  });
});
