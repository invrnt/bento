import { fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { describe, expect, it } from "vitest";

import { Tabs } from "./Tabs";

type Section = "files" | "photos" | "settings";

function TabsHarness({ initial = "files" }: { initial?: Section }) {
  const [value, setValue] = useState<Section>(initial);

  return (
    <Tabs
      ariaLabel="Secciones"
      onChange={setValue}
      tabs={[
        { content: "Contenido de archivos", label: "Archivos", value: "files" },
        { content: "Contenido de fotos", label: "Fotos", value: "photos" },
        { content: "Contenido de ajustes", label: "Ajustes", value: "settings" },
      ]}
      value={value}
    />
  );
}

describe("Tabs keyboard navigation", () => {
  it("moves to the next and previous tab with the arrow keys, wrapping around", () => {
    render(<TabsHarness />);
    const list = screen.getByRole("tablist", { name: "Secciones" });

    fireEvent.keyDown(list, { key: "ArrowRight" });
    expect(screen.getByRole("tab", { name: "Fotos" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tab", { name: "Fotos" })).toHaveFocus();

    fireEvent.keyDown(list, { key: "ArrowLeft" });
    fireEvent.keyDown(list, { key: "ArrowLeft" });
    expect(screen.getByRole("tab", { name: "Ajustes" })).toHaveAttribute("aria-selected", "true");
  });

  it("jumps to the last tab with End and back to the first with Home", () => {
    render(<TabsHarness initial="photos" />);
    const list = screen.getByRole("tablist", { name: "Secciones" });

    fireEvent.keyDown(list, { key: "End" });
    expect(screen.getByRole("tab", { name: "Ajustes" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tab", { name: "Ajustes" })).toHaveFocus();
    expect(screen.getByRole("tabpanel")).toHaveTextContent("Contenido de ajustes");

    fireEvent.keyDown(list, { key: "Home" });
    expect(screen.getByRole("tab", { name: "Archivos" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tab", { name: "Archivos" })).toHaveFocus();
    expect(screen.getByRole("tabpanel")).toHaveTextContent("Contenido de archivos");
  });

  it("ignores other keys", () => {
    render(<TabsHarness />);

    fireEvent.keyDown(screen.getByRole("tablist"), { key: "ArrowDown" });
    expect(screen.getByRole("tab", { name: "Archivos" })).toHaveAttribute("aria-selected", "true");
  });
});
