import { act, fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { enShortcuts } from "../../i18n/en/shortcuts";
import { esShortcuts } from "../../i18n/es/shortcuts";
import { openShortcutsHelp } from "../../lib/shortcuts";
import type { ShortcutDefinition } from "./catalog";
import { shortcutGroups } from "./catalog";
import { KeyboardShortcutsHelp } from "./KeyboardShortcutsDialog";

describe("keyboard shortcuts help", () => {
  it("opens with ? and lists the catalog with formatted keys", () => {
    render(<KeyboardShortcutsHelp />);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    fireEvent.keyDown(document, { key: "?", shiftKey: true });

    const dialog = screen.getByRole("dialog", { name: "Atajos de teclado" });
    expect(dialog).toBeInTheDocument();
    expect(screen.getByText("Renombrar").closest("div")).toHaveTextContent("F2");
    expect(screen.getByText("Ir a la carpeta superior").closest("div")).toHaveTextContent("Alt+↑oRetroceso");
    expect(screen.getByRole("heading", { name: "Drive" })).toBeInTheDocument();
  });

  it("opens with Mod+/", () => {
    render(<KeyboardShortcutsHelp />);
    fireEvent.keyDown(document, { ctrlKey: true, key: "/" });
    expect(screen.getByRole("dialog", { name: "Atajos de teclado" })).toBeInTheDocument();
  });

  it("ignores ? typed in a text field", () => {
    render(
      <>
        <input aria-label="Nombre" />
        <KeyboardShortcutsHelp />
      </>,
    );

    fireEvent.keyDown(screen.getByRole("textbox", { name: "Nombre" }), { key: "?", shiftKey: true });

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("opens from openShortcutsHelp() and closes with Escape", () => {
    render(<KeyboardShortcutsHelp />);

    act(() => openShortcutsHelp());
    expect(screen.getByRole("dialog", { name: "Atajos de teclado" })).toBeInTheDocument();

    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("has copy for every catalog label in both languages", () => {
    expect(Object.keys(enShortcuts).sort()).toEqual(Object.keys(esShortcuts).sort());
    const es: Record<string, string> = esShortcuts;
    const en: Record<string, string> = enShortcuts;
    for (const group of shortcutGroups) {
      expect(es[group.title]).toBeTruthy();
      for (const shortcut of Object.values<ShortcutDefinition>(group.shortcuts)) {
        expect(es[shortcut.label], shortcut.label).toBeTruthy();
        expect(en[shortcut.label], shortcut.label).toBeTruthy();
      }
    }
  });
});
