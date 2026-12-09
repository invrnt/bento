/**
 * Install panels for the desktop platforms: what installing looks like, next to three steps.
 *
 * Each panel sits inside a platform drawer, right above the copyable command: a terminal running the Linux
 * installer, a macOS disk image where Bento is dragged to Applications, and the Windows setup window.
 */

import { pyFixed, pySum } from "../../lib/pyformat";
import { type Ctx, GAP, type Key, type Lang, len, PAD, Scene, type SceneBuilder } from "../kit";

export const THEMED = true;

const CYCLE = 16.0;
const VERSION = "0.1.0";
const ROW_H = 232; // desktop row height, shared by every panel
const MOBILE_ART_H = 200;
const STEP_GAP = 14;
const STEP_LH = 19;
const DOT = 22;

type Copy = Record<string, string>;

const T_LINUX: Record<Lang, Copy> = {
  en: {
    title: "Install Bento on Linux: paste one line in a terminal.",
    desc:
      "A terminal runs the Bento installer: it downloads Bento Desktop, installs it in your home folder " +
      "without sudo and reports that it installed cleanly. Then open Bento from your app menu and connect your " +
      "Telegram with a QR code, or use Bento only on this computer.",
    s1: "Paste the line in a terminal. Nothing runs with sudo.",
    s2: "Open Bento from your app menu.",
    s3: "Connect your Telegram with a QR code, or use Bento only on this computer.",
  },
  es: {
    title: "Instala Bento en Linux: pega una línea en una terminal.",
    desc:
      "Una terminal ejecuta el instalador de Bento: descarga Bento Desktop, lo instala en tu carpeta " +
      "personal sin sudo y avisa de que se instaló sin problemas. Después abre Bento desde tu menú de aplicaciones " +
      "y conecta tu Telegram con un código QR, o usa Bento solo en este equipo.",
    s1: "Pega la línea en una terminal. Nada se ejecuta con sudo.",
    s2: "Abre Bento desde tu menú de aplicaciones.",
    s3: "Conecta tu Telegram con un código QR, o usa Bento solo en este equipo.",
  },
};

const T_MACOS: Record<Lang, Copy> = {
  en: {
    title: "Install Bento on macOS: drag it to Applications.",
    desc:
      "A disk image window shows the Bento icon being dragged into the Applications folder. Download the " +
      ".dmg for your chip, Apple silicon or Intel, drag Bento to Applications, allow it once because it is not " +
      "notarized yet, open it and connect your Telegram with a QR code.",
    apps: "Applications",
    s1: "Download the .dmg for your chip: Apple silicon or Intel.",
    s2: "Drag Bento to Applications. It is not notarized yet: allow it once, as shown below.",
    s3: "Connect your Telegram with a QR code.",
  },
  es: {
    title: "Instala Bento en macOS: arrástralo a Aplicaciones.",
    desc:
      "Una ventana de imagen de disco muestra el icono de Bento arrastrándose a la carpeta Aplicaciones. " +
      "Descarga el .dmg de tu procesador, Apple silicon o Intel, arrastra Bento a Aplicaciones, permítelo una vez " +
      "porque aún no está notarizado, ábrelo y conecta tu Telegram con un código QR.",
    apps: "Aplicaciones",
    s1: "Descarga el .dmg de tu procesador: Apple silicon o Intel.",
    s2: "Arrastra Bento a Aplicaciones. Aún no está notarizado: permítelo una vez, como se explica abajo.",
    s3: "Conecta tu Telegram con un código QR.",
  },
};

const T_WINDOWS: Record<Lang, Copy> = {
  en: {
    title: "Install Bento on Windows: run the installer.",
    desc:
      "The Bento setup window fills a progress bar and ends with Bento in your Start menu. Download " +
      "Bento-<version>-Setup.exe and run it; if SmartScreen warns you, choose More info, then Run anyway. It " +
      "installs for your user and adds Bento to Start and to “Send to”. Then connect your Telegram with a QR code.",
    window: "Bento Setup",
    installing: "Installing Bento…",
    done: "Bento is in your Start menu",
    s1: "Download and run Bento-<version>-Setup.exe. It installs for your user.",
    s2: "If SmartScreen warns you, click More info, then Run anyway.",
    s3: "Connect your Telegram with a QR code.",
  },
  es: {
    title: "Instala Bento en Windows: ejecuta el instalador.",
    desc:
      "La ventana del instalador de Bento llena una barra de progreso y termina con Bento en tu menú " +
      "Inicio. Descarga Bento-<versión>-Setup.exe y ejecútalo; si SmartScreen te avisa, elige Más información y " +
      "luego Ejecutar de todas formas. Se instala para tu usuario y añade Bento a Inicio y a «Enviar a». Después " +
      "conecta tu Telegram con un código QR.",
    window: "Instalador de Bento",
    installing: "Instalando Bento…",
    done: "Bento está en tu menú Inicio",
    s1: "Descarga y ejecuta Bento-<versión>-Setup.exe. Se instala para tu usuario.",
    s2: "Si SmartScreen avisa, pulsa Más información y Ejecutar de todas formas.",
    s3: "Conecta tu Telegram con un código QR.",
  },
};

/** The installer's own words (scripts/install/install-desktop.sh), with its default paths. */
const COMMANDS = [
  "curl -fsSL https://raw.githubusercontent.com/…/install-desktop.sh | sh",
  "curl -fsSL https://…/install-desktop.sh | sh",
  "curl -fsSL …/install-desktop.sh | sh",
];
type Kind = "plain" | "ok" | "pair";
const OUTPUT: [Kind, string, string][] = [
  ["plain", `Downloading Bento Desktop ${VERSION} (linux-x64)...`, ""],
  ["plain", `Installing Bento Desktop ${VERSION}...`, ""],
  ["ok", "Bento Desktop installed cleanly!", ""],
  ["pair", "App:", "~/.local/opt/bento/bento"],
  ["pair", "Command:", "~/.local/bin/bento-desktop"],
  ["pair", "Launcher:", "~/.local/share/applications/bento-desktop.desktop"],
];

type Box = [number, number, number, number];
type Art = (s: Scene, t: Copy, box: Box) => void;

// --- steps -----------------------------------------------------------------------------------

function stepLines(s: Scene, w: number, steps: string[]): string[][] {
  const m = s.ctx.mobile;
  const left = (m ? 16 : 20) + DOT + 12;
  return steps.map((step) => s.wrap(step, m ? 12.5 : 13.5, w - left - 20));
}

function stepsHeight(rows: string[][]): number {
  return pySum(rows.map((lines) => DOT + (lines.length - 1) * STEP_LH)) + STEP_GAP * (rows.length - 1);
}

/** Three numbered steps, centered as a block and always readable; a ring marks the one being played. */
function steps(s: Scene, box: Box, rows: string[][], times: number[]): void {
  const c = s.c;
  const m = s.ctx.mobile;
  const [x, y, , h] = box;
  const size = m ? 12.5 : 13.5;
  const edge = m ? 16 : 20;
  let rowY = y + (h - stepsHeight(rows)) / 2;
  rows.forEach((lines, i) => {
    const cx = x + edge + DOT / 2;
    const cy = rowY + DOT / 2;
    const parts = [
      s.circle(cx, cy, DOT / 2, c.accent_soft),
      s.text(cx, cy + 4.1, String(i + 1), 11.5, 600, c.accent_ink, "middle", "mono"),
    ];
    lines.forEach((line, j) => {
      parts.push(s.text(x + edge + DOT + 12, cy + size * 0.35 + j * STEP_LH, line, size, 400, c.ink));
    });
    const ring = s.circle(cx, cy, DOT / 2 + 2.5, null, c.accent, 1.5);
    const at = times[i] as number;
    s.add(s.g(...parts), s.g(ring, { cls: s.show(at, at + 2.4, { dy: 0, dur: 0.3, still: false }) }));
    rowY += DOT + (lines.length - 1) * STEP_LH + STEP_GAP;
  });
}

/** Lay out one panel: the illustration and the steps, side by side on desktop and stacked on a phone. */
function panel(ctx: Ctx, table: Record<Lang, Copy>, times: number[], art: Art, artH: (s: Scene) => number): Scene {
  const t = ctx.pick(table);
  const s = new Scene(ctx, 0, { title: t.title as string, desc: t.desc, cycle: CYCLE });
  const stepTexts = [t.s1, t.s2, t.s3] as string[];
  let rows: string[][];
  let left: Box;
  let right: Box;
  if (ctx.mobile) {
    rows = stepLines(s, s.w, stepTexts);
    left = [0, PAD, s.w, Math.max(MOBILE_ART_H, artH(s))];
    right = [0, PAD + left[3] + GAP, s.w, stepsHeight(rows) + 36];
    s.h = right[1] + right[3] + PAD;
  } else {
    const leftW = 500;
    const rightW = s.w - leftW - GAP;
    rows = stepLines(s, rightW, stepTexts);
    const rowH = Math.max(ROW_H, artH(s), stepsHeight(rows) + 48);
    left = [0, PAD, leftW, rowH];
    right = [leftW + GAP, PAD, rightW, rowH];
    s.h = PAD + rowH + PAD;
  }
  s.add(s.comp(...left), s.comp(...right));
  const inset = ctx.mobile ? 12 : 14;
  art(s, t, [left[0] + inset, left[1] + inset, left[2] - inset * 2, left[3] - inset * 2]);
  steps(s, right, rows, times);
  return s;
}

// --- Linux: the installer in a terminal --------------------------------------------------------

/** (output size, first baseline offset, line height, gap before the result, space under the last line). */
function termMetrics(s: Scene): [number, number, number, number, number] {
  return s.ctx.mobile ? [11, 55, 17, 6, 15] : [11.5, 57, 20, 8, 18];
}

/** Installer output that fits `room`: long lines wrap like in a terminal, paths that cannot fit are left out. */
function termRows(s: Scene, room: number): [Kind, string[], string][] {
  const size = termMetrics(s)[0];
  const ch = s.width("0", size, 400, "mono");
  const rows: [Kind, string[], string][] = [];
  for (const [kind, value, path] of OUTPUT) {
    if (kind === "pair") {
      if (12 * ch + s.width(path, size, 400, "mono") <= room) rows.push([kind, [value], path]);
    } else {
      rows.push([kind, s.wrap(value, size, room - (kind === "ok" ? 2 * ch : 0), 400, "mono"), ""]);
    }
  }
  return rows;
}

function linuxHeight(s: Scene): number {
  const inset = s.ctx.mobile ? 12 : 14;
  const room = (s.ctx.mobile ? s.w : 500) - inset * 2 - 32;
  const [, first, lh, gap, under] = termMetrics(s);
  const count = termRows(s, room).reduce((total, [, lines]) => total + lines.length, 0);
  return first + count * lh + gap + under + inset * 2;
}

function linuxArt(s: Scene, _t: Copy, box: Box): void {
  const c = s.c;
  const m = s.ctx.mobile;
  const [x, y, w, h] = box;
  const [size, first, lh, gap] = termMetrics(s);
  const cmdSize = m ? 11 : 12;
  const x0 = x + 16;
  const room = w - 32;
  const promptW = 2 * s.width("0", cmdSize, 400, "mono");
  const command =
    COMMANDS.find((cmd) => s.width(cmd, cmdSize, 400, "mono") <= room - promptW) ?? (COMMANDS.at(-1) as string);
  const base = y + first;
  const [typed, end] = s.typed(x0 + promptW, base, command, 0.7, { cps: len(command) / 1.7, size: cmdSize });
  s.add(s.terminal(x, y, w, h, "bash"), s.text(x0, base, "$", cmdSize, 400, c.term_accent, { font: "mono" }), typed);

  const ch = s.width("0", size, 400, "mono");
  const at: Record<Kind, number> = { plain: end + 0.6, ok: end + 3.2, pair: end + 3.5 };
  let lineY = base;
  for (const [kind, lines, path] of termRows(s, room)) {
    if (kind === "ok") lineY += gap;
    const parts: string[] = [];
    for (const line of lines) {
      lineY += lh;
      if (kind === "ok") {
        parts.push(s.check(x0 + 5, lineY - size * 0.34, 12, c.term_ok, 1.7));
        parts.push(s.text(x0 + 2 * ch, lineY, line, size, 400, c.term_ok, { font: "mono" }));
      } else if (kind === "pair") {
        parts.push(s.text(x0 + 2 * ch, lineY, line, size, 400, c.term_muted, { font: "mono" }));
        parts.push(s.text(x0 + 12 * ch, lineY, path, size, 400, c.term_muted, { font: "mono" }));
      } else {
        parts.push(s.text(x0, lineY, line, size, 400, c.term_muted, { font: "mono" }));
      }
    }
    s.add(s.g(...parts, { cls: s.show(at[kind], { dy: 3, dur: 0.3 }) }));
    at[kind] += kind === "plain" ? 1.3 : 0.2;
  }
}

const linux: SceneBuilder = (ctx) => panel(ctx, T_LINUX, [0.4, 7.2, 8.8], linuxArt, linuxHeight);

// --- windows shared by macOS and Windows ----------------------------------------------------------

const BAR_H = 34;

function window(s: Scene, box: Box): string {
  const [x, y, w, h] = box;
  return s.card(x, y, w, h) + s.line(x + 1, y + BAR_H, x + w - 1, y + BAR_H, s.c.line);
}

const fixedHeight = (_s: Scene) => 0;

// --- macOS: drag Bento to Applications -----------------------------------------------------------

function macosArt(s: Scene, t: Copy, box: Box): void {
  const c = s.c;
  const m = s.ctx.mobile;
  const [x, y, w, h] = box;
  s.add(window(s, box));
  for (let i = 0; i < 3; i++) s.add(s.circle(x + 18 + i * 14, y + 17, 4, c.line_strong));
  s.add(s.text(x + w / 2, y + 21, "Bento", 12, 500, c.muted, "middle"));

  const size = m ? 48 : 56;
  const spread = w * (m ? 0.25 : 0.22);
  const appX = x + w / 2 - spread;
  const folderX = x + w / 2 + spread;
  const top = y + BAR_H + (h - BAR_H - size - 24) / 2;
  const mid = top + size / 2;
  const labelY = top + size + 21;

  const glyph = size * 0.5;
  s.add(
    s.arrow(appX + size / 2 + 16, mid, folderX - size / 2 - 16, mid, c.faint, 1.6, 5.5),
    s.rect(folderX - size / 2, top, size, size, size * 0.25, c.folder_soft),
    s.icon("folder", folderX - glyph / 2, mid - glyph / 2, glyph, c.folder, 1.7),
    s.text(folderX, labelY, t.apps, 12, 400, c.ink, "middle"),
  );

  const travel = folderX - appX;
  const home = { opacity: 1, transform: "translate(0,0) scale(1)" };
  const landed = { opacity: 0, transform: `translate(${pyFixed(travel, 1)}px,0) scale(.84)` };
  const drag = s.track(
    [
      [0, home],
      [3.3, home, "cubic-bezier(.5,0,.2,1)"],
      [4.6, { opacity: 1, transform: `translate(${pyFixed(travel, 1)}px,0) scale(1)` }, "ease-in"],
      [5.0, landed],
      [13.0, landed, "steps(1,end)"],
      [13.1, { opacity: 0, transform: "translate(0,0) scale(1)" }, "ease-out"],
      [13.7, home],
      [CYCLE, home],
    ],
    { origin: "center" },
  );
  // The name stays behind and dims while the icon travels, so it never crosses the folder's label.
  const name = s.track([
    [0, { opacity: 1 }],
    [3.3, { opacity: 1 }],
    [3.8, { opacity: 0 }],
    [13.1, { opacity: 0 }],
    [13.7, { opacity: 1 }],
    [CYCLE, { opacity: 1 }],
  ]);
  s.add(
    s.g(s.text(appX, labelY, "Bento", 12, 400, c.ink, "middle"), { cls: name }),
    s.g(s.logo(appX - size / 2, top, size), { cls: drag }),
  );

  const small = { opacity: 0, transform: "scale(.4)" };
  const big = { opacity: 1, transform: "scale(1)" };
  const pop = s.track(
    [
      [0, small],
      [4.9, small],
      [5.2, { opacity: 1, transform: "scale(1.18)" }],
      [5.45, big],
      [12.5, big, "ease-in"],
      [12.9, { opacity: 0, transform: "scale(1)" }],
      [CYCLE, small],
    ],
    { base: { opacity: 0 }, origin: "center" },
  );
  const badgeX = folderX + size / 2 - 3;
  const badgeY = top + 3;
  s.add(
    s.g(s.circle(badgeX, badgeY, 10, c.success_soft, c.card, 2), s.check(badgeX, badgeY, 11, c.success_ink, 1.7), {
      cls: pop,
    }),
  );
}

const macos: SceneBuilder = (ctx) => panel(ctx, T_MACOS, [0.4, 2.7, 6.6], macosArt, fixedHeight);

// --- Windows: the setup window ---------------------------------------------------------------------

function windowsArt(s: Scene, t: Copy, box: Box): void {
  const c = s.c;
  const m = s.ctx.mobile;
  const [x, y, w, h] = box;
  s.add(
    window(s, box),
    s.text(x + 16, y + 21, t.window, 12, 500, c.muted),
    s.icon("x", x + w - 16 - 12, y + 11, 12, c.faint, 1.5),
  );

  const pad = m ? 20 : 32;
  const mark = 40;
  const top = y + BAR_H + (h - BAR_H - (mark + 20 + 8 + 30)) / 2;
  const trackY = top + mark + 20;
  const trackW = w - pad * 2;
  s.add(
    s.logo(x + pad, top, mark, { ume: false, cell: c.card }),
    s.text(x + pad + mark + 14, top + mark / 2 + 4.8, t.installing, 13.5, 600),
    s.rect(x + pad, trackY, trackW, 8, 4, c.well),
  );

  const fill = (amount: number, opacity = 1) => ({ transform: `scaleX(${amount})`, opacity });
  const keys: Key[] = [
    [0, fill(0)],
    [3.0, fill(0), "ease-in-out"],
    [4.3, fill(0.42), "ease-in-out"],
    [5.3, fill(0.58), "ease-in-out"],
    [7.0, fill(1)],
    [CYCLE - 0.7, fill(1), "ease-in"],
    [CYCLE - 0.3, fill(1, 0)],
    [CYCLE, fill(0, 0)],
  ];
  const grow = s.track(keys, { origin: "left center" });
  const clip = s.clip(x + pad, trackY, trackW, 8, 4);
  const bar = s.g(s.rect(x + pad, trackY, trackW, 8, 0, c.accent), { cls: grow });
  s.add(s.g(bar, { extra: `clip-path="url(#${clip})"` }));

  const doneY = trackY + 8 + 25;
  s.add(
    s.g(
      s.check(x + pad + 6, doneY - 4.3, 13, c.success, 1.8),
      s.text(x + pad + 19, doneY, t.done, 12.5, 500, c.success_ink),
      { cls: s.show(7.3, { dy: 4, dur: 0.4 }) },
    ),
  );
}

const windows: SceneBuilder = (ctx) => panel(ctx, T_WINDOWS, [0.4, 2.6, 8.8], windowsArt, fixedHeight);

export const SCENES: Record<string, SceneBuilder> = {
  "panel-linux": linux,
  "panel-macos": macos,
  "panel-windows": windows,
};
