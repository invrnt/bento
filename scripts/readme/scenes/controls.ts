/**
 * Controls: the navigation bar, the drawer fronts and the keys.
 *
 * These images are real links and native `<details>` summaries, so they cannot follow GitHub's theme: each one is
 * drawn once, in dark lacquer or indigo, and reads on the white canvas and on the dark one. They are static and
 * transparent outside their own pill or card.
 */

import { type Ctx, type Lang, Scene, type SceneBuilder } from "../kit";

export const THEMED = false;

type Copy = Record<string, string | string[]>;

/**
 * Per language: navigation labels are [desktop, mobile, accessible name], drawers are [name, description], keys are
 * [desktop, mobile].
 */
const T: Record<Lang, Copy> = {
  en: {
    brand: ["Bento", "Bento", "Bento"],
    install: ["Install", "Install", "Install"],
    how: ["How it works", "How", "How it works"],
    privacy: ["Privacy", "Privacy", "Privacy"],
    agents: ["For agents", "Agents", "For agents"],
    lang: ["Español", "Español", "Leer en español"],
    linux: ["Linux", "Desktop app for any distro. No sudo."],
    macos: ["macOS", "macOS 13+, Apple silicon or Intel. One line, no password."],
    windows: ["Windows", "Windows 10 or 11. One line in PowerShell, no admin."],
    android: ["Android", "Android 10 or later, signed APK."],
    terminal: ["Terminal and AI agents", "CLI for servers, Raspberry Pi and coding agents."],
    "pick-terminal": "Terminal",
    source: ["Build from source", "For contributors: API, worker and web on your machine."],
    text: ["Text edition", "This whole page as plain text."],
    "download-macos": ["Download for macOS", "Download"],
    "download-windows": ["Download for Windows", "Download"],
    "download-android": ["Download for Android", "Download"],
    demo: ["Watch the 22-second demo · Real app, simulated Telegram account", "Watch the 22-second demo"],
    site: ["bentocloud.app", "bentocloud.app"],
    guides: ["User guides", "User guides"],
    contributing: ["Contributing guide", "Contribute"],
    issues: ["Good first issues", "Issues"],
    security: ["Security policy", "Security"],
    docs: ["Developer docs", "Docs"],
  },
  es: {
    brand: ["Bento", "Bento", "Bento"],
    install: ["Instalar", "Instalar", "Instalar"],
    how: ["Cómo funciona", "Cómo", "Cómo funciona"],
    privacy: ["Privacidad", "Cifrado", "Privacidad"],
    agents: ["Para agentes", "Agentes", "Para agentes"],
    lang: ["English", "English", "Read in English"],
    linux: ["Linux", "App de escritorio para cualquier distro. Sin sudo."],
    macos: ["macOS", "macOS 13+, Apple silicon o Intel. Una línea, sin contraseña."],
    windows: ["Windows", "Windows 10 u 11. Una línea en PowerShell, sin admin."],
    android: ["Android", "Android 10 o posterior, APK firmado."],
    terminal: ["Terminal y agentes de IA", "CLI para servidores, Raspberry Pi y agentes de código."],
    "pick-terminal": "Terminal",
    source: ["Compilar desde el código", "Para quien contribuye: API, worker y web en tu equipo."],
    text: ["Edición en texto", "Toda esta página en texto plano."],
    "download-macos": ["Descargar para macOS", "Descargar"],
    "download-windows": ["Descargar para Windows", "Descargar"],
    "download-android": ["Descargar para Android", "Descargar"],
    demo: ["Ver la demo de 22 segundos · App real, cuenta de Telegram simulada", "Ver la demo de 22 segundos"],
    site: ["bentocloud.app", "bentocloud.app"],
    guides: ["Guías de uso", "Guías de uso"],
    contributing: ["Guía para contribuir", "Contribuir"],
    issues: ["Primeros issues", "Issues"],
    security: ["Política de seguridad", "Seguridad"],
    docs: ["Docs de desarrollo", "Docs"],
  },
};

const NAV = ["brand", "install", "how", "privacy", "agents", "lang"];
/** key -> [icon, chip] */
const DRAWERS: Record<string, [string, string]> = {
  linux: ["monitor", "curl | sh"],
  macos: ["laptop", "curl | sh"],
  windows: ["layout-grid", "irm | iex"],
  android: ["smartphone", ".apk"],
  terminal: ["square-terminal", "bento"],
  source: ["code", "make up"],
  text: ["file-text", "README"],
};
type KeyWidth = "full" | "half" | "quarter";
/** key -> [icon, primary, width] */
const KEYS: Record<string, [string, boolean, KeyWidth]> = {
  demo: ["play", true, "full"],
  "download-macos": ["download", true, "half"],
  "download-windows": ["download", true, "half"],
  "download-android": ["download", true, "half"],
  site: ["globe", true, "half"],
  guides: ["book-open", false, "half"],
  contributing: ["git-pull-request", false, "quarter"],
  issues: ["sparkles", false, "quarter"],
  security: ["shield", false, "quarter"],
  docs: ["book-open", false, "quarter"],
};

const PICKS = ["linux", "macos", "windows", "android", "terminal"]; // platform buttons above the drawers, same icons

type Size = [number, number];
const NAV_SIZE: [Size, Size] = [
  [139.667, 48],
  [54, 40],
]; // [desktop, mobile]: one sixth of the column
const DRAWER_SIZE: [Size, Size] = [
  [787.72, 56],
  [304.56, 60],
]; // 94% of the column, next to the native disclosure triangle
const KEY_SIZE: Record<KeyWidth, [Size, Size]> = {
  full: [
    [838, 52],
    [324, 48],
  ],
  half: [
    [419, 52],
    [162, 48],
  ],
  quarter: [
    [209.5, 52],
    [81, 48],
  ],
};
const PICK_SIZE: [Size, Size] = [
  [167.6, 56],
  [64.8, 60],
]; // one fifth of the column

const size = (table: [Size, Size], mobile: boolean): Size => table[mobile ? 1 : 0];

/** A filled shape whose 1 px border, when it has one, stays inside its box. */
function plate(
  s: Scene,
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
  fill: string,
  stroke: string | null = null,
): string {
  if (stroke) return s.rect(x + 0.5, y + 0.5, w - 1, h - 1, r - 0.5, fill, stroke);
  return s.rect(x, y, w, h, r, fill);
}

function labelW(s: Scene, label: string, size: number, weight: number, icon = 0, gap = 7): number {
  return s.width(label, size, weight) + (icon ? icon + gap : 0);
}

/** An optional icon and one line of text, centered together on (cx, cy). */
function label(
  s: Scene,
  cx: number,
  cy: number,
  value: string,
  size: number,
  weight: number,
  fill: string,
  icon: string | null = null,
  iconSize = 16,
  gap = 7,
): string {
  let x = cx - labelW(s, value, size, weight, icon ? iconSize : 0, gap) / 2;
  const parts: string[] = [];
  if (icon) {
    parts.push(s.icon(icon, x, cy - iconSize / 2, iconSize, fill, { sw: 1.7 }));
    x += iconSize + gap;
  }
  parts.push(s.text(x, cy + size * 0.355, value, size, weight, fill));
  return parts.join("");
}

function nav(key: string): SceneBuilder {
  return (ctx: Ctx) => {
    const [desktop, mobile, title] = T[ctx.lang][key] as string[] as [string, string, string];
    const m = ctx.mobile;
    const [w, h] = size(NAV_SIZE, m);
    const s = new Scene(ctx, h, { w, title });
    const c = s.c;
    const inset = m ? 2 : 3;
    const cx = w / 2;
    const cy = h / 2;
    const fill = key === "lang" ? c.lacquer_hi : c.lacquer;
    s.add(plate(s, inset, 4, w - inset * 2, h - 8, (h - 8) / 2, fill as string, c.lacquer_line));
    if (key === "brand") {
      const mark = m ? 20 : 21;
      const wordW = m ? 0 : 7 + s.width(desktop, 15, 600, { spacing: -0.03 });
      const x = cx - (mark + wordW) / 2;
      s.add(s.logo(x, cy - mark / 2, mark, { box: c.lacquer_fg, cell: c.lacquer }));
      if (!m) s.add(s.text(x + mark + 7, cy + 5.4, desktop, 15, 600, c.lacquer_fg, { spacing: -0.03 }));
    } else if (m) {
      s.add(label(s, cx, cy, mobile, 11, 500, c.lacquer_fg as string));
    } else {
      const icon = key === "lang" ? "globe" : null;
      s.add(label(s, cx, cy, desktop, 13, 500, c.lacquer_fg as string, icon, 14, 6));
    }
    return s;
  };
}

function drawer(key: string): SceneBuilder {
  return (ctx: Ctx) => {
    const [name, desc] = T[ctx.lang][key] as [string, string];
    const [icon, chipLabel] = DRAWERS[key] as [string, string];
    const m = ctx.mobile;
    const [w, h] = size(DRAWER_SIZE, m);
    const s = new Scene(ctx, h, { w, title: `${name}. ${desc}` });
    const c = s.c;
    const edge = m ? 12 : 16;
    const boxX = m ? 10 : 12;
    const textX = boxX + 32 + (m ? 10 : 14);
    s.add(
      plate(s, 0, 0, w, h, 14, c.lacquer as string, c.lacquer_line),
      s.rect(boxX, (h - 32) / 2, 32, 32, 9, c.lacquer_hi),
      s.icon(icon, boxX + 7, (h - 32) / 2 + 7, 18, c.lacquer_fg, { sw: 1.6 }),
    );
    const [chipSize, chipPad] = m ? [11, 9] : [11.5, 11];
    const chipW = s.width(chipLabel, chipSize, 500, "mono") + chipPad * 2;
    const chipX = w - edge - chipW;
    s.add(
      s.rect(chipX, (h - 24) / 2, chipW, 24, 12, c.lacquer_hi),
      s.text(chipX + chipPad, h / 2 + chipSize * 0.35, chipLabel, chipSize, 500, c.lacquer_fg, { font: "mono" }),
    );
    const room = chipX - (m ? 8 : 16) - textX;
    if (m) {
      const nameSize = [14, 13.5, 13].find((candidate) => s.width(name, candidate, 600) <= room) ?? 13;
      s.add(
        s.text(textX, 26, s.fit(name, nameSize, room, 600), nameSize, 600, c.lacquer_fg),
        s.text(textX, 43.5, s.fit(desc, 11.5, room), 11.5, 400, c.lacquer_muted),
      );
    } else {
      const nameW = s.width(name, 15, 600);
      s.add(
        s.text(textX, 33.5, name, 15, 600, c.lacquer_fg),
        s.text(textX + nameW + 12, 33.5, s.fit(desc, 12.5, room - nameW - 12), 12.5, 400, c.lacquer_muted),
      );
    }
    return s;
  };
}

function key(name: string): SceneBuilder {
  return (ctx: Ctx) => {
    const [desktop, mobile] = T[ctx.lang][name] as [string, string];
    const [icon, primary, width] = KEYS[name] as [string, boolean, KeyWidth];
    const m = ctx.mobile;
    const [w, h] = size(KEY_SIZE[width], m);
    const s = new Scene(ctx, h, { w, title: desktop });
    const c = s.c;
    const fg = (primary ? c.key_fg : c.lacquer_fg) as string;
    const weight = primary ? 600 : 500;
    s.add(plate(s, 3, 4, w - 6, h - 8, 12, (primary ? c.key : c.lacquer) as string, primary ? null : c.lacquer_line));
    let options: [string, number, boolean][];
    if (m && width === "quarter") options = [[mobile, 11, false]];
    else if (m) {
      options = [
        [mobile, 12.5, true],
        [mobile, 12, true],
        [mobile, 12, false],
      ];
    } else if (primary) {
      options = [
        [desktop, 14, true],
        [desktop, 13, true],
      ];
    } else {
      options = [
        [desktop, 13.5, true],
        [desktop, 12.5, true],
        [desktop, 12.5, false],
      ];
    }
    const room = w - 6 - (m ? 12 : 24);
    const [value, textSize, withIcon] =
      options.find((o) => labelW(s, o[0], o[1], weight, o[2] ? 16 : 0, 8) <= room) ??
      (options[options.length - 1] as [string, number, boolean]);
    s.add(label(s, w / 2, h / 2, value, textSize, weight, fg, withIcon ? icon : null, 16, 8));
    return s;
  };
}

/** A platform button: a link that opens that platform's drawer. Icon beside the name, or above it on a phone. */
function pick(name: string): SceneBuilder {
  return (ctx: Ctx) => {
    const t = T[ctx.lang];
    const value = name === "terminal" ? (t["pick-terminal"] as string) : ((t[name] as string[])[0] as string);
    const icon = (DRAWERS[name] as [string, string])[0];
    const m = ctx.mobile;
    const [w, h] = size(PICK_SIZE, m);
    const s = new Scene(ctx, h, { w, title: value });
    const c = s.c;
    const inset = m ? 2 : 3;
    s.add(plate(s, inset, 4, w - inset * 2, h - 8, m ? 12 : 14, c.lacquer as string, c.lacquer_line));
    if (m) {
      s.add(
        s.icon(icon, (w - 18) / 2, 12, 18, c.lacquer_fg, { sw: 1.6 }),
        s.text(w / 2, 45, s.fit(value, 11, w - inset * 2 - 6, 500), 11, 500, c.lacquer_fg, { anchor: "middle" }),
      );
    } else {
      s.add(label(s, w / 2, h / 2, value, 14, 500, c.lacquer_fg as string, icon, 17, 8));
    }
    return s;
  };
}

export const SCENES: Record<string, SceneBuilder> = {
  ...Object.fromEntries(NAV.map((name) => [`nav-${name}`, nav(name)])),
  ...Object.fromEntries(Object.keys(DRAWERS).map((name) => [`drawer-${name}`, drawer(name)])),
  ...Object.fromEntries(Object.keys(KEYS).map((name) => [`key-${name}`, key(name)])),
  ...Object.fromEntries(PICKS.map((name) => [`pick-${name}`, pick(name)])),
};
