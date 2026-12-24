// Copy buttons of the pages opened by a Bento link (/join, /invite). The text stays on the device.
const texts = new WeakMap();

/** Makes the buttons copy `text`; without text or clipboard they are hidden. May be called again with another text. */
export function bindCopyButtons(buttons, status, clipboard, text) {
  for (const button of buttons) {
    button.hidden = text === "" || typeof clipboard?.writeText !== "function";
    const bound = texts.has(button);
    texts.set(button, text);
    if (bound) continue;
    button.addEventListener("click", async () => {
      const current = texts.get(button);
      if (!current) return;
      try {
        await clipboard.writeText(current);
        if (status) status.textContent = status.getAttribute("data-copied") ?? "";
      } catch {
        if (status) status.textContent = status.getAttribute("data-copy-failed") ?? "";
      }
    });
  }
}
