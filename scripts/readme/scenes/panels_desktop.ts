/**
 * Install panels for the desktop platforms: what installing looks like, next to three steps.
 *
 * Each panel sits inside a platform drawer, right above the copyable command: a terminal running the one-line
 * installer of that platform (bash on Linux, zsh on macOS, PowerShell on Windows), with the installer's own words.
 */

import { pySum } from "../../lib/pyformat";
import { type Ctx, GAP, type Lang, len, PAD, Scene, type SceneBuilder } from "../kit";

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
    title: "Install Bento on macOS: paste one line in Terminal.",
    desc:
      "Terminal runs the Bento installer: it checks the release signature and the download's SHA-256 and puts " +
      "Bento in your Applications folder without asking for your password. Then open Bento and connect your " +
      "Telegram with a QR code.",
    s1: "Paste the line in Terminal. No administrator password.",
    s2: "It checks the download and puts Bento in your Applications.",
    s3: "Open Bento and connect your Telegram with a QR code.",
  },
  es: {
    title: "Instala Bento en macOS: pega una línea en Terminal.",
    desc:
      "Terminal ejecuta el instalador de Bento: comprueba la firma de la versión y el SHA-256 de la descarga y " +
      "pone Bento en tu carpeta Aplicaciones sin pedirte la contraseña. Después abre Bento y conecta tu Telegram " +
      "con un código QR.",
    s1: "Pega la línea en Terminal. Sin contraseña de administrador.",
    s2: "Comprueba la descarga y pone Bento en tus Aplicaciones.",
    s3: "Abre Bento y conecta tu Telegram con un código QR.",
  },
};

const T_WINDOWS: Record<Lang, Copy> = {
  en: {
    title: "Install Bento on Windows: paste one line in PowerShell.",
    desc:
      "PowerShell runs the Bento installer: it checks the release signature and the installer's SHA-256, then " +
      "installs Bento for your user without administrator rights and opens it. Then connect your Telegram with a " +
      "QR code.",
    s1: "Paste the line in PowerShell. No administrator rights.",
    s2: "It checks the installer, then installs Bento for your user.",
    s3: "Connect your Telegram with a QR code.",
  },
  es: {
    title: "Instala Bento en Windows: pega una línea en PowerShell.",
    desc:
      "PowerShell ejecuta el instalador de Bento: comprueba la firma de la versión y el SHA-256 del instalador, " +
      "instala Bento para tu usuario sin permisos de administrador y lo abre. Después conecta tu Telegram con un " +
      "código QR.",
    s1: "Pega la línea en PowerShell. Sin permisos de administrador.",
    s2: "Comprueba el instalador e instala Bento para tu usuario.",
    s3: "Conecta tu Telegram con un código QR.",
  },
};

type Kind = "plain" | "ok" | "pair";

/** A terminal running one installer: its title, prompt, the command (longest that fits first) and its output. */
interface Term {
  shell: string;
  prompt: string;
  commands: string[];
  output: [Kind, string, string][];
}

/** The installers' own words (scripts/install/install-desktop.{sh,ps1}), with their default paths. */
const SH_COMMANDS = ["curl -fsSL https://bentocloud.app/install.sh | sh", "curl -fsSL …/install.sh | sh"];
const LINUX_TERM: Term = {
  shell: "bash",
  prompt: "$",
  commands: SH_COMMANDS,
  output: [
    ["plain", `Downloading Bento Desktop ${VERSION} (linux-x64)...`, ""],
    ["plain", `Installing Bento Desktop ${VERSION}...`, ""],
    ["ok", "Bento Desktop installed cleanly!", ""],
    ["pair", "App:", "~/.local/opt/bento/bento"],
    ["pair", "Command:", "~/.local/bin/bento-desktop"],
    ["pair", "Launcher:", "~/.local/share/applications/bento-desktop.desktop"],
  ],
};
const MACOS_TERM: Term = {
  shell: "zsh",
  prompt: "%",
  commands: SH_COMMANDS,
  output: [
    ["plain", `Downloading Bento Desktop ${VERSION} (darwin-arm64)...`, ""],
    ["plain", `Installing Bento Desktop ${VERSION}...`, ""],
    ["ok", "Bento Desktop installed cleanly!", ""],
    ["pair", "App:", "~/Applications/Bento.app"],
  ],
};
const WINDOWS_TERM: Term = {
  shell: "PowerShell",
  prompt: "PS>",
  commands: ["irm https://bentocloud.app/install.ps1 | iex", "irm …/install.ps1 | iex"],
  output: [
    ["plain", "Release signature OK (Bento release key).", ""],
    ["plain", `Downloading Bento ${VERSION} for Windows...`, ""],
    ["plain", `Installing Bento ${VERSION} for your user...`, ""],
    ["ok", `Bento ${VERSION} is installed and opening.`, ""],
  ],
};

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

// --- the installer in a terminal ---------------------------------------------------------------

/** (output size, first baseline offset, line height, gap before the result, space under the last line). */
function termMetrics(s: Scene): [number, number, number, number, number] {
  return s.ctx.mobile ? [11, 55, 17, 6, 15] : [11.5, 57, 20, 8, 18];
}

/** Installer output that fits `room`: long lines wrap like in a terminal, paths that cannot fit are left out. */
function termRows(s: Scene, term: Term, room: number): [Kind, string[], string][] {
  const size = termMetrics(s)[0];
  const ch = s.width("0", size, 400, "mono");
  const rows: [Kind, string[], string][] = [];
  for (const [kind, value, path] of term.output) {
    if (kind === "pair") {
      if (12 * ch + s.width(path, size, 400, "mono") <= room) rows.push([kind, [value], path]);
    } else {
      rows.push([kind, s.wrap(value, size, room - (kind === "ok" ? 2 * ch : 0), 400, "mono"), ""]);
    }
  }
  return rows;
}

const termHeight =
  (term: Term) =>
  (s: Scene): number => {
    const inset = s.ctx.mobile ? 12 : 14;
    const room = (s.ctx.mobile ? s.w : 500) - inset * 2 - 32;
    const [, first, lh, gap, under] = termMetrics(s);
    const count = termRows(s, term, room).reduce((total, [, lines]) => total + lines.length, 0);
    return first + count * lh + gap + under + inset * 2;
  };

const termArt = (term: Term) => (s: Scene, _t: Copy, box: Box) => drawTerm(s, term, box);

function drawTerm(s: Scene, term: Term, box: Box): void {
  const c = s.c;
  const m = s.ctx.mobile;
  const [x, y, w, h] = box;
  const [size, first, lh, gap] = termMetrics(s);
  const cmdSize = m ? 11 : 12;
  const x0 = x + 16;
  const room = w - 32;
  const promptW = (len(term.prompt) + 1) * s.width("0", cmdSize, 400, "mono");
  const command =
    term.commands.find((cmd) => s.width(cmd, cmdSize, 400, "mono") <= room - promptW) ??
    (term.commands.at(-1) as string);
  const base = y + first;
  const [typed, end] = s.typed(x0 + promptW, base, command, 0.7, { cps: len(command) / 1.7, size: cmdSize });
  s.add(
    s.terminal(x, y, w, h, term.shell),
    s.text(x0, base, term.prompt, cmdSize, 400, c.term_accent, { font: "mono" }),
    typed,
  );

  const ch = s.width("0", size, 400, "mono");
  const at: Record<Kind, number> = { plain: end + 0.6, ok: end + 3.2, pair: end + 3.5 };
  let lineY = base;
  for (const [kind, lines, path] of termRows(s, term, room)) {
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

const linux: SceneBuilder = (ctx) => panel(ctx, T_LINUX, [0.4, 7.2, 8.8], termArt(LINUX_TERM), termHeight(LINUX_TERM));
const macos: SceneBuilder = (ctx) => panel(ctx, T_MACOS, [0.4, 6.0, 8.8], termArt(MACOS_TERM), termHeight(MACOS_TERM));
const windows: SceneBuilder = (ctx) =>
  panel(ctx, T_WINDOWS, [0.4, 6.0, 8.8], termArt(WINDOWS_TERM), termHeight(WINDOWS_TERM));

export const SCENES: Record<string, SceneBuilder> = {
  "panel-linux": linux,
  "panel-macos": macos,
  "panel-windows": windows,
};
