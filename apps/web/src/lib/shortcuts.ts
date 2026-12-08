/**
 * Shared keyboard-shortcut helpers. Contract: docs/design/keyboard-shortcuts.md.
 *
 * Shortcuts are written as `+`-joined tokens, e.g. "Mod+A", "Shift+F", "Alt+ArrowUp", "F2", "Delete". `Mod` is Ctrl
 * everywhere except Apple platforms, where it is ⌘.
 */

export function isApplePlatform(): boolean {
  return typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.userAgent);
}

/** Ctrl, or ⌘ on Apple platforms (either is accepted so Linux/Windows keyboards on a Mac still work). */
export function hasModifier(event: Pick<KeyboardEvent, "ctrlKey" | "metaKey">): boolean {
  return event.ctrlKey || event.metaKey;
}

/** True for text fields, selects and contenteditable: shortcuts never fire while the user is typing. */
export function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) {
    return false;
  }
  return target.isContentEditable || ["INPUT", "SELECT", "TEXTAREA"].includes(target.tagName);
}

/** True inside a dialog or an open menu/listbox, whose own keys win over page shortcuts. */
export function isInsideOverlay(target: EventTarget | null): boolean {
  return (
    target instanceof Element &&
    target.closest('[role="dialog"], [role="alertdialog"], [role="menu"], [role="listbox"]') !== null
  );
}

/** A dialog is open anywhere on the page (the page behind it should not react to keys). */
export function isOverlayOpen(): boolean {
  return document.querySelector('[role="dialog"], [role="alertdialog"], [role="menu"]') !== null;
}

/** Page-level shortcuts skip events already handled, typed into a field, or aimed at a dialog/menu. */
export function shouldIgnoreShortcut(event: KeyboardEvent): boolean {
  return event.defaultPrevented || event.isComposing || isEditableTarget(event.target) || isInsideOverlay(event.target);
}

const appleTokens: Record<string, string> = { Alt: "⌥", Mod: "⌘", Shift: "⇧" };
const keyTokens: Record<string, string> = {
  ArrowDown: "↓",
  ArrowLeft: "←",
  ArrowRight: "→",
  ArrowUp: "↑",
  Escape: "Esc",
};

/**
 * Display text for a shortcut, e.g. "Mod+Shift+N" → "Ctrl+Shift+N" (or "⌘⇧N" on Apple). `labels` translates words
 * that keyboards print differently per locale (e.g. { Delete: "Supr", Space: "Espacio", Enter: "Intro" }).
 */
export function formatShortcut(shortcut: string, labels: Partial<Record<string, string>> = {}): string {
  const apple = isApplePlatform();
  const tokens = shortcut.split("+").map((token) => {
    if (token === "Mod") return apple ? appleTokens.Mod : "Ctrl";
    if (apple && token in appleTokens) return appleTokens[token];
    return labels[token] ?? keyTokens[token] ?? token;
  });
  return apple ? tokens.join("") : tokens.join("+");
}

/** A DOM or React keyboard event. */
export type ShortcutEvent = Pick<KeyboardEvent, "altKey" | "ctrlKey" | "key" | "metaKey" | "shiftKey">;

/**
 * Whether `event` is `shortcut`. Shift is ignored for single symbols ("?", "/") because typing them needs Shift on
 * some layouts; letters compare case-insensitively.
 */
export function matchesShortcut(event: ShortcutEvent, shortcut: string): boolean {
  const tokens = shortcut.split("+");
  const key = tokens.pop() ?? "";
  const modifiers = new Set(tokens);
  if (hasModifier(event) !== modifiers.has("Mod") || event.altKey !== modifiers.has("Alt")) {
    return false;
  }
  const symbol = key.length === 1 && !/[a-z0-9]/i.test(key);
  if (!symbol && event.shiftKey !== modifiers.has("Shift")) {
    return false;
  }
  const expected = key === "Space" ? " " : key;
  return expected.length === 1 ? event.key.toLowerCase() === expected.toLowerCase() : event.key === expected;
}

/** Fired on `window` to open the keyboard-shortcuts help from anywhere (a menu item, a button). */
export const shortcutsHelpEvent = "bento:shortcuts-help";

export function openShortcutsHelp(): void {
  window.dispatchEvent(new Event(shortcutsHelpEvent));
}
