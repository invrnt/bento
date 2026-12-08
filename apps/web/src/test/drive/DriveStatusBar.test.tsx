import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { DriveStatusBarProps } from "../../features/drive/explorer/DriveStatusBar";
import { DriveStatusBar } from "../../features/drive/explorer/DriveStatusBar";

function renderBar(props: Partial<DriveStatusBarProps> = {}) {
  const onDensityChange = vi.fn();
  render(
    <DriveStatusBar
      cutCount={0}
      density="comfortable"
      hiddenByFilters={0}
      onDensityChange={onDensityChange}
      selectedBytes={0}
      selectedCount={0}
      total={24}
      {...props}
    />,
  );
  return { onDensityChange, status: screen.getByRole("status") };
}

describe("DriveStatusBar", () => {
  it("shows only the total when nothing is selected, cut or hidden", () => {
    const { status } = renderBar();

    expect(status).toHaveAttribute("aria-live", "polite");
    expect(status.textContent).toBe("24 elementos");
  });

  it("uses singular forms", () => {
    const { status } = renderBar({ cutCount: 1, hiddenByFilters: 1, selectedBytes: 0, selectedCount: 1, total: 1 });

    expect(status.textContent).toBe(
      "1 elemento · 1 seleccionado · 1 oculto por filtros · 1 cortado — pulsa Ctrl+V en la carpeta de destino",
    );
  });

  it("adds the selection size, hidden items and the paste hint", () => {
    const { status } = renderBar({ cutCount: 3, hiddenByFilters: 5, selectedBytes: 3565158, selectedCount: 2 });

    expect(status.textContent).toBe(
      "24 elementos · 2 seleccionados (3,4 MB) · 5 ocultos por filtros · 3 cortados — pulsa Ctrl+V en la carpeta de destino",
    );
  });

  it("switches density", () => {
    const { onDensityChange } = renderBar();

    expect(screen.getByRole("radiogroup", { name: "Densidad" })).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "Cómodo" })).toHaveAttribute("aria-checked", "true");
    fireEvent.click(screen.getByRole("radio", { name: "Compacto" }));
    expect(onDensityChange).toHaveBeenCalledWith("compact");
  });
});
