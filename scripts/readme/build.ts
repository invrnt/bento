/**
 * Build the README: its SVG scenes and the two Markdown files that arrange them.
 *
 *     bun scripts/readme/build.ts                 # everything
 *     bun scripts/readme/build.ts --only hero     # one scene module, no Markdown
 *     bun scripts/readme/build.ts --png /tmp/out  # also rasterize stills with rsvg-convert (previews)
 *     bun scripts/readme/build.ts --check         # fail if the committed output is stale
 *
 * Output is deterministic. Design, contracts and GitHub constraints: docs/design/readme.md.
 * Dependencies: `bun install --cwd scripts/readme` (harfbuzzjs, wawoff2).
 */

import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, unlinkSync, writeFileSync } from "node:fs";
import { join, relative, resolve } from "node:path";
import { parseArgs } from "node:util";
import { sfntOf } from "./fonts";
import { Ctx, FAMILY, FONT_FILES, type Lang, ROOT, type SceneModule, type Theme } from "./kit";
import { renderReadme } from "./page";
import * as agents from "./scenes/agents";
import * as contribute from "./scenes/contribute";
import * as controls from "./scenes/controls";
import * as features from "./scenes/features";
import * as hero from "./scenes/hero";
import * as how from "./scenes/how";
import * as install from "./scenes/install";
import * as limits from "./scenes/limits";
import * as panelsDesktop from "./scenes/panels_desktop";
import * as panelsMore from "./scenes/panels_more";
import * as privacy from "./scenes/privacy";

export const ASSETS = join(ROOT, "docs/assets/readme");
export const LANGS: Lang[] = ["en", "es"];
const README: Record<Lang, string> = { en: join(ROOT, "README.md"), es: join(ROOT, "README.es.md") };

/** Scene modules in scripts/readme/scenes, in build order. Each exports THEMED and SCENES: {name: build(ctx)}. */
export const MODULES: [string, SceneModule][] = [
  ["hero", hero],
  ["controls", controls],
  ["install", install],
  ["panels_desktop", panelsDesktop],
  ["panels_more", panelsMore],
  ["how", how],
  ["privacy", privacy],
  ["features", features],
  ["agents", agents],
  ["limits", limits],
  ["contribute", contribute],
];

export function* variants(themed: boolean): Generator<Ctx> {
  const themes: Theme[] = themed ? ["light", "dark"] : ["neutral"];
  for (const lang of LANGS)
    for (const theme of themes) for (const mobile of [false, true]) yield new Ctx(lang, theme, mobile);
}

export function fileName(name: string, ctx: Ctx): string {
  const theme = ctx.theme === "neutral" ? "" : `-${ctx.theme}`;
  return `${name}-${ctx.lang}${theme}${ctx.mobile ? "-m" : ""}.svg`;
}

/** Scenes must be well-formed and closed to the outside world, or GitHub will not animate or show them. */
export function validate(name: string, svg: string): void {
  const lowered = svg.toLowerCase();
  for (const banned of ["<script", "<foreignobject", "<image", "href=", "@import", "url(http"]) {
    if (lowered.includes(banned)) throw new Error(`${name}: scenes cannot contain '${banned}'`);
  }
  const root = /^<svg\b[^>]*>/.exec(svg)?.[0];
  if (!root || !svg.trimEnd().endsWith("</svg>")) throw new Error(`${name}: not a single <svg> element`);
  if (!/\sviewBox="[^"]+"/.test(root)) throw new Error(`${name}: missing viewBox`);
  const parsed = new DOMParserLite(svg);
  if (!parsed.ok) throw new Error(`${name}: malformed XML (${parsed.error})`);
}

/** Minimal well-formedness check: balanced tags, quoted attributes, no stray `<` or `&`. */
class DOMParserLite {
  ok = true;
  error = "";

  constructor(xml: string) {
    const stack: string[] = [];
    const token =
      /<!--[\s\S]*?-->|<\/([A-Za-z][\w:.-]*)\s*>|<([A-Za-z][\w:.-]*)((?:\s+[\w:.-]+="[^"<]*")*)\s*(\/?)>|<|&(?![a-zA-Z]+;|#\d+;|#x[0-9a-fA-F]+;)/g;
    for (let match = token.exec(xml); match; match = token.exec(xml)) {
      const [whole, close, open, , selfClosing] = match;
      if (close) {
        if (stack.pop() !== close) {
          this.fail(`unexpected </${close}>`);
          return;
        }
      } else if (open) {
        if (!selfClosing) stack.push(open);
      } else if (!whole.startsWith("<!--")) {
        this.fail(`stray '${whole}' at ${match.index}`);
        return;
      }
    }
    if (stack.length) this.fail(`unclosed <${stack.at(-1)}>`);
  }

  private fail(error: string): void {
    this.ok = false;
    this.error = error;
  }
}

export async function buildScenes(only: Set<string> | null): Promise<Map<string, string>> {
  const outputs = new Map<string, string>();
  for (const [moduleName, module] of MODULES) {
    if (only && !only.has(moduleName)) continue;
    for (const [name, builder] of Object.entries(module.SCENES)) {
      for (const ctx of variants(module.THEMED)) {
        const svg = await builder(ctx).render();
        const target = fileName(name, ctx);
        validate(target, svg);
        outputs.set(target, svg);
      }
    }
  }
  return outputs;
}

/**
 * Static previews with librsvg: motion off, so every scene shows its resting state. librsvg ignores the embedded
 * fonts, so the full fonts are installed in a private fontconfig directory and aliased to the scenes' family names.
 */
async function rasterize(outputs: Map<string, string>, directory: string): Promise<void> {
  const rsvg = Bun.which("rsvg-convert");
  if (!rsvg) throw new Error("--png needs rsvg-convert (librsvg)");
  const fonts = join(directory, ".fonts");
  mkdirSync(fonts, { recursive: true });
  const aliases: string[] = [];
  for (const [key, family] of [
    ["ui", FAMILY.ui],
    ["mono", FAMILY.mono],
    ["gh", FAMILY.gh],
    ["gh-bold", FAMILY.gh],
  ] as const) {
    const target = join(fonts, `${key}.ttf`);
    writeFileSync(target, await sfntOf(FONT_FILES[key]));
    const real = Bun.spawnSync(["fc-scan", "--format", "%{family[0]}", target]).stdout.toString().trim();
    if (!real) throw new Error(`fc-scan could not read ${target}`);
    if (!aliases.some((alias) => alias.includes(`<string>${family}</string>`))) {
      aliases.push(
        `<match target="pattern"><test name="family"><string>${family}</string></test>` +
          `<edit name="family" mode="assign" binding="strong"><string>${real}</string></edit></match>`,
      );
    }
  }
  const conf = join(directory, ".fonts.conf");
  writeFileSync(
    conf,
    `<?xml version="1.0"?><!DOCTYPE fontconfig SYSTEM "fonts.dtd"><fontconfig><dir>${fonts}</dir>` +
      `<dir>/usr/share/fonts</dir><cachedir>${join(directory, ".fontcache")}</cachedir>${aliases.join("")}</fontconfig>`,
  );
  for (const [name, svg] of outputs) {
    const source = join(directory, name);
    writeFileSync(source, svg);
    const result = Bun.spawnSync([rsvg, "-z", "2", "-o", source.replace(/\.svg$/, ".png"), source], {
      env: { FONTCONFIG_FILE: conf, PATH: "/usr/bin:/bin" },
      stderr: "inherit",
    });
    if (result.exitCode !== 0) throw new Error(`rsvg-convert failed for ${name}`);
    unlinkSync(source);
  }
}

export async function main(argv = process.argv.slice(2)): Promise<number> {
  const { values, positionals } = parseArgs({
    args: argv,
    options: {
      only: { type: "string", multiple: true },
      png: { type: "string" },
      "no-write": { type: "boolean", default: false },
      check: { type: "boolean", default: false },
      help: { type: "boolean", short: "h", default: false },
    },
    // `--only hero how` (several names after one flag) arrives as positionals.
    allowPositionals: true,
  });
  if (positionals.length && !values.only) throw new Error(`unexpected arguments: ${positionals.join(" ")}`);
  if (values.help) {
    console.log(
      readFileSync(import.meta.path, "utf8")
        .split("*/")[0]
        ?.replace(/^\/\*\*|^ \* ?/gm, "")
        .trim(),
    );
    return 0;
  }
  const names = [...(values.only ?? []), ...positionals].flatMap((value) => value.split(/[\s,]+/).filter(Boolean));
  const only = names.length ? new Set(names) : null;
  const unknown = names.filter((name) => !MODULES.some(([module]) => module === name));
  if (unknown.length) throw new Error(`unknown scene modules: ${unknown.join(", ")}`);
  const outputs = await buildScenes(only);
  const files = new Map<string, string>();
  for (const [name, svg] of outputs) files.set(join(ASSETS, name), svg);
  if (!only) for (const lang of LANGS) files.set(README[lang], renderReadme(lang));

  const committed = () =>
    existsSync(ASSETS)
      ? readdirSync(ASSETS)
          .filter((name) => name.endsWith(".svg"))
          .sort()
      : [];
  if (values.check) {
    const stale = [...files]
      .filter(([path, text]) => !existsSync(path) || readFileSync(path, "utf8") !== text)
      .map(([path]) => relative(ROOT, path));
    const extra = only
      ? []
      : committed()
          .filter((name) => !files.has(join(ASSETS, name)))
          .map((name) => relative(ROOT, join(ASSETS, name)));
    if (stale.length || extra.length) {
      process.stderr.write("README is stale; run `bun scripts/readme/build.ts`.\n");
      process.stderr.write([...stale, ...extra].map((name) => `  ${name}\n`).join(""));
      return 1;
    }
    return 0;
  }

  if (values.png) {
    const directory = resolve(values.png);
    mkdirSync(directory, { recursive: true });
    await rasterize(outputs, directory);
    rmSync(join(directory, ".fontcache"), { recursive: true, force: true });
  }
  if (!values["no-write"]) {
    mkdirSync(ASSETS, { recursive: true });
    if (!only) for (const name of committed()) if (!files.has(join(ASSETS, name))) unlinkSync(join(ASSETS, name));
    for (const [path, text] of files) writeFileSync(path, text);
  }
  const total = [...outputs.values()].reduce((sum, svg) => sum + Buffer.byteLength(svg), 0);
  process.stdout.write(`${outputs.size} scenes, ${(total / 1024).toFixed(0)} KB\n`);
  return 0;
}

if (import.meta.main) process.exit(await main());
