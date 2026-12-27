// The site mirrors the app's color tokens (docs/dev/site.md): every custom property that the site shares with
// apps/web/src/styles/tokens.css must have the same light and dark value, so the site and the app cannot drift apart.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");

/**
 * Known differences, each until the site adopts the Laca system (brand.md §4.0): the site's dark theme is still the
 * indigo night, so its lacquer stays indigo there.
 */
const PENDING = new Set(["dark lacquer", "dark lacquer-raised"]);

/** Splits `light-dark(a, b)` at its top-level comma; a plain value is the same in both themes. */
export function themed(value) {
  const match = value.match(/^light-dark\((.*)\)$/s);
  if (!match) return { dark: value, light: value };
  const inner = match[1];
  let depth = 0;
  for (let index = 0; index < inner.length; index += 1) {
    if (inner[index] === "(") depth += 1;
    else if (inner[index] === ")") depth -= 1;
    else if (inner[index] === "," && depth === 0) {
      return { dark: inner.slice(index + 1).trim(), light: inner.slice(0, index).trim() };
    }
  }
  throw new Error(`unbalanced light-dark(): ${value}`);
}

/** The custom properties declared directly in a CSS block, by name. */
function declarations(block) {
  return new Map([...block.matchAll(/^\s*--([\w-]+):\s*([^;]+);/gm)].map((match) => [match[1], match[2].trim()]));
}

/** The text of the first `{ … }` block after `opener`, nested blocks included. */
function block(css, opener) {
  const start = css.indexOf("{", css.indexOf(opener));
  assert.ok(start > 0, `${opener} not found`);
  let depth = 0;
  for (let index = start; index < css.length; index += 1) {
    if (css[index] === "{") depth += 1;
    else if (css[index] === "}") {
      depth -= 1;
      if (depth === 0) return css.slice(start + 1, index);
    }
  }
  throw new Error(`${opener} is not closed`);
}

describe("site tokens", () => {
  it("match the app's tokens in light and dark", async () => {
    const tokens = await readFile(path.join(repo, "apps/web/src/styles/tokens.css"), "utf8");
    const site = await readFile(path.join(repo, "apps/site/src/assets/site.css"), "utf8");
    const app = new Map(
      [...tokens.matchAll(/--color-([\w-]+):\s*([^;]+);/g)].map((match) => [match[1], themed(match[2].trim())]),
    );
    const themes = {
      dark: declarations(block(block(site, "@media (prefers-color-scheme: dark)"), ":root")),
      light: declarations(block(site, ":root")),
    };
    const drift = [];
    let compared = 0;
    for (const [theme, values] of Object.entries(themes)) {
      for (const [name, value] of values) {
        const expected = app.get(name)?.[theme];
        if (expected === undefined) continue;
        compared += 1;
        const key = `${theme} ${name}`;
        if (value !== expected && !PENDING.has(key)) drift.push(`${key}: site ${value}, app ${expected}`);
        if (value === expected && PENDING.has(key)) drift.push(`${key} now matches: remove it from PENDING`);
      }
    }
    assert.ok(compared > 50, `only ${compared} shared tokens found; did the CSS layout change?`);
    assert.deepEqual(drift, []);
  });
});
