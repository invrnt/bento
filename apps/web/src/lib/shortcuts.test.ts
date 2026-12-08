import { describe, expect, it } from "vitest";

import type { ShortcutEvent } from "./shortcuts";
import { formatShortcut, matchesShortcut } from "./shortcuts";

function key(value: string, modifiers: Partial<Omit<ShortcutEvent, "key">> = {}): ShortcutEvent {
  return { altKey: false, ctrlKey: false, key: value, metaKey: false, shiftKey: false, ...modifiers };
}

describe("matchesShortcut", () => {
  it("accepts Ctrl or ⌘ for Mod", () => {
    expect(matchesShortcut(key("a", { ctrlKey: true }), "Mod+A")).toBe(true);
    expect(matchesShortcut(key("a", { metaKey: true }), "Mod+A")).toBe(true);
    expect(matchesShortcut(key("a"), "Mod+A")).toBe(false);
    expect(matchesShortcut(key("a", { ctrlKey: true }), "A")).toBe(false);
  });

  it("requires Shift exactly for letters", () => {
    expect(matchesShortcut(key("F", { shiftKey: true }), "Shift+F")).toBe(true);
    expect(matchesShortcut(key("f"), "Shift+F")).toBe(false);
    expect(matchesShortcut(key("F", { shiftKey: true }), "F")).toBe(false);
  });

  it("ignores Shift for symbols", () => {
    expect(matchesShortcut(key("?", { shiftKey: true }), "?")).toBe(true);
    expect(matchesShortcut(key("?"), "?")).toBe(true);
    expect(matchesShortcut(key("/", { ctrlKey: true }), "Mod+/")).toBe(true);
  });

  it("matches named keys", () => {
    expect(matchesShortcut(key(" "), "Space")).toBe(true);
    expect(matchesShortcut(key(" ", { ctrlKey: true }), "Mod+Space")).toBe(true);
    expect(matchesShortcut(key("ArrowUp", { altKey: true }), "Alt+ArrowUp")).toBe(true);
    expect(matchesShortcut(key("ArrowUp"), "Alt+ArrowUp")).toBe(false);
    expect(matchesShortcut(key("ArrowDown", { altKey: true }), "Alt+ArrowUp")).toBe(false);
  });
});

describe("formatShortcut", () => {
  it("spells modifiers out on non-Apple platforms", () => {
    expect(formatShortcut("Mod+Shift+F")).toBe("Ctrl+Shift+F");
    expect(formatShortcut("Alt+ArrowUp")).toBe("Alt+↑");
    expect(formatShortcut("Escape")).toBe("Esc");
  });

  it("translates key names through labels", () => {
    expect(formatShortcut("Delete", { Delete: "Supr" })).toBe("Supr");
    expect(formatShortcut("Mod+Space", { Space: "Espacio" })).toBe("Ctrl+Espacio");
    expect(formatShortcut("Delete")).toBe("Delete");
  });
});
