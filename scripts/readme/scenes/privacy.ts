/**
 * Privacy: what you see on your device versus what Telegram sees.
 *
 * Two compartments face each other across a lock: readable files on the left, opaque encrypted parts on the
 * right, where only sizes and times survive. Below, four short facts. Every few seconds one file "travels":
 * its row lights up, a dot crosses the lock and the matching encrypted row reshuffles its name.
 */

import { pyFixed } from "../../lib/pyformat";
import { type Ctx, GAP, type Key, PAD, range, Scene, type SceneBuilder } from "../kit";

export const THEMED = true;

const T = {
  en: {
    title: "Privacy: what leaves your device is already encrypted.",
    desc:
      "On your device you see file names, dates and places. After AES-256-GCM encryption, Telegram only " +
      "sees unreadable parts with a size and a time. No accounts, no Bento servers storing your files, no " +
      "ads, only usage statistics you can turn off, and nothing is used to train AI.",
    eyebrow: "Privacy",
    heading: "What leaves your device is already encrypted",
    device: "On your device",
    device_note: "Readable only with the keys that your devices and your recovery kit hold.",
    telegram: "What Telegram sees",
    telegram_note: "Sizes, times and your device sessions. Never names, dates, places or content.",
    here: "Encrypted here",
    n1: "Beach at sunset.jpg",
    m1: "12 Aug · Cartagena",
    n2: "Rental contract.pdf",
    m2: "3 pages · text recognized",
    n3: "Passport.pdf",
    m3: "Documents / Identity",
    s1: "4.0 MB · 14:02",
    s2: "1.2 MB · 14:02",
    s3: "820 KB · 14:03",
    f1: "No accounts and no Bento servers that store your files.",
    f2: "No ads. Usage stats you can turn off.",
    f3: "Nothing is used to train AI.",
    f4: "What you choose to share in Telegram leaves unencrypted, and Bento tells you first.",
  },
  es: {
    title: "Privacidad: lo que sale de tu equipo ya va cifrado.",
    desc:
      "En tu equipo ves nombres, fechas y lugares. Después del cifrado AES-256-GCM, Telegram solo ve " +
      "partes ilegibles con un tamaño y una hora. Sin cuentas, sin servidores de Bento que guarden tus archivos, " +
      "sin publicidad, solo estadísticas de uso que puedes apagar, y nada se usa para entrenar inteligencia artificial.",
    eyebrow: "Privacidad",
    heading: "Lo que sale de tu equipo ya va cifrado",
    device: "En tu equipo",
    device_note: "Solo se lee con las claves que tienen tus equipos y tu kit de recuperación.",
    telegram: "Lo que ve Telegram",
    telegram_note: "Tamaños, horas y las sesiones de tus equipos. Nunca nombres, fechas, lugares ni contenido.",
    here: "Se cifra aquí",
    n1: "Playa al atardecer.jpg",
    m1: "12 ago · Cartagena",
    n2: "Contrato de arriendo.pdf",
    m2: "3 páginas · texto reconocido",
    n3: "Pasaporte.pdf",
    m3: "Documentos / Identidad",
    s1: "4,0 MB · 14:02",
    s2: "1,2 MB · 14:02",
    s3: "820 KB · 14:03",
    f1: "Sin cuentas ni servidores de Bento que guarden tus archivos.",
    f2: "Sin publicidad. Estadísticas que puedes apagar.",
    f3: "Nada se usa para entrenar inteligencia artificial.",
    f4: "Lo que decides compartir por Telegram sale sin cifrar, y Bento te lo avisa antes.",
  },
};

const CYCLE = 16.0;
const TRAVEL = [2.0, 6.8, 11.6]; // when each file starts its trip through the lock
const ROW_H = 44;
const ROW_GAP = 8;
const CIPHER = [
  ["7f3a…c91e.part", "b20d…4e7a.part", "e61c…03bf.part", "59a8…d2f0.part"],
  ["0c4e…a7d2.part", "d915…6b3c.part", "3fa0…e84d.part", "86b7…1c59.part"],
  ["a81b…52f6.part", "4d6f…9a10.part", "f273…b0c8.part", "1e95…7ad4.part"],
];
const FACT_ICONS = ["server", "eye-off", "sparkles", "share-2"];

type Box = [number, number, number, number];

function build(ctx: Ctx): Scene {
  const t = ctx.pick(T) as Record<string, string>;
  const m = ctx.mobile;
  const s = new Scene(ctx, 0, { title: t.title as string, desc: t.desc, cycle: CYCLE });
  const c = s.c;
  const w = s.w;
  const [markup, top] = s.heading(t.eyebrow as string, t.heading as string);
  s.add(markup);

  const inner = m ? 14 : 16;
  const titleSize = m ? 14 : 15;
  const noteLh = m ? 17 : 18;
  const rowsOff = 46; // from the compartment's top to its first row
  const rowsH = 3 * ROW_H + 2 * ROW_GAP;

  const compHeight = (note: string, compW: number): number => {
    const lines = s.wrap(note, 12, compW - inner * 2 - 4).length;
    return rowsOff + rowsH + 22 + (lines - 1) * noteLh + 16;
  };

  // --- layout
  let aBox: Box;
  let bBox: Box;
  let lockY: number;
  let row1End: number;
  if (m) {
    aBox = [0, top, w, compHeight(t.device_note as string, w)];
    const stripY = top + aBox[3];
    bBox = [0, stripY + 64, w, compHeight(t.telegram_note as string, w)];
    lockY = stripY + 32;
    row1End = bBox[1] + bBox[3];
  } else {
    const side = 340;
    const h1 = Math.max(compHeight(t.device_note as string, side), compHeight(t.telegram_note as string, side));
    aBox = [0, top, side, h1];
    bBox = [w - side, top, side, h1];
    lockY = top + rowsOff + ROW_H + ROW_GAP + ROW_H / 2; // level with the middle row
    row1End = top + h1;
  }

  const rowBox = (box: Box, i: number): Box => [
    box[0] + inner,
    box[1] + rowsOff + i * (ROW_H + ROW_GAP),
    box[2] - inner * 2,
    ROW_H,
  ];

  /** Class for something that only exists between `t0` and `t1`. */
  const pulse = (t0: number, t1: number, fade = 0.4): string => {
    const keys: Key[] = [
      [0, { opacity: 0 }],
      [t0, { opacity: 0 }],
      [t0 + fade, { opacity: 1 }],
      [t1 - fade, { opacity: 1 }],
      [t1, { opacity: 0 }],
      [CYCLE, { opacity: 0 }],
    ];
    return s.track(keys, { ease: "ease-in-out", base: { opacity: 0 } });
  };

  /** Class that shows (or, inverted, hides) an element exactly between `on` and `off`, with no fade. */
  const step = (on: number, off: number, inverse = false): string => {
    const hold = "steps(1,end)";
    const [a, b] = inverse ? [1, 0] : [0, 1];
    const keys: Key[] = [
      [0, { opacity: a }, hold],
      [on, { opacity: b }, hold],
      [off, { opacity: a }, hold],
      [CYCLE, { opacity: a }, hold],
    ];
    return s.track(keys, { base: inverse ? null : { opacity: 0 } });
  };

  const header = (box: Box, icon: string, title: string, note: string): string[] => {
    const [x, y, bw] = box;
    const parts = [
      s.comp(...box),
      s.icon(icon, x + inner + 2, y + 15, 17, c.accent_ink),
      s.text(x + inner + 27, y + 29, title, titleSize, 600),
    ];
    const noteY = y + rowsOff + rowsH + 22;
    parts.push(s.para(x + inner + 2, noteY, note, 12, bw - inner * 2 - 4, noteLh)[0]);
    return parts;
  };

  // --- A: on your device
  const partA = header(aBox, "laptop", t.device as string, t.device_note as string);
  for (const i of range(3)) {
    const [x, y, rw, rh] = rowBox(aBox, i);
    partA.push(s.card(x, y, rw, rh));
    if (i === 0) {
      partA.push(s.photo(x + 7, y + 7, 30, 30, 1, 7));
    } else {
      partA.push(s.rect(x + 7, y + 7, 30, 30, 7, c.pdf_soft));
      partA.push(s.icon("file-text", x + 14, y + 14, 16, c.pdf));
    }
    const room = rw - 47 - 12;
    partA.push(s.text(x + 47, y + 19, s.fit(t[`n${i + 1}`] as string, 12.5, room, 500), 12.5, 500));
    partA.push(s.text(x + 47, y + 35, s.fit(t[`m${i + 1}`] as string, 11.5, room), 11.5, 400, c.muted));
    const glow = pulse(TRAVEL[i] as number, (TRAVEL[i] as number) + 1.8);
    partA.push(s.rect(x + 1, y + 1, rw - 2, rh - 2, 11.5, null, c.accent, 1.5, { cls: glow }));
  }
  s.add(...partA);

  // --- B: what Telegram sees
  const partB = header(bBox, "send", t.telegram as string, t.telegram_note as string);
  for (const i of range(3)) {
    const [x, y, rw, rh] = rowBox(bBox, i);
    const arrive = (TRAVEL[i] as number) + 1.9;
    partB.push(s.card(x, y, rw, rh));
    partB.push(s.rect(x + 7, y + 7, 30, 30, 7, c.well));
    partB.push(s.icon("lock", x + 15, y + 15, 14, c.faint));
    const names = CIPHER[i] as string[];
    partB.push(
      s.text(x + 47, y + 19, names[0], 11.5, 400, c.faint, { font: "mono", cls: step(arrive, arrive + 0.45, true) }),
    );
    for (const [k, name] of names.slice(1).entries()) {
      const tick = step(arrive + k * 0.15, arrive + (k + 1) * 0.15);
      partB.push(s.text(x + 47, y + 19, name, 11.5, 400, c.faint, { font: "mono", cls: tick }));
    }
    partB.push(s.text(x + 47, y + 35, t[`s${i + 1}`], 11.5, 400, c.muted, { font: "mono" }));
    const flash = pulse(arrive - 0.1, arrive + 1.5);
    partB.push(s.rect(x + 1, y + 1, rw - 2, rh - 2, 11.5, null, c.faint, 1.5, { cls: flash }));
  }
  s.add(...partB);

  // --- the lock, on the page between both
  const [chip, chipW] = s.chip(0, 0, "AES-256-GCM", 11, c.accent_ink, c.accent_soft, { h: 22, pad: 9, font: "mono" });
  const lock: string[] = [];
  let lockX: number;
  let left: [number, number];
  let right: [number, number];
  if (m) {
    const unit = 44 + 8 + chipW;
    lockX = (w - unit) / 2 + 22;
    lock.push(s.at(lockX + 30, lockY - 11, chip));
    left = [10, lockX - 28];
    right = [lockX + 30 + chipW + 6, w - 12];
  } else {
    lockX = w / 2;
    lock.push(s.text(lockX, lockY - 34, t.here, 12, 500, c.muted, "middle"));
    lock.push(s.at(lockX - chipW / 2, lockY + 32, chip));
    left = [aBox[2] + 6, lockX - 28];
    right = [lockX + 28, bBox[0] - 8];
  }
  const dash = 'stroke-dasharray="1 5"';
  lock.push(s.line(left[0], lockY, left[1], lockY, c.line_strong, 1.5, { extra: dash }));
  lock.push(s.line(right[0], lockY, right[1] - 3, lockY, c.line_strong, 1.5, { extra: dash }));
  const head = `M${pyFixed(right[1] - 4, 1)} ${pyFixed(lockY - 4, 1)}l4 4-4 4`;
  lock.push(s.path(head, null, c.faint, 1.5));
  for (const [[x1, x2], color, phase] of [
    [left, c.accent, 0.0],
    [right, c.faint, 0.6],
  ] as [[number, number], string, number][]) {
    for (const k of range(2)) {
      const drift = s.loop(
        {
          0: { transform: "translate(0,0)", opacity: 0 },
          25: { opacity: 0.9 },
          75: { opacity: 0.9 },
          100: { transform: `translate(${pyFixed(x2 - x1 - 4, 1)}px,0)`, opacity: 0 },
        },
        2.4,
        { ease: "linear", delay: phase + k * 1.2 },
      );
      lock.push(s.circle(x1 + 2, lockY, 1.7, color, { cls: drift }));
    }
  }
  lock.push(s.circle(lockX, lockY, 22, c.accent_soft));
  lock.push(s.icon("lock", lockX - 10, lockY - 10, 20, c.accent_ink, 1.7));
  for (const t0 of TRAVEL) {
    for (const [[x1, x2], color, start] of [
      [left, c.accent, t0 + 0.5],
      [right, c.faint, t0 + 1.3],
    ] as [[number, number], string, number][]) {
      const span = `translate(${pyFixed(x2 - x1 - 6, 1)}px,0)`;
      const cross = s.track(
        [
          [0, { opacity: 0, transform: "translate(0,0)" }],
          [start, { opacity: 0, transform: "translate(0,0)" }, "ease-in-out"],
          [start + 0.12, { opacity: 1, transform: "translate(0,0)" }, "ease-in-out"],
          [start + 0.6, { opacity: 1, transform: span }, "ease-out"],
          [start + 0.75, { opacity: 0, transform: span }],
          [CYCLE, { opacity: 0, transform: "translate(0,0)" }],
        ],
        { base: { opacity: 0 } },
      );
      lock.push(s.circle(x1 + 3, lockY, 3, color, { cls: cross }));
    }
    const ring = s.track(
      [
        [0, { opacity: 0, transform: "scale(1)" }],
        [t0 + 1.05, { opacity: 0, transform: "scale(1)" }, "ease-out"],
        [t0 + 1.25, { opacity: 0.9, transform: "scale(1.06)" }, "ease-out"],
        [t0 + 1.8, { opacity: 0, transform: "scale(1.3)" }],
        [CYCLE, { opacity: 0, transform: "scale(1)" }],
      ],
      { base: { opacity: 0 }, origin: "center" },
    );
    lock.push(s.circle(lockX, lockY, 22, null, c.accent, 1.5, { cls: ring }));
  }
  s.add(...lock);

  // --- facts
  const facts = range(4).map((i) => t[`f${i + 1}`] as string);
  let fy = row1End + GAP;
  if (m) {
    const size = 12.5;
    const lh = 18;
    const textW = w - 46 - inner;
    for (const [i, fact] of facts.entries()) {
      const lines = s.wrap(fact, size, textW, 500);
      const fh = Math.max(48, lines.length * lh + 26);
      s.add(s.comp(0, fy, w, fh));
      const parts = [s.icon(FACT_ICONS[i] as string, inner + 2, fy + fh / 2 - 9, 18, c.accent_ink)];
      const first = fy + (fh - lines.length * lh) / 2 + 13;
      parts.push(...lines.map((line, k) => s.text(46, first + k * lh, line, size, 500)));
      s.add(s.g(...parts, { cls: s.show(0.3 + i * 0.15, { dy: 6, dur: 0.5 }) }));
      fy += fh + GAP;
    }
    s.h = fy - GAP + PAD;
  } else {
    const size = 13;
    const lh = 19;
    const fw = (w - 3 * GAP) / 4;
    const wrapped = facts.map((fact) => s.wrap(fact, size, fw - inner * 2 - 2, 500));
    const fh = Math.max(112, 58 + (Math.max(...wrapped.map((lines) => lines.length)) - 1) * lh + 20);
    for (const [i, lines] of wrapped.entries()) {
      const x = i * (fw + GAP);
      s.add(s.comp(x, fy, fw, fh));
      const parts = [s.icon(FACT_ICONS[i] as string, x + inner + 1, fy + 17, 20, c.accent_ink)];
      parts.push(...lines.map((line, k) => s.text(x + inner + 2, fy + 58 + k * lh, line, size, 500)));
      s.add(s.g(...parts, { cls: s.show(0.3 + i * 0.15, { dy: 6, dur: 0.5 }) }));
    }
    s.h = fy + fh + PAD;
  }
  return s;
}

export const SCENES: Record<string, SceneBuilder> = { privacy: build };
