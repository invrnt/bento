import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { DriveToolbarProps } from "../../features/drive/explorer/DriveToolbar";
import { DriveToolbar } from "../../features/drive/explorer/DriveToolbar";
import { SortMenu } from "../../features/drive/explorer/SortMenu";

type SearchProps = DriveToolbarProps["search"];

function setup(overrides: Partial<DriveToolbarProps> = {}, searchOverrides: Partial<SearchProps> = {}) {
  const props: DriveToolbarProps = {
    breadcrumbs: [
      { folder_id: null, name: "Drive" },
      { folder_id: "uni", name: "Universidad" },
    ],
    canGoUp: true,
    currentFolderId: "uni",
    detailsOpen: false,
    history: { back: vi.fn(), canBack: true, canForward: false, forward: vi.fn() },
    layout: "grid",
    onDetailsToggle: vi.fn(),
    onLayoutChange: vi.fn(),
    onNavigate: vi.fn(),
    onSortChange: vi.fn(),
    onUp: vi.fn(),
    pathEditRequest: 0,
    resolvePath: vi.fn(async () => null),
    search: {
      onClear: vi.fn(),
      onQueryChange: vi.fn(),
      onScopeChange: vi.fn(),
      onSubmit: vi.fn(),
      query: "",
      scope: "folder",
      showing: false,
      ...searchOverrides,
    },
    sort: { order: "asc", sort: "name" },
    ...overrides,
  };
  const view = render(<DriveToolbar {...props} />);
  return { ...view, props };
}

describe("DriveToolbar", () => {
  it("wires history and up buttons, disabled when not possible", () => {
    const { props } = setup();
    fireEvent.click(screen.getByRole("button", { name: "Atrás" }));
    expect(props.history.back).toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Adelante" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Subir un nivel" }));
    expect(props.onUp).toHaveBeenCalled();
    expect(screen.getByText(/^Atrás \((Alt\+←|⌥←)\)$/)).toHaveAttribute("role", "tooltip");
  });

  it("disables up at the root", () => {
    setup({ canGoUp: false });
    expect(screen.getByRole("button", { name: "Subir un nivel" })).toBeDisabled();
  });

  it("renders the path bar", () => {
    const { props } = setup();
    fireEvent.click(screen.getByRole("button", { name: "Drive" }));
    expect(props.onNavigate).toHaveBeenCalledWith(null);
  });

  it("submits the search on Enter and offers a submit button while typing", () => {
    const { props } = setup({}, { query: "factura" });
    const input = screen.getByRole("searchbox", { name: "Buscar en esta carpeta" });
    fireEvent.change(input, { target: { value: "facturas" } });
    expect(props.search.onQueryChange).toHaveBeenCalledWith("facturas");
    fireEvent.submit(input.closest("form") as HTMLFormElement);
    expect(props.search.onSubmit).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "Buscar" }));
    expect(props.search.onSubmit).toHaveBeenCalledTimes(2);
  });

  it("does not submit an empty query", () => {
    const { props } = setup();
    fireEvent.submit(screen.getByRole("search"));
    expect(props.search.onSubmit).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Buscar" })).not.toBeInTheDocument();
  });

  it("shows a clear button for results and clears with Escape", () => {
    const { props, rerender } = setup({}, { query: "factura" });
    fireEvent.submit(screen.getByRole("search"));
    rerender(<DriveToolbar {...props} search={{ ...props.search, showing: true }} />);
    expect(screen.queryByRole("button", { name: "Buscar" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Limpiar búsqueda" }));
    expect(props.search.onClear).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(screen.getByRole("searchbox"), { key: "Escape" });
    expect(props.search.onClear).toHaveBeenCalledTimes(2);
  });

  it("ignores Escape on an empty search", () => {
    const { props } = setup();
    fireEvent.keyDown(screen.getByRole("searchbox"), { key: "Escape" });
    expect(props.search.onClear).not.toHaveBeenCalled();
  });

  it("switches the search scope from the chip", () => {
    const { props } = setup();
    fireEvent.click(screen.getByRole("button", { name: "Dónde buscar: En esta carpeta" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "En todo Drive" }));
    expect(props.search.onScopeChange).toHaveBeenCalledWith("everywhere");
  });

  it("labels the search by scope", () => {
    setup({}, { scope: "everywhere" });
    expect(screen.getByRole("searchbox", { name: "Buscar en todo Drive" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Dónde buscar: En todo Drive" })).toBeInTheDocument();
  });

  it("changes layout and toggles the details pane", () => {
    const { props } = setup({ detailsOpen: true });
    fireEvent.click(screen.getByRole("radio", { name: "Lista" }));
    expect(props.onLayoutChange).toHaveBeenCalledWith("list");
    const details = screen.getByRole("button", { name: "Panel de detalles" });
    expect(details).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(details);
    expect(props.onDetailsToggle).toHaveBeenCalled();
  });
});

describe("SortMenu", () => {
  function open(sort: DriveToolbarProps["sort"]) {
    const onSortChange = vi.fn();
    render(<SortMenu onSortChange={onSortChange} sort={sort} />);
    return onSortChange;
  }

  it("describes the current sort and flips the order when the same field is chosen", () => {
    const onSortChange = open({ order: "asc", sort: "name" });
    fireEvent.click(screen.getByRole("button", { name: "Ordenar por Nombre, Ascendente" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Nombre" }));
    expect(onSortChange).toHaveBeenCalledWith({ order: "desc", sort: "name" });
  });

  it("switches field with its natural order", () => {
    const onSortChange = open({ order: "asc", sort: "name" });
    fireEvent.click(screen.getByRole("button", { name: /Ordenar por/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Modificado" }));
    expect(onSortChange).toHaveBeenCalledWith({ order: "desc", sort: "modified" });
  });

  it("sets the order explicitly", () => {
    const onSortChange = open({ order: "desc", sort: "size" });
    fireEvent.click(screen.getByRole("button", { name: "Ordenar por Tamaño, Descendente" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Ascendente" }));
    expect(onSortChange).toHaveBeenCalledWith({ order: "asc", sort: "size" });
  });
});
