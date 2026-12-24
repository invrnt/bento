import { readFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { tags } from "./html.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

// Minimal DOM double built from the real page markup: only what join.js and invite.js touch.
class FakeElement {
  constructor(name, attrs) {
    this.name = name;
    this.attrs = { ...attrs };
    this.hidden = "hidden" in attrs;
    this.textContent = "";
    this.listeners = {};
  }
  getAttribute(name) {
    return name in this.attrs ? this.attrs[name] : null;
  }
  setAttribute(name, value) {
    this.attrs[name] = String(value);
  }
  addEventListener(type, listener) {
    this.listeners[type] ??= [];
    this.listeners[type].push(listener);
  }
  async click() {
    for (const listener of this.listeners.click ?? []) await listener();
  }
}

/** `relative` is a path inside src/. */
export async function loadPage(relative) {
  const html = await readFile(path.join(root, "src", relative), "utf8");
  const elements = tags(html).map((tag) => new FakeElement(tag.name, tag.attrs));
  const select = (selector) => {
    const attribute = /^\[([a-z-]+)\]$/u.exec(selector)?.[1];
    if (!attribute) throw new Error(`Unsupported selector ${selector}`);
    return elements.filter((element) => attribute in element.attrs);
  };
  return {
    elements,
    querySelectorAll: select,
    querySelector: (selector) => select(selector)[0] ?? null,
  };
}
