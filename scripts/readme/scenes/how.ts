/**
 * How it works: three steps, three compartments.
 *
 * Connect your Telegram (a QR code is scanned and the three private channels appear), choose what to back up (folders
 * upload one after another) and keep your recovery kit (the code is written down). Only the bits inside each
 * illustration move; the compartments never leave the page.
 */

import { pyRound } from "../../lib/pyformat";
import { type Ctx, GAP, type Key, PAD, range, Scene, type SceneBuilder } from "../kit";

export const THEMED = true;

const T = {
  en: {
    title: "How Bento works: connect your Telegram, choose what to back up, keep your recovery kit.",
    desc:
      "Three steps. One: scan a QR code from Telegram on your phone and Bento creates three private " +
      "channels in your account. Two: pick the folders to back up; they upload in the background. Three: keep " +
      "your recovery kit, the code that recovers everything even if you lose all your devices.",
    eyebrow: "How it works",
    heading: "Three steps, then it takes care of itself",
    t1: "Connect your Telegram",
    b1:
      "Scan a QR code from Telegram on your phone. Bento creates three private channels in a “Bento” " +
      "folder of your account. No bots, nothing to configure.",
    t2: "Choose what to back up",
    b2: "Pictures, Documents, Desktop or any other folder upload in the background, with retries and resume.",
    t3: "Keep your recovery kit",
    b3: "With your Telegram and that code you can recover everything, even if you lose all your devices.",
    folders: "Pictures|Documents|Desktop",
    kit: "Recovery kit",
  },
  es: {
    title: "Cómo funciona Bento: conecta tu Telegram, elige qué respaldar y guarda tu kit de recuperación.",
    desc:
      "Tres pasos. Uno: escaneas un QR desde Telegram en tu móvil y Bento crea tres canales privados en " +
      "tu cuenta. Dos: eliges las carpetas que quieres respaldar y se suben en segundo plano. Tres: guardas tu " +
      "kit de recuperación, el código con el que recuperas todo aunque pierdas tus equipos.",
    eyebrow: "Cómo funciona",
    heading: "Tres pasos y después se cuida solo",
    t1: "Conecta tu Telegram",
    b1:
      "Escanea un QR desde Telegram en tu móvil. Bento crea tres canales privados en una carpeta «Bento» " +
      "de tu cuenta. Sin bots ni nada que configurar.",
    t2: "Elige qué respaldar",
    b2:
      "Imágenes, Documentos, Escritorio u otras carpetas se suben en segundo plano, con reintentos y " + "reanudación.",
    t3: "Guarda tu kit de recuperación",
    b3: "Con tu Telegram y ese código puedes recuperar todo, aunque pierdas tus equipos.",
    folders: "Imágenes|Documentos|Escritorio",
    kit: "Kit de recuperación",
  },
};

const CYCLE = 16.0;
const OUT = CYCLE - 0.7; // everything that animates leaves together, just before the loop restarts
const STARTS = [0.6, 5.0, 9.5]; // when each step begins
const ENDS = [4.7, 9.2, 13.4]; // when each step's chip stops being the active one
const CHANNELS = ["Bento · Archivos", "Bento · Sync", "Bento · Bandeja"]; // real channel names, Spanish in every locale
const QR_SIZE = 21;
const QR_MODULE = 3;

/** Python's `f"{value:g}"` for the plain coordinates drawn here. */
function g(value: number): string {
  if (Number.isInteger(value) && Math.abs(value) < 1e6) return String(value);
  return String(Number(value.toPrecision(6)));
}

/** A deterministic QR-like matrix: three finder squares, timing lines and hashed filler. It encodes nothing. */
function qrMatrix(): boolean[][] {
  const grid = range(QR_SIZE).map(() => range(QR_SIZE).map(() => false));
  const reserved = new Set<string>();
  for (const [top, left] of [
    [0, 0],
    [0, QR_SIZE - 7],
    [QR_SIZE - 7, 0],
  ] as [number, number][]) {
    for (const dy of range(-1, 8)) {
      for (const dx of range(-1, 8)) {
        const y = top + dy;
        const x = left + dx;
        if (y >= 0 && y < QR_SIZE && x >= 0 && x < QR_SIZE) {
          reserved.add(`${y},${x}`);
          const ring = Math.max(Math.abs(dy - 3), Math.abs(dx - 3));
          (grid[y] as boolean[])[x] = ring === 3 || ring <= 1;
        }
      }
    }
  }
  for (const i of range(8, QR_SIZE - 8)) {
    (grid[6] as boolean[])[i] = i % 2 === 0;
    (grid[i] as boolean[])[6] = i % 2 === 0;
    reserved.add(`6,${i}`);
    reserved.add(`${i},6`);
  }
  for (const y of range(QR_SIZE)) {
    for (const x of range(QR_SIZE)) {
      if (!reserved.has(`${y},${x}`)) {
        const value = Math.sin(y * 12.9898 + x * 78.233) * 43758.5453;
        (grid[y] as boolean[])[x] = Math.abs(value - Math.trunc(value)) < 0.48;
      }
    }
  }
  return grid;
}

/** The matrix as one path of horizontal runs, top-left module at (x, y). */
function qrPath(x: number, y: number): string {
  const parts: string[] = [];
  for (const [row, cells] of qrMatrix().entries()) {
    let col = 0;
    while (col < QR_SIZE) {
      if (!cells[col]) {
        col += 1;
        continue;
      }
      let end = col;
      while (end < QR_SIZE && cells[end]) end += 1;
      const run = (end - col) * QR_MODULE;
      parts.push(`M${g(x + col * QR_MODULE)} ${g(y + row * QR_MODULE)}h${run}v${QR_MODULE}h-${run}z`);
      col = end;
    }
  }
  return parts.join("");
}

/** Scale-and-fade in at `t` with a small overshoot; leaves with everything else. */
function pop(s: Scene, t: number): string {
  const hidden = { opacity: 0, transform: "scale(.5)" };
  const shown = { opacity: 1, transform: "scale(1)" };
  const keys: Key[] = [
    [0, hidden],
    [t, hidden],
    [t + 0.2, { opacity: 1, transform: "scale(1.15)" }],
    [t + 0.4, shown],
    [OUT, shown, "ease-in"],
    [OUT + 0.4, { opacity: 0, transform: "scale(1)" }],
    [CYCLE, hidden],
  ];
  return s.track(keys, { origin: "center" });
}

/** The numbered chip; it turns solid indigo while its step is the one playing. */
function stepChip(s: Scene, cx: number, cy: number, index: number): string {
  const c = s.c;
  const digit = String(index + 1);
  const start = STARTS[index] as number;
  const end = ENDS[index] as number;
  const active = s.track(
    [
      [0, { opacity: 0 }],
      [start - 0.1, { opacity: 0 }],
      [start + 0.3, { opacity: 1 }],
      [end, { opacity: 1 }, "ease-in"],
      [end + 0.4, { opacity: 0 }],
      [CYCLE, { opacity: 0 }],
    ],
    { base: { opacity: 0 } },
  );
  return (
    s.circle(cx, cy, 11, c.accent_soft) +
    s.text(cx, cy + 4, digit, 11.5, 600, c.accent_ink, "middle", "mono") +
    s.g(s.circle(cx, cy, 11, c.accent), s.text(cx, cy + 4, digit, 11.5, 600, c.key_fg, "middle", "mono"), {
      cls: active,
    })
  );
}

/** A private-channel pill: a small lock and the channel's name. Returns [markup, width]. */
function pill(s: Scene, x: number, y: number, label: string): [string, number] {
  const c = s.c;
  const textW = s.width(label, 11.5, 500);
  const w = 8 + 11 + 5 + textW + 10;
  return [
    s.rect(x + 0.5, y + 0.5, w - 1, 21, 11, c.card, c.line) +
      s.icon("lock", x + 8, y + 5.5, 11, c.faint, 1.5) +
      s.text(x + 24, y + 15, label, 11.5, 500, c.ink),
    w,
  ];
}

/** Step 1: a QR code is scanned twice, gets its check, and the three private channels appear. */
function connect(s: Scene, x: number, y: number, w: number, h: number): string {
  const c = s.c;
  const t0 = STARTS[0] as number;
  const tile = QR_SIZE * QR_MODULE + 18;
  const gap = 16;
  const pillH = 22;
  const pillGap = 6;
  const pillW = Math.max(...CHANNELS.map((label) => pill(s, 0, 0, label)[1]));
  const left = pyRound(x + (w - tile - gap - pillW) / 2);
  const top = pyRound(y + (h - tile) / 2);
  const parts = [
    s.card(left, top, tile, tile, 10),
    s.path(qrPath(left + 9, top + 9), c.ink, { extra: 'shape-rendering="crispEdges"' }),
  ];

  const travel = tile - 14;
  const up = "translate(0,0)";
  const down = `translate(0,${travel}px)`;
  const sweep = s.track(
    [
      [0, { opacity: 0, transform: up }],
      [t0, { opacity: 0, transform: up }],
      [t0 + 0.2, { opacity: 1, transform: up }, "ease-in-out"],
      [t0 + 1.2, { opacity: 1, transform: down }],
      [t0 + 1.35, { opacity: 0, transform: down }, "steps(1,end)"],
      [t0 + 1.4, { opacity: 0, transform: up }],
      [t0 + 1.6, { opacity: 1, transform: up }, "ease-in-out"],
      [t0 + 2.6, { opacity: 1, transform: down }],
      [t0 + 2.8, { opacity: 0, transform: down }],
      [CYCLE, { opacity: 0, transform: down }],
    ],
    { base: { opacity: 0 } },
  );
  parts.push(
    s.g(
      s.rect(left + 5, top + 1, tile - 10, 6, 2, c.accent, { extra: 'opacity=".14"' }),
      s.rect(left + 5, top + 6, tile - 10, 2, 1, c.accent),
      { cls: sweep },
    ),
  );

  const bx = left + tile - 3;
  const by = top + 3;
  const badge = s.circle(bx, by, 10, c.success_soft, c.well, 2) + s.check(bx, by, 11, c.success_ink, 1.7);
  parts.push(s.g(badge, { cls: pop(s, t0 + 2.9) }));

  const pillsTop = y + (h - 3 * pillH - 2 * pillGap) / 2;
  for (const [i, label] of CHANNELS.entries()) {
    const markup = pill(s, left + tile + gap, pillsTop + i * (pillH + pillGap), label)[0];
    parts.push(s.g(markup, { cls: s.show(t0 + 3.3 + i * 0.22, OUT, { dy: 0, dx: -6, dur: 0.45 }) }));
  }
  return parts.join("");
}

/** Step 2: three folders upload one after another; each bar fills and earns its check. */
function folders(s: Scene, x: number, y: number, w: number, h: number, names: string[]): string {
  const c = s.c;
  const m = s.ctx.mobile;
  const t0 = STARTS[1] as number;
  const [rowH, rowGap, square] = m ? [30, 6, 20] : [32, 6, 22];
  const inset = m ? 14 : 12;
  const rowX = x + inset;
  const rowW = w - inset * 2;
  const top = y + (h - 3 * rowH - 2 * rowGap) / 2;
  const nameX = rowX + 6 + square + 8;
  const barX = nameX + Math.max(...names.map((name) => s.width(name, 12.5, 500))) + 12;
  const barW = rowX + rowW - 32 - barX;
  const parts: string[] = [];
  for (const [i, name] of names.entries()) {
    const ry = top + i * (rowH + rowGap);
    const mid = ry + rowH / 2;
    const start = t0 + 0.2 + i * 1.25;
    const fill = s.track(
      [
        [0, { opacity: 1, transform: "scaleX(0)" }],
        [start, { opacity: 1, transform: "scaleX(0)" }, "ease-in-out"],
        [start + 1.05, { opacity: 1, transform: "scaleX(1)" }],
        [OUT, { opacity: 1, transform: "scaleX(1)" }, "ease-in"],
        [OUT + 0.4, { opacity: 0, transform: "scaleX(1)" }, "steps(1,end)"],
        [CYCLE, { opacity: 0, transform: "scaleX(0)" }],
      ],
      { origin: "left center" },
    );
    parts.push(
      s.card(rowX, ry, rowW, rowH, 9),
      s.rect(rowX + 6, mid - square / 2, square, square, 6, c.folder_soft),
      s.icon("folder", rowX + 6 + (square - 13) / 2, mid - 6.5, 13, c.folder, 1.6),
      s.text(nameX, mid + 4.5, name, 12.5, 500),
      s.rect(barX, mid - 1.5, barW, 3, 1.5, c.line),
      s.rect(barX, mid - 1.5, barW, 3, 1.5, c.accent, { cls: fill }),
      s.g(s.check(rowX + rowW - 16, mid, 13, c.success, 1.8), { cls: pop(s, start + 1.05) }),
    );
  }
  return parts.join("");
}

/** Step 3: the recovery kit is written down group by group, then the sheet glows once. */
function kit(s: Scene, x: number, y: number, w: number, h: number, label: string): string {
  const c = s.c;
  const t0 = STARTS[2] as number;
  const [chip, chipW] = s.chip(0, 0, "PDF", 11, c.muted, c.well, { h: 20, pad: 7, font: "mono" });
  const labelW = s.width(label, 12, 600);
  const cardW = Math.max(176, 14 + 15 + 7 + labelW + 14 + chipW + 12);
  const pitch = 13;
  const dot = 2.2;
  const cardH = 46 + 2 * pitch + 16;
  const cx = pyRound(x + (w - cardW) / 2);
  const cy = pyRound(y + (h - cardH) / 2);
  const parts = [
    s.card(cx, cy, cardW, cardH, 10),
    s.icon("key-round", cx + 14, cy + 12.5, 15, c.accent_ink, 1.6),
    s.text(cx + 36, cy + 24.5, label, 12, 600),
    s.at(cx + cardW - 12 - chipW, cy + 10, chip),
    s.line(cx + 14, cy + 37.5, cx + cardW - 14, cy + 37.5, c.line),
  ];
  const groupW = 3 * 7 + dot * 2;
  const groupGap = (cardW - 28 - 4 * groupW) / 3;
  for (const row of range(3)) {
    for (const col of range(4)) {
      const gx = cx + 14 + col * (groupW + groupGap) + dot;
      const gy = cy + 37.5 + 14 + row * pitch;
      const dots = range(4)
        .map((k) => s.circle(gx + k * 7, gy, dot, c.faint))
        .join("");
      parts.push(s.g(dots, { cls: s.show(t0 + 0.2 + (row * 4 + col) * 0.17, OUT, { dy: 0, dx: -3, dur: 0.3 }) }));
    }
  }
  const glowAt = t0 + 0.2 + 12 * 0.17 + 0.45;
  const glow = s.track(
    [
      [0, { opacity: 0, transform: "scale(1)" }],
      [glowAt, { opacity: 0, transform: "scale(1)" }, "ease-out"],
      [glowAt + 0.4, { opacity: 0.9, transform: "scale(1)" }, "ease-in-out"],
      [glowAt + 1.3, { opacity: 0, transform: "scale(1.035)" }],
      [CYCLE, { opacity: 0, transform: "scale(1)" }],
    ],
    { base: { opacity: 0 }, origin: "center" },
  );
  parts.push(s.rect(cx - 3.5, cy - 3.5, cardW + 7, cardH + 7, 13, null, c.accent, 1.5, { cls: glow }));
  const turn = `rotate(-2.5 ${g(cx + cardW / 2)} ${g(cy + cardH / 2)})`;
  return s.g(...parts, { transform: turn });
}

function build(ctx: Ctx): Scene {
  const t = ctx.pick(T);
  const m = ctx.mobile;
  const s = new Scene(ctx, 0, { title: t.title, desc: t.desc, cycle: CYCLE });
  const c = s.c;
  const w = s.w;
  const [markup, top] = s.heading(t.eyebrow, t.heading);
  s.add(markup);

  const inner = 16;
  const [titleSize, bodySize, bodyLh] = m ? [14, 12, 18] : [15, 13, 19];
  const boxW = m ? w : (w - 2 * GAP) / 3;
  const textW = boxW - inner * 2 - 2;
  const steps: [string, string][] = [
    [t.t1, t.b1],
    [t.t2, t.b2],
    [t.t3, t.b3],
  ];
  const titles = steps.map(([title]) => s.wrap(title, titleSize, textW - (m ? 32 : 0), 600));
  const bodies = steps.map(([, body]) => s.wrap(body, bodySize, textW));

  const illustration = (index: number, x: number, y: number, bw: number, bh: number): string => {
    if (index === 0) return connect(s, x, y, bw, bh);
    if (index === 1) return folders(s, x, y, bw, bh, t.folders.split("|"));
    return kit(s, x, y, bw, bh, t.kit);
  };

  const step = (index: number, x: number, y: number, h: number): void => {
    const parts = [s.comp(x, y, boxW, h), stepChip(s, x + inner + 11, y + inner + 11, index)];
    let wellY: number;
    let wellH: number;
    if (m) {
      let ty = y + inner + 16;
      for (const line of titles[index] as string[]) {
        parts.push(s.text(x + inner + 32, ty, line, titleSize, 600));
        ty += 19;
      }
      wellY = ty - 19 + 20;
      wellH = 116;
    } else {
      wellY = y + inner + 22 + 12;
      wellH = 132;
    }
    parts.push(s.rect(x + inner, wellY, boxW - inner * 2, wellH, 12, c.well));
    parts.push(illustration(index, x + inner, wellY, boxW - inner * 2, wellH));
    let ty = wellY + wellH + (m ? 25 : 30);
    if (!m) {
      for (const line of titles[index] as string[]) {
        parts.push(s.text(x + inner + 1, ty, line, titleSize, 600));
        ty += 20;
      }
      ty += 3;
    }
    for (const line of bodies[index] as string[]) {
      parts.push(s.text(x + inner + 1, ty, line, bodySize, 400, c.muted));
      ty += bodyLh;
    }
    s.add(...parts);
  };

  if (m) {
    let y = top;
    for (const index of range(3)) {
      const h =
        inner +
        16 +
        ((titles[index] as string[]).length - 1) * 19 +
        20 +
        116 +
        25 +
        ((bodies[index] as string[]).length - 1) * bodyLh +
        20;
      step(index, 0, y, h);
      y += h + GAP;
    }
    s.h = y - GAP + PAD;
  } else {
    const h = Math.max(
      ...range(3).map(
        (i) =>
          inner +
          34 +
          132 +
          30 +
          (titles[i] as string[]).length * 20 +
          3 +
          ((bodies[i] as string[]).length - 1) * bodyLh +
          22,
      ),
    );
    for (const index of range(3)) step(index, index * (boxW + GAP), top, h);
    s.h = top + h + PAD;
  }
  return s;
}

export const SCENES: Record<string, SceneBuilder> = { how: build };
