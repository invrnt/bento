/**
 * Drawing and motion kit for the README scenes.
 *
 * A scene is one self-contained SVG that GitHub shows as an image: no scripts, no external resources, fonts embedded
 * as subsets, motion in CSS only. Everything is drawn in CSS pixels at the size GitHub renders it (838 px wide on
 * desktop, 324 px on a phone), so a 14 px label here is a 14 px label on the page. Contracts and constraints:
 * docs/design/readme.md.
 *
 * Methods keep the Python kit's positional order; keyword arguments go in a trailing plain object
 * (`s.text(x, y, "Hi", 12, { font: "mono" })`). Python `None` is `null`.
 */

import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pyFixed, pyRound, pySum } from "../lib/pyformat";
import { advanceTables, subsetWoff2 } from "./fonts";

export const HERE = import.meta.dir;
export const ROOT = resolve(HERE, "../..");
const SITE_FONTS = join(ROOT, "apps/site/src/assets/fonts");

export const DESKTOP_W = 838; // README column on github.com at >= 1280 px
export const MOBILE_W = 324; // README column on a 390 px phone
export const GAP = 8; // ma: the space between compartments
export const PAD = GAP / 2; // every scene keeps half a gap above and below, so stacked scenes sit one gap apart
export const EASE = "cubic-bezier(.2,.7,.2,1)";

type Lch = [number, number, number];

/** Brand tokens, copied from apps/web/src/styles/tokens.css as oklch (light, dark). */
export const TOKENS: Record<string, [Lch, Lch]> = {
  tray: [
    [0.962, 0.006, 80],
    [0.165, 0.014, 268],
  ],
  surface: [
    [0.993, 0.002, 80],
    [0.2, 0.015, 268],
  ],
  raised: [
    [1, 0, 0],
    [0.235, 0.016, 268],
  ],
  subtle: [
    [0.972, 0.005, 80],
    [0.225, 0.015, 268],
  ],
  sunken: [
    [0.945, 0.007, 80],
    [0.175, 0.014, 268],
  ],
  line: [
    [0.905, 0.007, 80],
    [0.285, 0.016, 268],
  ],
  line_strong: [
    [0.86, 0.009, 80],
    [0.35, 0.018, 268],
  ],
  ink: [
    [0.235, 0.012, 70],
    [0.955, 0.005, 268],
  ],
  muted: [
    [0.49, 0.013, 70],
    [0.735, 0.014, 268],
  ],
  faint: [
    [0.58, 0.012, 70],
    [0.6, 0.015, 268],
  ],
  ink_inverse: [
    [0.98, 0.003, 80],
    [0.18, 0.015, 268],
  ],
  accent: [
    [0.515, 0.2, 268],
    [0.555, 0.19, 268],
  ],
  accent_soft: [
    [0.95, 0.028, 268],
    [0.3, 0.07, 268],
  ],
  accent_ink: [
    [0.47, 0.19, 268],
    [0.8, 0.11, 268],
  ],
  shu: [
    [0.635, 0.2, 38],
    [0.7, 0.18, 40],
  ],
  shu_soft: [
    [0.955, 0.03, 45],
    [0.3, 0.07, 38],
  ],
  shu_ink: [
    [0.54, 0.18, 36],
    [0.78, 0.13, 42],
  ],
  success: [
    [0.56, 0.13, 152],
    [0.74, 0.15, 152],
  ],
  success_soft: [
    [0.955, 0.035, 152],
    [0.29, 0.05, 152],
  ],
  success_ink: [
    [0.48, 0.115, 152],
    [0.8, 0.13, 152],
  ],
  warning: [
    [0.72, 0.15, 72],
    [0.82, 0.14, 80],
  ],
  warning_soft: [
    [0.962, 0.045, 85],
    [0.31, 0.055, 75],
  ],
  warning_ink: [
    [0.5, 0.11, 62],
    [0.85, 0.12, 82],
  ],
  danger: [
    [0.565, 0.2, 25],
    [0.585, 0.19, 25],
  ],
  danger_soft: [
    [0.958, 0.025, 20],
    [0.3, 0.07, 22],
  ],
  danger_ink: [
    [0.5, 0.19, 25],
    [0.78, 0.13, 22],
  ],
  folder: [
    [0.72, 0.15, 75],
    [0.8, 0.14, 80],
  ],
  folder_soft: [
    [0.955, 0.05, 85],
    [0.3, 0.06, 78],
  ],
  pdf: [
    [0.565, 0.2, 25],
    [0.74, 0.15, 22],
  ],
  pdf_soft: [
    [0.958, 0.025, 20],
    [0.3, 0.07, 22],
  ],
  doc: [
    [0.515, 0.2, 268],
    [0.75, 0.13, 268],
  ],
  doc_soft: [
    [0.95, 0.028, 268],
    [0.3, 0.07, 268],
  ],
  sheet: [
    [0.56, 0.13, 152],
    [0.74, 0.15, 152],
  ],
  sheet_soft: [
    [0.955, 0.035, 152],
    [0.29, 0.05, 152],
  ],
  slides: [
    [0.635, 0.2, 38],
    [0.74, 0.16, 42],
  ],
  slides_soft: [
    [0.955, 0.03, 45],
    [0.3, 0.07, 38],
  ],
  image: [
    [0.55, 0.17, 330],
    [0.75, 0.13, 330],
  ],
  image_soft: [
    [0.955, 0.03, 330],
    [0.3, 0.06, 330],
  ],
  video: [
    [0.58, 0.13, 225],
    [0.76, 0.11, 225],
  ],
  video_soft: [
    [0.955, 0.03, 225],
    [0.3, 0.05, 225],
  ],
  audio: [
    [0.6, 0.17, 0],
    [0.76, 0.13, 0],
  ],
  audio_soft: [
    [0.96, 0.025, 0],
    [0.3, 0.06, 0],
  ],
  archive: [
    [0.55, 0.07, 60],
    [0.74, 0.06, 65],
  ],
  archive_soft: [
    [0.95, 0.02, 70],
    [0.29, 0.025, 65],
  ],
};

/** GitHub's own interface colors, measured on the live repository page. */
export const NATIVE: Record<"light" | "dark", Record<string, string>> = {
  light: {
    page: "#ffffff",
    gh_fg: "#1f2328",
    gh_muted: "#59636e",
    gh_border: "#d1d9e0",
    gh_code: "#f6f8fa",
    gh_link: "#0969da",
  },
  dark: {
    page: "#0d1117",
    gh_fg: "#f0f6fc",
    gh_muted: "#9198a1",
    gh_border: "#3d444d",
    gh_code: "#151b23",
    gh_link: "#4493f8",
  },
};

/** Python's `math.radians` (`x * (pi / 180)`). */
export const radians = (degrees: number) => degrees * (Math.PI / 180);

/** Convert an oklch color to an sRGB hex string (clipped to gamut). */
export function oklch(lightness: number, chroma: number, hue: number): string {
  const a = chroma * Math.cos(radians(hue));
  const b = chroma * Math.sin(radians(hue));
  const l_ = (lightness + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m_ = (lightness - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s_ = (lightness - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const linear = [
    4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_,
    -1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_,
    -0.0041960863 * l_ - 0.7034186147 * m_ + 1.707614701 * s_,
  ];
  return `#${linear
    .map((raw) => {
      const clipped = Math.min(1.0, Math.max(0.0, raw));
      const encoded = clipped <= 0.0031308 ? 12.92 * clipped : 1.055 * clipped ** (1 / 2.4) - 0.055;
      return pyRound(Math.min(1.0, Math.max(0.0, encoded)) * 255)
        .toString(16)
        .padStart(2, "0");
    })
    .join("")}`;
}

export type Palette = Record<string, string>;
const palettes = new Map<string, Palette>();

/** Colors for a theme. `neutral` is the dark lacquer used by controls that cannot follow GitHub's theme. */
export function palette(theme: string): Palette {
  const cached = palettes.get(theme);
  if (cached) return cached;
  const index = theme === "light" ? 0 : 1;
  const colors: Palette = {};
  for (const [name, pair] of Object.entries(TOKENS)) colors[name] = oklch(...pair[index]);
  Object.assign(colors, NATIVE[theme === "light" ? "light" : "dark"]);
  // On GitHub's canvas the compartment is the tray by day and the surface by night.
  colors.comp = theme === "light" ? (colors.tray as string) : (colors.surface as string);
  colors.card = colors.raised as string;
  colors.well = theme === "light" ? (colors.sunken as string) : oklch(0.155, 0.014, 268);
  colors.white = "#ffffff";
  // Terminals stay dark in both themes: sumi ink by day, the deepest indigo by night.
  colors.term = theme === "light" ? oklch(0.235, 0.012, 70) : oklch(0.155, 0.014, 268);
  colors.term_line = theme === "light" ? oklch(0.33, 0.012, 70) : oklch(0.285, 0.016, 268);
  colors.term_fg = oklch(0.955, 0.005, 268);
  colors.term_muted = theme === "light" ? oklch(0.72, 0.012, 80) : oklch(0.66, 0.014, 268);
  colors.term_accent = oklch(0.8, 0.11, 268);
  colors.term_ok = oklch(0.78, 0.14, 152);
  colors.term_warn = oklch(0.84, 0.13, 80);
  // Lacquer: theme-neutral controls (drawer fronts, keys) that must read on white and on #0d1117.
  colors.lacquer = oklch(0.225, 0.016, 268);
  colors.lacquer_hi = oklch(0.28, 0.018, 268);
  colors.lacquer_line = oklch(0.38, 0.02, 268);
  colors.lacquer_fg = oklch(0.965, 0.004, 268);
  colors.lacquer_muted = oklch(0.76, 0.014, 268);
  colors.key = oklch(0.515, 0.2, 268);
  colors.key_fg = "#ffffff";
  palettes.set(theme, colors);
  return colors;
}

export type Lang = "en" | "es";
export type Theme = "light" | "dark" | "neutral";

/** One output variant of a scene. */
export class Ctx {
  constructor(
    readonly lang: Lang,
    readonly theme: Theme,
    readonly mobile: boolean,
  ) {}

  get w(): number {
    return this.mobile ? MOBILE_W : DESKTOP_W;
  }

  get c(): Palette {
    return palette(this.theme);
  }

  /** Strings for this language: `const t = ctx.pick({ en: {...}, es: {...} })`. */
  pick<T>(table: Record<Lang, T>): T {
    return table[this.lang];
  }

  /** Choose a value by layout. */
  by<T>(desktop: T, mobile: T): T {
    return this.mobile ? mobile : desktop;
  }
}

// --- Fonts -----------------------------------------------------------------------------------

export type Font = "ui" | "mono" | "gh";
type Bucket = Font | "gh-bold";

export const FONT_FILES: Record<Bucket, string> = {
  ui: join(SITE_FONTS, "geist-latin-wght-normal.woff2"),
  mono: join(SITE_FONTS, "geist-mono-latin-wght-normal.woff2"),
  gh: join(HERE, "fonts/mona-sans-regular.woff2"),
  "gh-bold": join(HERE, "fonts/mona-sans-semibold.woff2"),
};
export const FAMILY: Record<Font, string> = { ui: "BentoGeist", mono: "BentoGeistMono", gh: "BentoMona" };
const FALLBACK: Record<Font, string> = {
  ui: "system-ui,-apple-system,'Segoe UI',Helvetica,Arial,sans-serif",
  mono: "ui-monospace,SFMono-Regular,Menlo,Consolas,monospace",
  gh: "-apple-system,BlinkMacSystemFont,'Segoe UI','Noto Sans',Helvetica,Arial,sans-serif",
};

const readJson = (path: string) => JSON.parse(readFileSync(path, "utf8"));
const MONA_WIDTHS: Record<"regular" | "semibold", Record<string, number>> = readJson(
  join(HERE, "fonts/mona-sans-widths.json"),
);
/** Advance widths of the site's Geist fonts instanced at the weights the scenes use (`weightBucket`). */
const GEIST: Record<"ui" | "mono", Map<number, Map<string, number>>> = {
  ui: await geistAdvances(FONT_FILES.ui),
  mono: await geistAdvances(FONT_FILES.mono),
};

async function geistAdvances(file: string): Promise<Map<number, Map<string, number>>> {
  const { upm, byWeight } = await advanceTables(file, [400, 500, 600]);
  return new Map(
    [...byWeight].map(([weight, table]) => [weight, new Map([...table].map(([ch, advance]) => [ch, advance / upm]))]),
  );
}

function advances(font: "ui" | "mono", weight: number): Map<string, number> {
  return GEIST[font].get(weight) as Map<string, number>;
}

const weightBucket = (weight: number) => (weight < 450 ? 400 : weight < 550 ? 500 : 600);

/** Advance width of `value` in px. `spacing` is letter-spacing in em. */
export function measure(value: string, size: number, weight = 400, font: Font = "ui", spacing = 0): number {
  const table: Map<string, number> =
    font === "gh"
      ? new Map(Object.entries(MONA_WIDTHS[weight >= 600 ? "semibold" : "regular"]))
      : advances(font, weightBucket(weight));
  const chars = [...value];
  return pySum(chars.map((ch) => table.get(ch) ?? 0.6)) * size + spacing * size * chars.length;
}

export function hasGlyph(ch: string, font: Font = "ui"): boolean {
  if (font === "gh") return ch in MONA_WIDTHS.regular;
  return advances(font, 400).has(ch);
}

async function fontFace(family: string, file: string, chars: Set<string>, weight: string): Promise<string> {
  const data = await subsetWoff2(file, sortedChars(chars));
  return `@font-face{font-family:${family};src:url(data:font/woff2;base64,${data}) format('woff2');font-weight:${weight}}`;
}

/** Python's `"".join(sorted(chars))`: by code point. */
export function sortedChars(chars: Iterable<string>): string {
  return [...chars].sort((a, b) => (a.codePointAt(0) as number) - (b.codePointAt(0) as number)).join("");
}

// --- Scene -----------------------------------------------------------------------------------

export const ICONS: Record<string, [string, Record<string, string>][]> = readJson(join(HERE, "icons.json"));

/** Compact number for SVG attributes. */
export function n(value: number): string {
  const text = pyFixed(value, 2).replace(/0+$/, "").replace(/\.$/, "");
  return text === "-0" || text === "" ? "0" : text;
}

/** Python's `html.escapeXml(value)` (quotes included). */
export function escapeXml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#x27;");
}

/** Python's `str(value)` for the values the scenes pass (strings, ints and floats). */
export function str(value: unknown): string {
  if (typeof value === "number" && Number.isFinite(value) && Math.abs(value) >= 1e16) return value.toExponential();
  return String(value);
}

/** Python `len(value)`: code points. */
export const len = (value: string) => [...value].length;

/** Python's whitespace `str.split()`. */
export const words = (value: string) => value.split(/\s+/).filter(Boolean);

export function autoTracking(size: number, font: Font): number {
  if (font !== "ui") return 0;
  return size >= 22 ? -0.022 : size >= 16 ? -0.012 : 0;
}

export type Kw = Record<string, unknown>;
type Css = Record<string, string | number>;
export type Key = [number, Css] | [number, Css, string];

function isKw(value: unknown): value is Kw {
  return value !== null && typeof value === "object" && Object.getPrototypeOf(value) === Object.prototype;
}

/** Bind optional positional arguments (in `names` order) and a trailing keyword object onto `defaults`. */
function bind<T extends Kw>(rest: unknown[], names: (keyof T)[], defaults: T): T {
  const out: Kw = { ...defaults };
  const kw = rest.length && isKw(rest[rest.length - 1]) ? (rest[rest.length - 1] as Kw) : null;
  const positional = kw ? rest.slice(0, -1) : rest;
  positional.forEach((value, index) => {
    if (value !== undefined) out[names[index] as string] = value;
  });
  if (kw) for (const [key, value] of Object.entries(kw)) if (value !== undefined) out[key] = value;
  return out as T;
}

/** Python truthiness for the values the kit sees. */
const truthy = (value: unknown) => Boolean(value) && !(Array.isArray(value) && value.length === 0);
const or = <T>(value: T | null | undefined | "" | 0, fallback: T): T => (truthy(value) ? (value as T) : fallback);
const cssBody = (props: Css) =>
  Object.entries(props)
    .map(([prop, value]) => `${prop}:${str(value)}`)
    .join(";");

/** Accumulates an SVG: body, defs, CSS and the glyphs each font must carry. */
export class Scene {
  readonly ctx: Ctx;
  readonly c: Palette;
  w: number;
  h: number;
  title: string;
  desc: string;
  cycle: number;
  private body: string[] = [];
  private defsList: string[] = [];
  private cssList: string[] = [];
  private chars: Record<Bucket, Set<string>> = { ui: new Set(), mono: new Set(), gh: new Set(), "gh-bold": new Set() };
  private count = 0;

  constructor(ctx: Ctx, h: number, options: { title: string; desc?: string; cycle?: number; w?: number | null }) {
    this.ctx = ctx;
    this.c = ctx.c;
    this.w = or(options.w, ctx.w);
    this.h = h;
    this.title = options.title;
    this.desc = options.desc ?? "";
    this.cycle = options.cycle ?? 16.0;
  }

  // -- plumbing

  add(...parts: string[]): void {
    this.body.push(...parts);
  }

  uid(prefix = "k"): string {
    this.count += 1;
    return `${prefix}${this.count}`;
  }

  css(rule: string): void {
    this.cssList.push(rule);
  }

  defs(markup: string): void {
    this.defsList.push(markup);
  }

  // -- shapes

  /** rect(x, y, w, h, r=0, fill=None, stroke=None, sw=1, cls="", extra="") */
  rect(x: number, y: number, w: number, h: number, ...rest: unknown[]): string {
    const o = bind(rest, ["r", "fill", "stroke", "sw", "cls", "extra"], {
      r: 0 as number,
      fill: null as string | null,
      stroke: null as string | null,
      sw: 1 as number,
      cls: "",
      extra: "",
    });
    let attrs = `x="${n(x)}" y="${n(y)}" width="${n(w)}" height="${n(h)}"`;
    if (o.r) attrs += ` rx="${n(o.r)}"`;
    attrs += ` fill="${o.fill || "none"}"`;
    if (o.stroke) attrs += ` stroke="${o.stroke}" stroke-width="${n(o.sw)}"`;
    if (o.cls) attrs += ` class="${o.cls}"`;
    return o.extra ? `<rect ${attrs} ${o.extra}/>` : `<rect ${attrs}/>`;
  }

  /** A compartment of the tray: the README's basic container. Never nest one inside another. comp(x, y, w, h, r=18, fill=None, stroke=None, cls="") */
  comp(x: number, y: number, w: number, h: number, ...rest: unknown[]): string {
    const o = bind(rest, ["r", "fill", "stroke", "cls"], {
      r: 18 as number,
      fill: null as string | null,
      stroke: null as string | null,
      cls: "",
    });
    const c = this.c;
    return this.rect(x + 0.5, y + 0.5, w - 1, h - 1, o.r, o.fill || c.comp, o.stroke || c.line, 1, o.cls);
  }

  /** A raised surface inside a compartment (a window, a row, a field). card(x, y, w, h, r=12, fill=None, stroke=None, cls="") */
  card(x: number, y: number, w: number, h: number, ...rest: unknown[]): string {
    const o = bind(rest, ["r", "fill", "stroke", "cls"], {
      r: 12 as number,
      fill: null as string | null,
      stroke: null as string | null,
      cls: "",
    });
    const c = this.c;
    return this.rect(x + 0.5, y + 0.5, w - 1, h - 1, o.r, o.fill || c.card, o.stroke || c.line, 1, o.cls);
  }

  /** circle(cx, cy, r, fill=None, stroke=None, sw=1, cls="", extra="") */
  circle(cx: number, cy: number, r: number, ...rest: unknown[]): string {
    const o = bind(rest, ["fill", "stroke", "sw", "cls", "extra"], {
      fill: null as string | null,
      stroke: null as string | null,
      sw: 1 as number,
      cls: "",
      extra: "",
    });
    let attrs = `cx="${n(cx)}" cy="${n(cy)}" r="${n(r)}" fill="${o.fill || "none"}"`;
    if (o.stroke) attrs += ` stroke="${o.stroke}" stroke-width="${n(o.sw)}"`;
    if (o.cls) attrs += ` class="${o.cls}"`;
    return o.extra ? `<circle ${attrs} ${o.extra}/>` : `<circle ${attrs}/>`;
  }

  /** line(x1, y1, x2, y2, stroke=None, sw=1, cls="", extra="") */
  line(x1: number, y1: number, x2: number, y2: number, ...rest: unknown[]): string {
    const o = bind(rest, ["stroke", "sw", "cls", "extra"], {
      stroke: null as string | null,
      sw: 1 as number,
      cls: "",
      extra: "",
    });
    let attrs = `d="M${n(x1)} ${n(y1)}L${n(x2)} ${n(y2)}" fill="none" stroke="${o.stroke || this.c.line}" stroke-width="${n(o.sw)}"`;
    if (o.cls) attrs += ` class="${o.cls}"`;
    return `<path ${attrs} stroke-linecap="round" ${o.extra}/>`;
  }

  /** path(d, fill=None, stroke=None, sw=1, cls="", extra="") */
  path(d: string, ...rest: unknown[]): string {
    const o = bind(rest, ["fill", "stroke", "sw", "cls", "extra"], {
      fill: null as string | null,
      stroke: null as string | null,
      sw: 1 as number,
      cls: "",
      extra: "",
    });
    let attrs = `d="${d}" fill="${o.fill || "none"}"`;
    if (o.stroke) {
      attrs += ` stroke="${o.stroke}" stroke-width="${n(o.sw)}" stroke-linecap="round" stroke-linejoin="round"`;
    }
    if (o.cls) attrs += ` class="${o.cls}"`;
    return o.extra ? `<path ${attrs} ${o.extra}/>` : `<path ${attrs}/>`;
  }

  /** Group. Animate groups (via `cls`), never elements that carry a `transform` attribute. g(...content, {cls, transform, extra}) */
  g(...content: (string | { cls?: string; transform?: string; extra?: string })[]): string {
    const last = content[content.length - 1];
    const o = isKw(last) ? (last as { cls?: string; transform?: string; extra?: string }) : {};
    const parts = (isKw(last) ? content.slice(0, -1) : content) as string[];
    let attrs = "";
    if (o.cls) attrs += ` class="${o.cls}"`;
    if (o.transform) attrs += ` transform="${o.transform}"`;
    if (o.extra) attrs += ` ${o.extra}`;
    return `<g${attrs}>${parts.join("")}</g>`;
  }

  /** Group translated to (x, y), for content drawn around its own origin. at(x, y, ...content, {cls}) */
  at(x: number, y: number, ...content: (string | { cls?: string })[]): string {
    const last = content[content.length - 1];
    const cls = isKw(last) ? ((last as { cls?: string }).cls ?? "") : "";
    const parts = (isKw(last) ? content.slice(0, -1) : content) as string[];
    return this.g(...parts, { cls, transform: `translate(${n(x)} ${n(y)})` });
  }

  /** Define a rounded clip; use as `extra: 'clip-path="url(#id)"'` on a group. */
  clip(x: number, y: number, w: number, h: number, r = 0): string {
    const ident = this.uid("c");
    this.defs(`<clipPath id="${ident}">${this.rect(x, y, w, h, r, "#000")}</clipPath>`);
    return ident;
  }

  /** Linear gradient paint; returns `url(#id)`. 90 = top to bottom, 0 = left to right. */
  gradient(start: string, end: string, angle = 90): string {
    const ident = this.uid("g");
    const dx = Math.cos(radians(angle));
    const dy = Math.sin(radians(angle));
    this.defs(
      `<linearGradient id="${ident}" x1="${n(0.5 - dx / 2)}" y1="${n(0.5 - dy / 2)}" x2="${n(0.5 + dx / 2)}" ` +
        `y2="${n(0.5 + dy / 2)}"><stop stop-color="${start}"/><stop offset="1" stop-color="${end}"/></linearGradient>`,
    );
    return `url(#${ident})`;
  }

  // -- text

  /** width(value, size, weight=400, font="ui", spacing=None) */
  width(value: string, size: number, ...rest: unknown[]): number {
    const o = bind(rest, ["weight", "font", "spacing"], {
      weight: 400 as number,
      font: "ui" as Font,
      spacing: null as number | null,
    });
    const tracking = o.spacing === null ? autoTracking(size, o.font) : o.spacing;
    return measure(value, size, o.weight, o.font, tracking);
  }

  /**
   * One line of text; `y` is the baseline. Fonts: "ui" (Geist), "mono" (Geist Mono), "gh" (GitHub's own).
   * text(x, y, value, size=14, weight=400, fill=None, anchor="start", font="ui", spacing=None, cls="", extra="")
   *
   * `spacing` is letter-spacing in em; by default titles tighten like the brand book says.
   * Characters outside the embedded fonts (arrows, check marks, box drawing) must be drawn as icons.
   */
  text(x: number, y: number, raw: unknown, ...rest: unknown[]): string {
    const o = bind(rest, ["size", "weight", "fill", "anchor", "font", "spacing", "cls", "extra"], {
      size: 14 as number,
      weight: 400 as number,
      fill: null as string | null,
      anchor: "start",
      font: "ui" as Font,
      spacing: null as number | null,
      cls: "",
      extra: "",
    });
    const value = str(raw);
    const bucket: Bucket = o.font === "gh" && o.weight >= 600 ? "gh-bold" : o.font;
    for (const ch of value) this.chars[bucket].add(ch);
    const tracking = o.spacing === null ? autoTracking(o.size, o.font) : o.spacing;
    let attrs = `x="${n(x)}" y="${n(y)}" font-size="${n(o.size)}" fill="${o.fill || this.c.ink}"`;
    if (o.weight !== 400) attrs += ` font-weight="${o.weight}"`;
    if (o.anchor !== "start") attrs += ` text-anchor="${o.anchor}"`;
    if (tracking) attrs += ` letter-spacing="${n(tracking * o.size)}"`;
    const classes = [({ mono: "m", gh: "n" } as Record<string, string>)[o.font] ?? "", o.cls].filter(Boolean).join(" ");
    if (classes) attrs += ` class="${classes}"`;
    if (o.extra) attrs += ` ${o.extra}`;
    return `<text ${attrs}>${escapeXml(value)}</text>`;
  }

  /** Break `value` into lines no wider than `max_w`. A newline forces a break. wrap(value, size, max_w, weight=400, font="ui") */
  wrap(value: string, size: number, maxW: number, ...rest: unknown[]): string[] {
    const o = bind(rest, ["weight", "font"], { weight: 400 as number, font: "ui" as Font });
    const lines: string[] = [];
    for (const paragraph of value.split("\n")) {
      let current = "";
      for (const word of words(paragraph)) {
        const candidate = `${current} ${word}`.trim();
        if (current && this.width(candidate, size, o.weight, o.font) > maxW) {
          lines.push(current);
          current = word;
        } else {
          current = candidate;
        }
      }
      lines.push(current);
    }
    return lines;
  }

  /**
   * Wrapped text. `y` is the first baseline. Returns [markup, y of the baseline after the last line].
   * para(x, y, value, size=14, max_w=300, lh=None, weight=400, fill=None, anchor="start", font="ui", cls="")
   */
  para(x: number, y: number, value: string, ...rest: unknown[]): [string, number] {
    const o = bind(rest, ["size", "max_w", "lh", "weight", "fill", "anchor", "font", "cls"], {
      size: 14 as number,
      max_w: 300 as number,
      lh: null as number | null,
      weight: 400 as number,
      fill: null as string | null,
      anchor: "start",
      font: "ui" as Font,
      cls: "",
    });
    const lh = o.lh || pyRound(o.size * 1.5);
    const lines = this.wrap(value, o.size, o.max_w, o.weight, o.font);
    const markup = lines
      .map((line, i) =>
        this.text(x, y + i * lh, line, o.size, o.weight, o.fill || this.c.muted, o.anchor, o.font, { cls: o.cls }),
      )
      .join("");
    return [markup, y + lines.length * lh];
  }

  /** Truncate with an ellipsis so `value` fits in `room` px. fit(value, size, room, weight=400, font="ui") */
  fit(value: string, size: number, room: number, ...rest: unknown[]): string {
    const o = bind(rest, ["weight", "font"], { weight: 400 as number, font: "ui" as Font });
    if (this.width(value, size, o.weight, o.font) <= room) return value;
    let chars = [...value];
    while (chars.length && this.width(`${chars.join("")}…`, size, o.weight, o.font) > room) chars = chars.slice(0, -1);
    return `${chars.join("").trimEnd()}…`;
  }

  /**
   * Section header drawn straight on the page: a mono eyebrow and a title.
   *
   * Every section scene starts with one. Returns [markup, y where the first compartment starts].
   */
  heading(eyebrow: string, title: string, y: number = PAD): [string, number] {
    const c = this.c;
    const mobile = this.ctx.mobile;
    const size = mobile ? 22 : 27;
    const eyebrowY = y + (mobile ? 30 : 40);
    const parts = [
      this.text(2, eyebrowY, eyebrow.toUpperCase(), mobile ? 11 : 11.5, 500, c.faint, { font: "mono", spacing: 0.08 }),
    ];
    let lineY = eyebrowY + (mobile ? 29 : 35);
    for (const line of this.wrap(title, size, this.w - 8, 600)) {
      parts.push(this.text(1, lineY, line, size, 600));
      lineY += pyRound(size * 1.2);
    }
    return [parts.join(""), lineY - pyRound(size * 1.2) + (mobile ? 18 : 22)];
  }

  // -- brand pieces

  /** Lucide icon with its top-left corner at (x, y). `sw` is the stroke width in px. icon(name, x, y, size=16, color=None, sw=1.6, cls="") */
  icon(name: string, x: number, y: number, ...rest: unknown[]): string {
    const o = bind(rest, ["size", "color", "sw", "cls"], {
      size: 16 as number,
      color: null as string | null,
      sw: 1.6 as number,
      cls: "",
    });
    const scale = o.size / 24;
    const shapes = (ICONS[name] ?? []).map(
      ([tag, attrs]) =>
        `<${tag} ${Object.entries(attrs)
          .map(([key, value]) => `${key}="${value}"`)
          .join(" ")}/>`,
    );
    if (!ICONS[name]) throw new Error(`unknown icon ${name}`);
    const klass = o.cls ? ` class="${o.cls}"` : "";
    return (
      `<g${klass} transform="translate(${n(x)} ${n(y)}) scale(${n(scale)})" fill="none" ` +
      `stroke="${o.color || this.c.muted}" stroke-width="${n(o.sw / scale)}" stroke-linecap="round" ` +
      `stroke-linejoin="round">${shapes.join("")}</g>`
    );
  }

  /** The Bento mark: a lacquered box, three compartments and, at most once per scene, the ume. logo(x, y, size=32, ume=True, box=None, cell=None) */
  logo(x: number, y: number, ...rest: unknown[]): string {
    const o = bind(rest, ["size", "ume", "box", "cell"], {
      size: 32 as number,
      ume: true as boolean,
      box: null as string | null,
      cell: null as string | null,
    });
    const c = this.c;
    const scale = o.size / 32;
    const box = o.box || c.ink;
    const cell = o.cell || (this.ctx.theme !== "neutral" ? c.comp : c.lacquer);
    const dot = o.ume ? `<circle cx="22.25" cy="22" r="2.75" fill="${c.shu}"/>` : "";
    return (
      `<g transform="translate(${n(x)} ${n(y)}) scale(${n(scale)})"><rect width="32" height="32" rx="9" fill="${box}"/>` +
      `<rect x="4.5" y="5" width="10.5" height="22" rx="3.5" fill="${cell}"/>` +
      `<rect x="17" y="5" width="10.5" height="10" rx="3.5" fill="${cell}"/>` +
      `<rect x="17" y="17" width="10.5" height="10" rx="3.5" fill="${cell}"/>${dot}</g>`
    );
  }

  /**
   * A pill with its top-left corner at (x, y). Returns [markup, width].
   * chip(x, y, label, size=12, fg=None, bg=None, stroke=None, h=24, pad=10, icon=None, weight=500, font="ui")
   */
  chip(x: number, y: number, label: string, ...rest: unknown[]): [string, number] {
    const o = bind(rest, ["size", "fg", "bg", "stroke", "h", "pad", "icon", "weight", "font"], {
      size: 12 as number,
      fg: null as string | null,
      bg: null as string | null,
      stroke: null as string | null,
      h: 24 as number,
      pad: 10 as number,
      icon: null as string | null,
      weight: 500 as number,
      font: "ui" as Font,
    });
    const c = this.c;
    const fg = o.fg || (c.muted as string);
    const textW = this.width(label, o.size, o.weight, o.font);
    const iconW = o.icon ? o.size + 5 : 0;
    const w = o.pad * 2 + iconW + textW;
    const parts = [this.rect(x + 0.5, y + 0.5, w - 1, o.h - 1, o.h / 2, o.bg || c.card, o.stroke)];
    if (o.icon) parts.push(this.icon(o.icon, x + o.pad, y + (o.h - o.size - 1) / 2, o.size + 1, fg));
    parts.push(
      this.text(x + o.pad + iconW, y + o.h / 2 + o.size * 0.36, label, o.size, o.weight, fg, { font: o.font }),
    );
    return [parts.join(""), w];
  }

  /** A keyboard key or code token in mono. Returns [markup, width]. */
  kbd(x: number, y: number, label: string, size = 11): [string, number] {
    const c = this.c;
    const w = this.width(label, size, 500, "mono") + 12;
    return [
      this.rect(x + 0.5, y + 0.5, w - 1, 19, 6, c.card, c.line) +
        this.text(x + 6, y + 14, label, size, 500, c.muted, { font: "mono" }),
      w,
    ];
  }

  /** A stand-in photograph: sky, sun and two hills in the brand's food colors. photo(x, y, w, h, seed=0, r=8) */
  photo(x: number, y: number, w: number, h: number, seed = 0, r = 8): string {
    const c = this.c;
    const skies: [string, string][] = [
      [c.video_soft as string, c.video as string],
      [c.folder_soft as string, c.slides as string],
      [c.image_soft as string, c.image as string],
      [c.sheet_soft as string, c.sheet as string],
      [c.audio_soft as string, c.audio as string],
      [c.doc_soft as string, c.doc as string],
    ];
    const [sky, tone] = skies[pyMod(seed, skies.length)] as [string, string];
    const ident = this.clip(x, y, w, h, r);
    const sunX = x + w * (0.28 + (0.44 * pyMod(seed * 37, 10)) / 10);
    const sunY = y + h * (0.3 + 0.1 * pyMod(seed * 13, 3));
    const peak = 0.35 + (0.3 * pyMod(seed * 53, 10)) / 10;
    const far =
      `M${n(x)} ${n(y + h * 0.78)}Q${n(x + w * peak)} ${n(y + h * 0.42)} ${n(x + w * (peak + 0.3))} ${n(y + h * 0.7)}` +
      `T${n(x + w)} ${n(y + h * 0.62)}V${n(y + h)}H${n(x)}Z`;
    const near =
      `M${n(x)} ${n(y + h * 0.9)}Q${n(x + w * (1 - peak))} ${n(y + h * 0.6)} ${n(x + w)} ${n(y + h * 0.86)}` +
      `V${n(y + h)}H${n(x)}Z`;
    return this.g(
      this.rect(x, y, w, h, 0, sky),
      this.circle(sunX, sunY, Math.min(w, h) * 0.11, tone, { extra: 'opacity=".55"' }),
      this.path(far, tone, { extra: 'opacity=".45"' }),
      this.path(near, tone, { extra: 'opacity=".8"' }),
      { extra: `clip-path="url(#${ident})"` },
    );
  }

  /** A check mark centered at (cx, cy); the fonts carry no such glyph. check(cx, cy, size=14, color=None, sw=1.8) */
  check(cx: number, cy: number, ...rest: unknown[]): string {
    const o = bind(rest, ["size", "color", "sw"], {
      size: 14 as number,
      color: null as string | null,
      sw: 1.8 as number,
    });
    const k = o.size / 14;
    const d = `M${n(cx - 4.2 * k)} ${n(cy + 0.3 * k)}l${n(2.8 * k)} ${n(2.9 * k)} ${n(5.6 * k)}-${n(6 * k)}`;
    return this.path(d, null, o.color || this.c.success, o.sw);
  }

  /** A straight arrow from (x1, y1) to (x2, y2) with an open head. arrow(x1, y1, x2, y2, color=None, sw=1.6, head=5) */
  arrow(x1: number, y1: number, x2: number, y2: number, ...rest: unknown[]): string {
    const o = bind(rest, ["color", "sw", "head"], {
      color: null as string | null,
      sw: 1.6 as number,
      head: 5 as number,
    });
    const angle = Math.atan2(y2 - y1, x2 - x1);
    const left = [x2 - o.head * Math.cos(angle - 0.6), y2 - o.head * Math.sin(angle - 0.6)] as const;
    const right = [x2 - o.head * Math.cos(angle + 0.6), y2 - o.head * Math.sin(angle + 0.6)] as const;
    const d = `M${n(x1)} ${n(y1)}L${n(x2)} ${n(y2)}M${n(left[0])} ${n(left[1])}L${n(x2)} ${n(y2)}L${n(right[0])} ${n(right[1])}`;
    return this.path(d, null, o.color || this.c.faint, o.sw);
  }

  /** A terminal window (dark in both themes). Content starts at (x + 16, y + 52) in c.term_* colors. */
  terminal(x: number, y: number, w: number, h: number, title = "", r = 12): string {
    const c = this.c;
    const parts = [this.rect(x + 0.5, y + 0.5, w - 1, h - 1, r, c.term, c.term_line)];
    for (let i = 0; i < 3; i++) parts.push(this.circle(x + 18 + i * 14, y + 17, 4, c.term_line));
    if (title) parts.push(this.text(x + w / 2, y + 21, title, 11.5, 500, c.term_muted, "middle", "mono"));
    parts.push(this.line(x + 1, y + 34, x + w - 1, y + 34, c.term_line));
    return parts.join("");
  }

  // -- motion

  /**
   * A CSS animation on the scene's shared timeline; returns the class to put on a group.
   *
   * `keys` is a list of `[seconds, {css-property: value}]` or `[seconds, {...}, easing]`; the easing applies from
   * that key to the next one. Times run from 0 to `this.cycle` (or `dur` for an independent loop) and the animation
   * repeats forever, so make the first and last keys match. `base` is the style when motion is off (reduced motion,
   * static previews): leave it empty when the element's drawn state is its final state, pass `{opacity: 0}` for
   * elements that only exist in passing. `origin: "center"` makes scale and rotate turn around the element's box.
   */
  track(
    keys: Key[],
    options: {
      ease?: string;
      base?: Css | null;
      origin?: string | null;
      dur?: number | null;
      delay?: number;
      once?: boolean;
    } = {},
  ): string {
    const ease = options.ease ?? EASE;
    const total = options.dur || this.cycle;
    const name = this.uid();
    const frames: [number, string][] = [];
    for (const key of [...keys].sort((a, b) => a[0] - b[0])) {
      const [at, props] = key;
      const easing = key.length > 2 ? (key[2] as string) : ease;
      frames.push([
        Math.min(100.0, Math.max(0.0, (at / total) * 100)),
        `${cssBody(props)};animation-timing-function:${easing}`,
      ]);
    }
    const first = frames[0] as [number, string];
    if (first[0] > 0) frames.unshift([0.0, first[1]]);
    const last = frames[frames.length - 1] as [number, string];
    if (last[0] < 100) frames.push([100.0, last[1]]);
    const steps = frames
      .map(([pct, body]) => `${pct % 1 === 0 ? n(pct) : pyFixed(pct, 3).replace(/0+$/, "")}%{${body}}`)
      .join("");
    let rule = `animation:${name} ${n(total)}s linear ${n(options.delay ?? 0.0)}s ${options.once ? "1 both" : "infinite both"}`;
    if (options.origin) rule += `;transform-box:fill-box;transform-origin:${options.origin}`;
    if (options.base && Object.keys(options.base).length) rule += `;${cssBody(options.base)}`;
    this.css(`@keyframes ${name}{${steps}}.${name}{${rule}}`);
    return name;
  }

  /**
   * Fade-and-rise in at `t`, stay, fade out at `out` (default: just before the loop restarts).
   * show(t, out=None, {dy=6, dx=0, dur=0.5, still=True})
   *
   * `still: false` hides the element when motion is off, for things that only exist in passing.
   */
  show(
    t: number,
    out?: number | null | { dy?: number; dx?: number; dur?: number; still?: boolean },
    options: { dy?: number; dx?: number; dur?: number; still?: boolean } = {},
  ): string {
    let outValue: number | null | undefined;
    let opts = options;
    if (isKw(out)) opts = out as typeof options;
    else outValue = out as number | null | undefined;
    const dy = opts.dy ?? 6.0;
    const dx = opts.dx ?? 0.0;
    const dur = opts.dur ?? 0.5;
    const still = opts.still ?? true;
    const end = outValue === null || outValue === undefined ? this.cycle - 0.7 : outValue;
    const hidden = { opacity: 0, transform: `translate(${n(dx)}px,${n(dy)}px)` };
    const shown = { opacity: 1, transform: "translate(0,0)" };
    const gone = { opacity: 0, transform: "translate(0,0)" };
    const keys: Key[] = [
      [0, hidden],
      [t, hidden],
      [t + dur, shown],
      [end, shown, "ease-in"],
      [end + 0.4, gone],
      [this.cycle, hidden],
    ];
    return this.track(keys, { base: still ? null : { opacity: 0 } });
  }

  /** An independent ambient loop: `frames` maps percent (0-100) to css properties. loop(frames, dur, {ease, delay, origin}) */
  loop(
    frames: Record<number, Css>,
    dur: number,
    options: { ease?: string; delay?: number; origin?: string | null } = {},
  ): string {
    const keys: Key[] = Object.entries(frames)
      .map(([pct, props]) => [Number(pct), props] as [number, Css])
      .sort((a, b) => a[0] - b[0])
      .map(([pct, props]) => [(pct / 100) * dur, props]);
    return this.track(keys, {
      ease: options.ease ?? "ease-in-out",
      dur,
      delay: options.delay ?? 0.0,
      origin: options.origin ?? null,
    });
  }

  /**
   * Text typed left to right starting at `t0`, erased at `out`. Needs the solid color behind it as `bg`.
   * typed(x, y, value, t0, {cps=32, size=13, fill=None, bg=None, weight=400, out=None, caret=True, font="mono"})
   *
   * Returns [markup, time the typing ends]. When motion is off the full text shows.
   */
  typed(
    x: number,
    y: number,
    value: string,
    t0: number,
    options: {
      cps?: number;
      size?: number;
      fill?: string | null;
      bg?: string | null;
      weight?: number;
      out?: number | null;
      caret?: boolean;
      font?: Font;
    } = {},
  ): [string, number] {
    const c = this.c;
    const cps = options.cps ?? 32.0;
    const size = options.size ?? 13;
    const weight = options.weight ?? 400;
    const font = options.font ?? "mono";
    const caret = options.caret ?? true;
    const out = options.out === null || options.out === undefined ? this.cycle - 0.7 : options.out;
    const width = this.width(value, size, weight, font);
    const count = len(value);
    const end = t0 + count / cps;
    const steps = `steps(${Math.max(1, count)},end)`;
    const cover = this.track(
      [
        [0, { transform: "translate(0,0)", opacity: 1 }, "steps(1,end)"],
        [t0, { transform: "translate(0,0)", opacity: 1 }, steps],
        [end, { transform: `translate(${n(width)}px,0)`, opacity: 1 }, "steps(1,end)"],
        [out, { transform: "translate(0,0)", opacity: 1 }, "steps(1,end)"],
        [this.cycle, { transform: "translate(0,0)", opacity: 1 }],
      ],
      { base: { opacity: 0 } },
    );
    const parts = [this.text(x, y, value, size, weight, options.fill || c.term_fg, { font })];
    const shield = this.rect(x - 1, y - size * 1.05, width + 4, size * 1.5, 0, options.bg || c.term);
    let bar = "";
    if (caret) {
      const blink = this.loop({ 0: { opacity: 1 }, 50: { opacity: 1 }, 51: { opacity: 0 }, 100: { opacity: 0 } }, 1.1);
      bar = this.rect(x + 1, y - size * 0.86, size * 0.52, size * 1.08, 1, options.fill || c.term_fg, { cls: blink });
    }
    // Clipped to the line, so the sliding cover never paints outside the text it hides.
    const clip = this.clip(x - 1, y - size * 1.05, width + size * 0.6 + 4, size * 1.5);
    parts.push(this.g(this.g(shield, bar, { cls: cover }), { extra: `clip-path="url(#${clip})"` }));
    return [parts.join(""), end];
  }

  /** A path that draws itself from `t0` over `dur` seconds and stays until `out`. draw(d, t0, dur=0.8, {stroke, sw=1.5, out, extra}) */
  draw(
    d: string,
    t0: number,
    dur: number | { stroke?: string | null; sw?: number; out?: number | null; extra?: string } = 0.8,
    options: { stroke?: string | null; sw?: number; out?: number | null; extra?: string } = {},
  ): string {
    let duration = 0.8;
    let opts = options;
    if (typeof dur === "number") duration = dur;
    else opts = dur;
    const out = opts.out === null || opts.out === undefined ? this.cycle - 0.7 : opts.out;
    const cls = this.track([
      [0, { "stroke-dashoffset": 1 }],
      [t0, { "stroke-dashoffset": 1 }, "ease-in-out"],
      [t0 + duration, { "stroke-dashoffset": 0 }],
      [out, { "stroke-dashoffset": 0, opacity: 1 }, "ease-in"],
      [out + 0.4, { "stroke-dashoffset": 0, opacity: 0 }],
      [this.cycle, { "stroke-dashoffset": 1, opacity: 0 }],
    ]);
    return (
      `<path d="${d}" pathLength="1" fill="none" stroke="${opts.stroke || this.c.line_strong}" stroke-width="${n(opts.sw ?? 1.5)}" ` +
      `stroke-linecap="round" stroke-linejoin="round" stroke-dasharray="1" class="${cls}" ${opts.extra ?? ""}/>`
    );
  }

  // -- output

  async render(): Promise<string> {
    const faces: string[] = [];
    if (this.chars.ui.size) faces.push(await fontFace(FAMILY.ui, FONT_FILES.ui, this.chars.ui, "100 900"));
    if (this.chars.mono.size) faces.push(await fontFace(FAMILY.mono, FONT_FILES.mono, this.chars.mono, "100 900"));
    if (this.chars.gh.size) faces.push(await fontFace(FAMILY.gh, FONT_FILES.gh, this.chars.gh, "400"));
    if (this.chars["gh-bold"].size) {
      faces.push(await fontFace(FAMILY.gh, FONT_FILES["gh-bold"], this.chars["gh-bold"], "600"));
    }
    let style = faces.join("");
    style += `svg{font-family:${FAMILY.ui},${FALLBACK.ui};text-rendering:geometricPrecision}`;
    if (this.chars.mono.size) style += `.m{font-family:${FAMILY.mono},${FALLBACK.mono}}`;
    if (this.chars.gh.size || this.chars["gh-bold"].size) style += `.n{font-family:${FAMILY.gh},${FALLBACK.gh}}`;
    style += this.cssList.join("");
    if (this.cssList.length) style += "@media (prefers-reduced-motion:reduce){*{animation:none!important}}";
    const defs = this.defsList.length ? `<defs>${this.defsList.join("")}</defs>` : "";
    const desc = this.desc ? `<desc>${escapeXml(this.desc)}</desc>` : "";
    return (
      `<svg xmlns="http://www.w3.org/2000/svg" width="${n(this.w)}" height="${n(this.h)}" ` +
      `viewBox="0 0 ${n(this.w)} ${n(this.h)}" role="img">` +
      `<title>${escapeXml(this.title)}</title>${desc}${defs}<style>${style}</style>${this.body.join("")}</svg>\n`
    );
  }
}

/** Python's `%` (result has the sign of the divisor). */
export function pyMod(a: number, b: number): number {
  return ((a % b) + b) % b;
}

/** Python's `range(start, stop, step)` as an array. */
export function range(start: number, stop?: number, step = 1): number[] {
  const [from, to] = stop === undefined ? [0, start] : [start, stop];
  const out: number[] = [];
  for (let i = from; step > 0 ? i < to : i > to; i += step) out.push(i);
  return out;
}

export type SceneBuilder = (ctx: Ctx) => Scene;
export interface SceneModule {
  THEMED: boolean;
  SCENES: Record<string, SceneBuilder>;
}
