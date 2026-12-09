/**
 * Install panels for Android and the terminal, shown inside their platform drawers.
 *
 * Each panel is one row of two compartments: an illustration of the install experience and three steps.
 * Android: the "Add device" QR on the computer, the phone scans it and starts backing up. Terminal: the
 * one-line installer, `bento setup` and its QR, and the cloud connected.
 */

import { pySum } from "../../lib/pyformat";
import { type Ctx, GAP, type Key, type Lang, len, n, PAD, pyMod, Scene, type SceneBuilder } from "../kit";

export const THEMED = true;

type Copy = Record<string, string>;

const T: Record<Lang, Copy> = {
  en: {
    android_title: "Bento on Android: install the APK, scan the QR, back up your photos.",
    android_desc:
      "A computer window shows the Add device dialog with a QR code. A phone scans it with its " +
      "camera and then shows the photo grid backing up until it is done. Three steps: install the signed APK, " +
      "scan the QR from Settings, Devices, Add device, and your photos and videos back up encrypted.",
    a1: "Install the signed APK: arm64-v8a is the recommended one. Android 10 or later.",
    a2: "On your computer open Settings › Devices › Add device and scan the QR with your phone’s camera.",
    a3: "Your photos and videos back up encrypted, and you can free up space once they are safe.",
    add: "Add device",
    hint: "Scan it with your phone.",
    photos: "Photos",
    backing: "Backing up",
    backed: "Backed up",
    term_title: "Bento in the terminal: paste one line, run bento setup, scan the QR.",
    term_desc:
      "A terminal runs the one-line installer, which reports Bento CLI installed. Then bento setup " +
      "draws a QR code to scan in Telegram, Settings, Devices, and ends with: Connected. Your cloud is ready. " +
      "Three steps: paste one line, run bento setup or bento join, and let your assistant read bento guide.",
    t1: "Paste one line: Linux, macOS, or PowerShell on Windows. No Python needed, no admin password.",
    t2: "Run bento setup to connect your Telegram, or bento join with a code from another device.",
    t3: "Ask your assistant to read bento guide first, then let it file things for you.",
    scan: "Scan in Telegram › Settings › Devices",
    ready: "Connected. Your cloud is ready.",
  },
  es: {
    android_title: "Bento en Android: instala el APK, escanea el QR y respalda tus fotos.",
    android_desc:
      "Una ventana del computador muestra el diálogo Añadir dispositivo con un código QR. Un " +
      "teléfono lo escanea con la cámara y luego muestra la cuadrícula de fotos respaldándose hasta terminar. " +
      "Tres pasos: instala el APK firmado, escanea el QR desde Ajustes, Dispositivos, Añadir dispositivo, y tus " +
      "fotos y videos se respaldan cifrados.",
    a1: "Instala el APK firmado: arm64-v8a es el recomendado. Android 10 o posterior.",
    a2:
      "En tu computador abre Ajustes › Dispositivos › Añadir dispositivo y escanea el QR con la cámara " +
      "del teléfono.",
    a3: "Tus fotos y videos se respaldan cifrados y puedes liberar espacio cuando ya están a salvo.",
    add: "Añadir dispositivo",
    hint: "Escanéalo con tu teléfono.",
    photos: "Fotos",
    backing: "Respaldando",
    backed: "Respaldadas",
    term_title: "Bento en la terminal: pega una línea, ejecuta bento setup y escanea el QR.",
    term_desc:
      "Una terminal ejecuta el instalador de una línea, que informa que Bento CLI quedó instalado. " +
      "Luego bento setup dibuja un código QR para escanear en Telegram, Ajustes, Dispositivos, y termina con: " +
      "Conectado. Tu nube está lista. Tres pasos: pega una línea, ejecuta bento setup o bento join, y deja que " +
      "tu asistente lea bento guide.",
    t1: "Pega una línea: Linux, macOS o PowerShell en Windows. Sin Python ni contraseña de administrador.",
    t2: "Ejecuta bento setup para conectar tu Telegram, o bento join con un código de otro equipo.",
    t3: "Pídele a tu asistente que lea primero bento guide y deja que ordene por ti.",
    scan: "Escanea en Telegram › Ajustes › Dispositivos",
    ready: "Conectado. Tu nube está lista.",
  },
};

const CYCLE = 16.0;
const ART_W = 500; // desktop: illustration compartment; the steps take the rest
const ROW_H = 232;
const PAIRING_CODE = "K7Q2-MXR9-T4WA"; // the sample code used across the user docs
const INSTALL_LONG = "curl -fsSL …/bento/main/scripts/install/install.sh | sh";
const INSTALL_SHORT = "curl -fsSL …/install.sh | sh";
const INSTALLED = "Bento CLI 0.1.0 installed: ~/.local/bin/bento"; // scripts/install/install.sh, with VERSION

// --- shared pieces -------------------------------------------------------------------------

/** A deterministic QR-like matrix: three finder squares, timing lines and pseudo-random data. */
function qr(size: number, seed: number): boolean[][] {
  let state = seed;
  const cells: boolean[][] = Array.from({ length: size }, () => new Array<boolean>(size).fill(false));
  for (let row = 0; row < size; row++) {
    for (let col = 0; col < size; col++) {
      // Only the low 31 bits survive the mask, so 32-bit wrapping multiplication gives the same state.
      state = (Math.imul(state, 1103515245) + 12345) & 0x7fffffff;
      (cells[row] as boolean[])[col] = (state >> 16) % 9 < 4;
    }
  }
  for (let i = 0; i < size; i++) {
    const v = i % 2 === 0;
    (cells[6] as boolean[])[i] = v;
    (cells[i] as boolean[])[6] = v;
  }
  for (const [top, left] of [
    [0, 0],
    [0, size - 7],
    [size - 7, 0],
  ] as [number, number][]) {
    for (let row = Math.max(0, top - 1); row < Math.min(size, top + 8); row++) {
      for (let col = Math.max(0, left - 1); col < Math.min(size, left + 8); col++) {
        const dr = row - top;
        const dc = col - left;
        const inside = dr >= 0 && dr <= 6 && dc >= 0 && dc <= 6;
        const ring = dr === 0 || dr === 6 || dc === 0 || dc === 6;
        const core = dr >= 2 && dr <= 4 && dc >= 2 && dc <= 4;
        (cells[row] as boolean[])[col] = inside && (ring || core);
      }
    }
  }
  return cells;
}

/** The matrix as one path, with its top-left corner at (x, y); horizontal runs are merged. */
function qrPath(s: Scene, x: number, y: number, cell: number, cells: boolean[][], fill: string): string {
  const d: string[] = [];
  cells.forEach((line, row) => {
    let col = 0;
    while (col < line.length) {
      if (!line[col]) {
        col += 1;
        continue;
      }
      const start = col;
      while (col < line.length && line[col]) col += 1;
      const run = (col - start) * cell;
      d.push(`M${n(x + start * cell)} ${n(y + row * cell)}h${n(run)}v${n(cell)}h-${n(run)}z`);
    }
  });
  return s.path(d.join(""), fill);
}

/** Wrapped step lines and the height of the three-row block. */
function stepsLayout(s: Scene, texts: string[], w: number): [string[][], number] {
  const m = s.ctx.mobile;
  const [size, lh] = m ? [12.5, 18] : [13.5, 19];
  const room = w - (m ? 16 : 20) - 22 - 12 - 20;
  const rows = texts.map((text) => s.wrap(text, size, room));
  return [rows, pySum(rows.map((lines) => 22 + (lines.length - 1) * lh)) + 14 * (rows.length - 1)];
}

/** The steps compartment: numbered circles and text, centered as a block; a ring marks the one being played. */
function steps(
  s: Scene,
  x: number,
  y: number,
  w: number,
  h: number,
  rows: string[][],
  block: number,
  times: number[],
): void {
  const c = s.c;
  const m = s.ctx.mobile;
  const [size, lh] = m ? [12.5, 18] : [13.5, 19];
  const left = x + (m ? 16 : 20);
  s.add(s.comp(x, y, w, h));
  let top = y + (h - block) / 2;
  rows.forEach((lines, i) => {
    const cy = top + 11;
    const parts = [
      s.circle(left + 11, cy, 11, c.accent_soft),
      s.text(left + 11, cy + 4, String(i + 1), 11.5, 600, c.accent_ink, "middle", "mono"),
    ];
    lines.forEach((line, j) => {
      parts.push(s.text(left + 34, cy + size * 0.35 + j * lh, line, size, 400, c.ink));
    });
    const ring = s.circle(left + 11, cy, 13.5, null, c.accent, 1.5);
    const at = times[i] as number;
    s.add(s.g(...parts), s.g(ring, { cls: s.show(at, at + 2.4, { dy: 0, dur: 0.3, still: false }) }));
    top += 22 + (lines.length - 1) * lh + 14;
  });
}

type Box = [number, number, number, number];

/** Boxes of the illustration and steps compartments for this layout; sets the scene height. */
function frame(s: Scene, texts: string[], mobileArt: number): [Box, Box, string[][], number] {
  let rows: string[][];
  let block: number;
  let art: Box;
  let stepsBox: Box;
  if (s.ctx.mobile) {
    [rows, block] = stepsLayout(s, texts, s.w);
    art = [0, PAD, s.w, mobileArt];
    stepsBox = [0, PAD + mobileArt + GAP, s.w, block + 36];
    s.h = stepsBox[1] + stepsBox[3] + PAD;
  } else {
    const stepsW = s.w - ART_W - GAP;
    [rows, block] = stepsLayout(s, texts, stepsW);
    const h = Math.max(ROW_H, block + 44);
    art = [0, PAD, ART_W, h];
    stepsBox = [ART_W + GAP, PAD, stepsW, h];
    s.h = h + PAD * 2;
  }
  return [art, stepsBox, rows, block];
}

/** A 20 px status pill centered on `cx`, optionally led by a drawn check. */
function pill(s: Scene, cx: number, y: number, label: string, size: number, fg: string, bg: string, check: boolean) {
  const lead = check ? 15 : 0;
  const w = 9 + lead + s.width(label, size, 500) + 9;
  const x = cx - w / 2;
  const parts = [s.rect(x, y, w, 20, 10, bg)];
  if (check) parts.push(s.check(x + 14, y + 10, 11, fg, 1.7));
  parts.push(s.text(x + 9 + lead, y + 10 + size * 0.36, label, size, 500, fg));
  return parts.join("");
}

// --- Android -------------------------------------------------------------------------------

const buildAndroid: SceneBuilder = (ctx: Ctx) => {
  const t = ctx.pick(T);
  const m = ctx.mobile;
  const s = new Scene(ctx, 0, { title: t.android_title as string, desc: t.android_desc, cycle: CYCLE });
  const c = s.c;
  const [art, stepsBox, rows, block] = frame(s, [t.a1, t.a2, t.a3] as string[], 212);
  const [step1, step2, scan, step3] = [0.4, 2.6, 3.7, 7.0];
  steps(s, ...stepsBox, rows, block, [step1, step2, step3]);

  const [x, y, w, h] = art;
  s.add(s.comp(x, y, w, h));
  const [mx, my] = m ? [16, 16] : [20, 20];
  const oh = h - my * 2;
  const [winW, phoneW] = m ? [150, 112] : [292, 118];
  const matrix = qr(21, 7);

  // the computer: a window with the "Add device" dialog
  const wx = x + mx;
  const wy = y + my;
  const window = [s.card(wx, wy, winW, oh), s.line(wx + 1, wy + 26.5, wx + winW - 1, wy + 26.5, c.line)];
  for (let i = 0; i < 3; i++) window.push(s.circle(wx + 15 + i * 11, wy + 13.5, 3, c.line_strong));
  const body = oh - 27;
  let cell: number;
  let tile: number;
  let tileX: number;
  let tileY: number;
  if (m) {
    cell = 4.5;
    tile = 21 * cell + 12;
    tileX = wx + (winW - tile) / 2;
    tileY = wy + 27 + 26 + (body - 26 - tile) / 2;
    window.push(s.text(wx + winW / 2, wy + 27 + 21, t.add, 12, 600, c.ink, "middle"));
  } else {
    cell = 5.0;
    tile = 21 * cell + 14;
    tileX = wx + 18;
    tileY = wy + 27 + (body - tile) / 2;
    const rx = tileX + tile + 16;
    const room = wx + winW - 16 - rx;
    let ty = tileY + 15;
    for (const line of s.wrap(t.add as string, 12.5, room, 600)) {
      window.push(s.text(rx, ty, line, 12.5, 600));
      ty += 17;
    }
    ty += 3;
    for (const line of s.wrap(t.hint as string, 12, room)) {
      window.push(s.text(rx, ty, line, 12, 400, c.muted));
      ty += 17;
    }
    window.push(s.rect(rx, tileY + tile - 28, room, 28, 8, c.well));
    const code = s.fit(PAIRING_CODE, 11.5, room - 12, 500, "mono");
    window.push(s.text(rx + room / 2, tileY + tile - 9.5, code, 11.5, 500, c.ink, "middle", "mono"));
  }
  const inset = (tile - 21 * cell) / 2;
  window.push(s.card(tileX, tileY, tile, tile, 8, c.card, c.line));
  window.push(qrPath(s, tileX + inset, tileY + inset, cell, matrix, c.ink as string));
  s.add(s.g(...window, { cls: s.show(step2, { dy: 6 }) }));

  // the phone
  const px = x + w - mx - phoneW;
  const py = y + my;
  s.add(
    s.rect(px + 0.75, py + 0.75, phoneW - 1.5, oh - 1.5, m ? 20 : 22, c.card, c.line_strong, 1.5),
    s.circle(px + phoneW / 2, py + 11, 2.4, c.line_strong),
  );
  const [sx, sy, sw, sh] = [px + 8, py + 21, phoneW - 16, oh - 21 - 10];

  // in between: data travels to the phone while it scans
  const gapX0 = wx + winW;
  const gapX1 = px;
  const midY = y + h / 2;
  const span = gapX1 - gapX0;
  for (let i = 0; i < 3; i++) s.add(s.circle(gapX0 + (span * (i + 1)) / 4, midY, 1.6, c.line_strong));
  const reach = span - 14;
  for (let i = 0; i < 3; i++) {
    const keys: Key[] = [[0, { opacity: 0, transform: "translate(0,0)" }, "steps(1,end)"]];
    for (let k = 0; k < 3; k++) {
      const start = scan + 0.3 + i * 0.27 + k * 0.85;
      keys.push(
        [start, { opacity: 0, transform: "translate(0,0)" }, "linear"],
        [start + 0.16, { opacity: 1, transform: `translate(${n(reach * 0.2)}px,0)` }, "linear"],
        [start + 0.64, { opacity: 1, transform: `translate(${n(reach * 0.8)}px,0)` }, "linear"],
        [start + 0.8, { opacity: 0, transform: `translate(${n(reach)}px,0)` }, "steps(1,end)"],
      );
    }
    keys.push([CYCLE, { opacity: 0, transform: "translate(0,0)" }]);
    s.add(s.circle(gapX0 + 7, midY, 2.2, c.accent, { cls: s.track(keys, { base: { opacity: 0 } }) }));
  }

  // phone, first: the app just installed
  const logo = 30;
  const installed = s.g(
    s.logo(sx + (sw - logo) / 2, sy + sh / 2 - logo + 2, logo, { ume: false, cell: c.card }),
    s.text(sx + sw / 2, sy + sh / 2 + 22, "Bento", 12.5, 600, c.ink, "middle", { spacing: -0.02 }),
  );
  s.add(s.g(installed, { cls: s.show(step1 + 0.2, scan - 0.3, { dy: 4, still: false }) }));

  // phone, last (and at rest): the photo grid, backed up
  const size = m ? 11 : 12;
  const gridY = sy + 21;
  const gridH = sh - 21 - 34;
  const tileW = (sw - 4) / 2;
  const tileH = (gridH - 8) / 3;
  const library = [s.text(sx + 3, sy + 12, t.photos, size, 600)];
  for (let i = 0; i < 6; i++) {
    const col = pyMod(i, 2);
    const row = Math.floor(i / 2);
    const photo = s.photo(sx + col * (tileW + 4), gridY + row * (tileH + 4), tileW, tileH, i + 1, 6);
    library.push(s.g(photo, { cls: s.show(step3 + 0.15 + i * 0.08, { dy: 4, dur: 0.4 }) }));
  }
  const pillY = gridY + gridH + 6;
  const barY = pillY + 20 + 5;
  const fill = s.track(
    [
      [0, { transform: "scaleX(0)" }],
      [step3 + 0.9, { transform: "scaleX(0)" }, "ease-in-out"],
      [step3 + 4.3, { transform: "scaleX(1)" }],
      [CYCLE, { transform: "scaleX(1)" }],
    ],
    { origin: "left center" },
  );
  library.push(
    s.rect(sx + 2, barY, sw - 4, 3, 1.5, c.line),
    s.rect(sx + 2, barY, sw - 4, 3, 1.5, c.accent, { cls: fill }),
    s.g(
      pill(s, sx + sw / 2, pillY, t.backing as string, size, c.accent_ink as string, c.accent_soft as string, false),
      {
        cls: s.show(step3 + 0.6, step3 + 4.2, { dy: 0, dur: 0.4, still: false }),
      },
    ),
    s.g(
      s.rect(sx + 2, barY, sw - 4, 3, 1.5, c.success),
      pill(s, sx + sw / 2, pillY, t.backed as string, size, c.success_ink as string, c.success_soft as string, true),
      { cls: s.show(step3 + 4.4, { dy: 0, dur: 0.4 }) },
    ),
  );
  s.add(s.g(...library, { cls: s.show(step3, { dy: 0, dur: 0.4 }) }));

  // phone, in between: the camera finds the QR
  const mini = 2.5;
  const codeW = 21 * mini + 8;
  const cx = sx + sw / 2;
  const cy = sy + sh / 2;
  const half = codeW / 2 + 9;
  const arm = 9;
  let brackets = "";
  for (const dx of [-1, 1]) {
    for (const dy of [-1, 1]) {
      brackets += `M${n(cx + dx * half)} ${n(cy + dy * (half - arm))}V${n(cy + dy * half)}H${n(cx + dx * (half - arm))}`;
    }
  }
  const travel = (half - 5) * 2;
  const sweep = s.track([
    [0, { transform: "translate(0,0)" }],
    [scan + 0.3, { transform: "translate(0,0)" }, "ease-in-out"],
    [scan + 1.5, { transform: `translate(0,${n(travel)}px)` }, "ease-in-out"],
    [scan + 2.7, { transform: "translate(0,0)" }],
    [CYCLE, { transform: "translate(0,0)" }],
  ]);
  const viewfinder = [
    s.rect(sx, sy, sw, sh, 14, c.term),
    s.rect(cx - codeW / 2, cy - codeW / 2, codeW, codeW, 4, c.term_fg),
    qrPath(s, cx - (21 * mini) / 2, cy - (21 * mini) / 2, mini, matrix, c.term as string),
    s.path(brackets, null, c.term_fg, 1.8),
    s.g(s.line(cx - half + 4, cy - half + 5, cx + half - 4, cy - half + 5, c.term_accent, 2), { cls: sweep }),
  ];
  s.add(s.g(...viewfinder, { cls: s.show(scan, step3 - 0.1, { dy: 0, dur: 0.4, still: false }) }));
  return s;
};

// --- Terminal ------------------------------------------------------------------------------

/** A block caret that follows a `typed` line and leaves when the line is done. */
function caret(s: Scene, x: number, y: number, value: string, size: number, t0: number, end: number): string {
  const start = { opacity: 1, transform: "translate(0,0)" };
  const done = `translate(${n(s.width(value, size, 400, "mono"))}px,0)`;
  const cls = s.track(
    [
      [0, { opacity: 0, transform: "translate(0,0)" }, "steps(1,end)"],
      [t0 - 0.35, start, "steps(1,end)"],
      [t0, start, `steps(${len(value)},end)`],
      [end, { opacity: 1, transform: done }, "steps(1,end)"],
      [end + 0.4, { opacity: 0, transform: done }, "steps(1,end)"],
      [s.cycle, { opacity: 0, transform: "translate(0,0)" }],
    ],
    { base: { opacity: 0 } },
  );
  return s.rect(x + 1, y - size * 0.86, size * 0.52, size * 1.08, 1, s.c.term_fg, { cls });
}

const buildTerminal: SceneBuilder = (ctx: Ctx) => {
  const t = ctx.pick(T);
  const m = ctx.mobile;
  const s = new Scene(ctx, 0, { title: t.term_title as string, desc: t.term_desc, cycle: CYCLE });
  const c = s.c;
  const [art, stepsBox, rows, block] = frame(s, [t.t1, t.t2, t.t3] as string[], 190);
  const [step1, step2, step3] = [0.4, 4.3, 10.0];
  steps(s, ...stepsBox, rows, block, [step1, step2, step3]);

  const [x, y, w, h] = art;
  const [tx, ty, tw, th] = [x + 14, y + 14, w - 28, h - 28];
  s.add(s.comp(x, y, w, h), s.terminal(tx, ty, tw, th, "bento"));
  const left = tx + 16;
  const [cmd, out] = m ? [11, 11] : [12.5, 11.5];
  const indent = s.width("$ ", cmd, 400, "mono");
  const cell = m ? 2.5 : 4;
  const code = 21 * cell;
  const qx = tx + tw - 16 - code;

  const command = (base: number, value: string, t0: number, cps: number): number => {
    const [typed, end] = s.typed(left + indent, base, value, t0, { cps, size: cmd, caret: false });
    const prompt = s.text(left, base, "$", cmd, 400, c.term_accent, { font: "mono" });
    const blink = caret(s, left + indent, base, value, cmd, t0, end);
    s.add(s.g(prompt, { cls: s.show(t0 - 0.4, { dy: 0, dur: 0.3 }) }), typed, blink);
    return end;
  };

  // 1: the one-line installer and what it reports
  let base = ty + (m ? 56 : 58);
  let end = command(base, m ? INSTALL_SHORT : INSTALL_LONG, step1 + 0.5, 20);
  if (!m) {
    base += 23;
    const report = s.text(left, base, INSTALLED, out, 400, c.term_muted, { font: "mono" });
    s.add(s.g(report, { cls: s.show(end + 0.5, { dy: 3, dur: 0.3 }) }));
  }

  // 2: bento setup draws a QR to scan in Telegram
  base += m ? 24 : 29;
  end = command(base, "bento setup", step2 + 0.4, 11);
  const qy = base - (m ? 10 : 12);
  s.add(s.g(qrPath(s, qx, qy, cell, qr(21, 23), c.term_fg as string), { cls: s.show(end + 0.5, { dy: 0, dur: 0.5 }) }));
  const scanLines: string[] = [];
  const lh = m ? 16 : 24;
  for (const line of s.wrap(t.scan as string, out, qx - 12 - left, 400, "mono")) {
    base += !scanLines.length && m ? 22 : lh;
    scanLines.push(s.text(left, base, line, out, 400, c.term_muted, { font: "mono" }));
  }
  s.add(s.g(...scanLines, { cls: s.show(end + 0.9, { dy: 3, dur: 0.3 }) }));

  // 3: connected
  base = Math.max(base + (m ? 24 : 29), m ? qy + code + 20 : 0);
  const ready = s.text(left + 17, base, t.ready, cmd, 400, c.term_fg, { font: "mono" });
  s.add(s.g(s.check(left + 5, base - 4, 12, c.term_ok, 1.8), ready, { cls: s.show(end + 3.6, { dy: 3, dur: 0.4 }) }));
  return s;
};

export const SCENES: Record<string, SceneBuilder> = { "panel-android": buildAndroid, "panel-terminal": buildTerminal };
