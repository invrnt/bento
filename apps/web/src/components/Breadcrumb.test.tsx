import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { Breadcrumb } from "./Breadcrumb";

describe("Breadcrumb", () => {
  it("renders a labelled navigation with one list item per crumb", () => {
    render(
      <Breadcrumb
        items={[
          { href: "/drive", label: "Drive" },
          { href: "/drive/Documentos", label: "Documentos" },
          { current: true, label: "Facturas" },
        ]}
        label="Ruta"
      />,
    );

    expect(screen.getByRole("navigation", { name: "Ruta" })).toBeInTheDocument();
    expect(screen.getAllByRole("listitem")).toHaveLength(3);
  });

  it("links earlier crumbs and marks the current one as the page without a link", () => {
    render(
      <Breadcrumb
        items={[
          { href: "/drive", label: "Drive" },
          { current: true, href: "/drive/Facturas", label: "Facturas" },
        ]}
        label="Ruta"
      />,
    );

    expect(screen.getByRole("link", { name: "Drive" })).toHaveAttribute("href", "/drive");
    expect(screen.queryByRole("link", { name: "Facturas" })).not.toBeInTheDocument();
    expect(screen.getByText("Facturas").closest("[aria-current]")).toHaveAttribute("aria-current", "page");
  });

  it("renders a crumb without an href as plain text", () => {
    render(<Breadcrumb items={[{ label: "Inicio" }, { label: "Fotos" }]} label="Ruta" />);

    expect(screen.queryByRole("link")).not.toBeInTheDocument();
    expect(screen.getByText("Inicio")).toBeInTheDocument();
    expect(document.querySelector("[aria-current]")).toBeNull();
  });

  it("hands the href to onNavigate and cancels the default navigation", () => {
    const onNavigate = vi.fn();
    render(
      <Breadcrumb
        items={[
          { href: "/drive/Documentos", label: "Documentos", onNavigate },
          { current: true, label: "Facturas" },
        ]}
        label="Ruta"
      />,
    );

    const notPrevented = fireEvent.click(screen.getByRole("link", { name: "Documentos" }));

    expect(onNavigate).toHaveBeenCalledExactlyOnceWith("/drive/Documentos");
    expect(notPrevented).toBe(false);
  });

  it("lets the browser follow the link when there is no onNavigate", () => {
    render(<Breadcrumb items={[{ href: "/drive", label: "Drive" }, { label: "Fotos" }]} label="Ruta" />);

    let defaultPrevented: boolean | undefined;
    // Record the state seen by the document, then stop jsdom from trying to navigate.
    document.addEventListener(
      "click",
      (event) => {
        defaultPrevented = event.defaultPrevented;
        event.preventDefault();
      },
      { once: true },
    );

    fireEvent.click(screen.getByRole("link", { name: "Drive" }));

    expect(defaultPrevented).toBe(false);
  });

  it("passes each crumb, item and index to wrapItem", () => {
    const wrapItem = vi.fn((crumb: React.ReactNode, item: { label: string }, _index: number) => (
      <div data-testid={`drop-${item.label}`}>{crumb}</div>
    ));
    render(
      <Breadcrumb items={[{ href: "/drive", label: "Drive" }, { label: "Fotos" }]} label="Ruta" wrapItem={wrapItem} />,
    );

    expect(wrapItem).toHaveBeenCalledTimes(2);
    expect(wrapItem.mock.calls.map((call) => call[2])).toEqual([0, 1]);
    expect(screen.getByTestId("drop-Drive")).toContainElement(screen.getByRole("link", { name: "Drive" }));
    expect(screen.getByTestId("drop-Fotos")).toHaveTextContent("Fotos");
  });
});
