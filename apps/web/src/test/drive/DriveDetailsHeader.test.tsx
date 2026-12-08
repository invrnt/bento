import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { DriveDetailsHeaderProps } from "../../features/drive/explorer/DriveDetailsHeader";
import { DriveDetailsHeader, nextDriveSort } from "../../features/drive/explorer/DriveDetailsHeader";

function renderHeader(overrides: Partial<DriveDetailsHeaderProps> = {}) {
  const props: DriveDetailsHeaderProps = {
    allSelected: false,
    onSortChange: vi.fn(),
    onToggleAll: vi.fn(),
    searchMode: false,
    someSelected: false,
    sort: { order: "asc", sort: "name" },
    ...overrides,
  };
  render(<DriveDetailsHeader {...props} />);
  return props;
}

describe("nextDriveSort", () => {
  it("flips the active column and starts others ascending, Modificado newest first", () => {
    expect(nextDriveSort({ order: "asc", sort: "name" }, "name")).toEqual({ order: "desc", sort: "name" });
    expect(nextDriveSort({ order: "desc", sort: "name" }, "name")).toEqual({ order: "asc", sort: "name" });
    expect(nextDriveSort({ order: "desc", sort: "name" }, "size")).toEqual({ order: "asc", sort: "size" });
    expect(nextDriveSort({ order: "asc", sort: "name" }, "modified")).toEqual({ order: "desc", sort: "modified" });
    expect(nextDriveSort({ order: "desc", sort: "modified" }, "modified")).toEqual({ order: "asc", sort: "modified" });
  });
});

describe("DriveDetailsHeader", () => {
  it("marks the sorted column with aria-sort and an arrow", () => {
    renderHeader({ sort: { order: "desc", sort: "size" } });

    const headers = screen.getAllByRole("columnheader");
    const size = headers.find((header) => header.textContent === "Tamaño");
    const name = headers.find((header) => header.textContent === "Nombre");
    expect(size).toHaveAttribute("aria-sort", "descending");
    expect(name).toHaveAttribute("aria-sort", "none");
    expect(size?.querySelector('[data-sort-arrow="desc"]')).not.toBeNull();
    expect(name?.querySelector("[data-sort-arrow]")).toBeNull();
    expect(screen.getByText("Estado")).toBeInTheDocument();
  });

  it("flips the order of the active column and sorts by another column", () => {
    const props = renderHeader({ sort: { order: "asc", sort: "name" } });

    fireEvent.click(screen.getByRole("button", { name: "Nombre" }));
    expect(props.onSortChange).toHaveBeenLastCalledWith({ order: "desc", sort: "name" });

    fireEvent.click(screen.getByRole("button", { name: "Tipo" }));
    expect(props.onSortChange).toHaveBeenLastCalledWith({ order: "asc", sort: "kind" });

    fireEvent.click(screen.getByRole("button", { name: "Modificado" }));
    expect(props.onSortChange).toHaveBeenLastCalledWith({ order: "desc", sort: "modified" });
  });

  it("still sorts in search mode", () => {
    const props = renderHeader({ searchMode: true });

    fireEvent.click(screen.getByRole("button", { name: "Tamaño" }));
    expect(props.onSortChange).toHaveBeenCalledWith({ order: "asc", sort: "size" });
  });

  it("toggles every entry and shows a partial selection as indeterminate", () => {
    const props = renderHeader({ someSelected: true });

    const checkbox = screen.getByRole("checkbox", { name: "Seleccionar todo" }) as HTMLInputElement;
    expect(checkbox.indeterminate).toBe(true);
    expect(checkbox.checked).toBe(false);
    fireEvent.click(checkbox);
    expect(props.onToggleAll).toHaveBeenCalledOnce();
  });

  it("checks the box when everything is selected", () => {
    renderHeader({ allSelected: true, someSelected: true });

    const checkbox = screen.getByRole("checkbox", { name: "Seleccionar todo" }) as HTMLInputElement;
    expect(checkbox.checked).toBe(true);
    expect(checkbox.indeterminate).toBe(false);
  });
});
