/**
 * Contribute: the open-source section and the page's closing. "Open the box."
 *
 * The architecture is drawn as a small bento box whose cells fill in and light up one after another, the two
 * commands a contributor needs are typed in a terminal well, and the page closes with the mark and its ume.
 */

import { pyFixed } from "../../lib/pyformat";
import { type Ctx, GAP, len, PAD, Scene, type SceneBuilder } from "../kit";

export const THEMED = true;

const T: Record<"en" | "es", Record<string, string>> = {
  en: {
    title: "Bento is free software: open the box.",
    desc:
      "Bento is free software under AGPL-3.0. One Rust engine runs the API and the worker on every " +
      "device, with a React interface, an Electron host, an Android app and a stateless pairing relay; your own " +
      "Telegram keeps the encrypted blobs and the sync log. Start with make setup && make up and " +
      "scripts/local-ci.sh --light. Everything in its place.",
    eyebrow: "Open source",
    heading: "Open the box",
    free: "Free software, AGPL-3.0",
    free_body:
      "Use it, study it, change it and share it. If you distribute a modified version or offer it " +
      "as a network service, publish its code under the same license.",
    arch: "One engine, every device",
    package: "Rust engine",
    api: "axum, local only",
    worker: "backup, sync, OCR",
    web: "React interface",
    desktop: "Electron host",
    android: "Kotlin + Compose",
    relay: "pairing only, stateless",
    telegram: "your Telegram",
    telegram_sub: "encrypted blobs and sync log",
    start: "Start here",
    start_body: "Small, focused pull requests. Tests in the same change. Every pull request gets automatic checks.",
    closing: "Everything in its place.",
  },
  es: {
    title: "Bento es software libre: abre la caja.",
    desc:
      "Bento es software libre bajo AGPL-3.0. Un solo motor en Rust ejecuta la API y el worker en " +
      "todos tus equipos, con una interfaz React, un anfitrión Electron, una app para Android y un relay de " +
      "emparejamiento sin estado; tu propio Telegram guarda los blobs cifrados y el registro de sync. Empieza " +
      "con make setup && make up y scripts/local-ci.sh --light. Todo en su lugar.",
    eyebrow: "Código abierto",
    heading: "Abre la caja",
    free: "Software libre, AGPL-3.0",
    free_body:
      "Úsalo, estúdialo, modifícalo y compártelo. Si distribuyes una versión modificada o la " +
      "ofreces como servicio en red, publica su código bajo la misma licencia.",
    arch: "Un solo motor, todos tus equipos",
    package: "motor en Rust",
    api: "axum, solo local",
    worker: "respaldo, sync, OCR",
    web: "interfaz React",
    desktop: "anfitrión Electron",
    android: "Kotlin + Compose",
    relay: "solo emparejar, sin estado",
    telegram: "tu Telegram",
    telegram_sub: "blobs cifrados y registro de sync",
    start: "Empieza aquí",
    start_body:
      "Pull requests pequeños y enfocados. Pruebas en el mismo cambio. Cada pull request recibe " +
      "revisiones automáticas.",
    closing: "Todo en su lugar.",
  },
};

const CYCLE = 20.0;
const OUT = CYCLE - 0.7; // everything that animates lets go here, so the loop restarts clean
const FILL = 0.3; // the box's cells fill in
const LIGHT = 2.2; // then light up one after another
const TYPE = 8.8; // then the commands are typed
const UME = 13.2; // and the ume lands last
const STACK = ["Rust", "axum", "SQLite", "React", "Electron", "Kotlin", "Compose", "Cloudflare Workers"];
const COMMANDS = ["make setup && make up", "scripts/local-ci.sh --light"];

type Box = [number, number, number, number];
type Stop = [number, number, number, number, number];

function build(ctx: Ctx): Scene {
  const t = ctx.pick(T);
  const m = ctx.mobile;
  const s = new Scene(ctx, 0, { title: t.title as string, desc: t.desc, cycle: CYCLE });
  const c = s.c;
  const w = s.w;
  const [head, top] = s.heading(t.eyebrow as string, t.heading as string);
  s.add(head);

  const pad = m ? 16 : 20;
  const titleSize = m ? 14 : 15;
  const [bodySize, bodyLh] = m ? [12, 18] : [13, 19];
  const titleDy = pad + 13; // first baseline inside a compartment
  const bodyDy = titleDy + (m ? 24 : 26);

  // --- measure ----------------------------------------------------------------------------
  const aW = m ? w : 330;
  const aInner = aW - pad * 2;
  const freeBody = s.wrap(t.free_body as string, bodySize, aInner);
  let chipsDy = bodyDy + (freeBody.length - 1) * bodyLh + 18;
  const chipRows: [string, number][][] = [[]];
  let used = 0.0;
  for (const label of STACK) {
    const width = s.chip(0, 0, label, 11.5)[1];
    if (used && used + width > aInner) {
      chipRows.push([]);
      used = 0.0;
    }
    (chipRows[chipRows.length - 1] as [string, number][]).push([label, used]);
    used += width + 6;
  }
  const aNeed = chipsDy + chipRows.length * 30 - 6 + pad;

  const bW = m ? w : 500;
  const boxW = bW - pad * 2;
  const strip = 18; // the package label above api and worker
  const leftH = m ? 36 : 54;
  const innerH = strip + leftH * 2 + 6;
  const rightH = (innerH - 6) / 2;
  const boxDy = titleDy + 17;
  const boxH = innerH + 12;
  const conn = m ? 22 : 26;
  const tileH = m ? 52 : 44;
  const bNeed = boxDy + boxH + conn + tileH + pad;

  let aBox: Box;
  let bBox: Box;
  if (m) {
    aBox = [0, top, w, aNeed];
    bBox = [0, top + aNeed + GAP, w, bNeed];
  } else {
    const rowH = Math.max(aNeed, bNeed);
    aBox = [0, top, aW, rowH];
    bBox = [aW + GAP, top, bW, rowH];
  }
  const startY = bBox[1] + bBox[3] + GAP;

  // --- A: free software -------------------------------------------------------------------
  const [ax, ay, , ah] = aBox;
  chipsDy += ah - aNeed; // the chips rest on the floor of the compartment
  const partA = [
    s.comp(...aBox),
    s.icon("scale", ax + pad, ay + titleDy - 13.5, 17, c.accent_ink),
    s.text(ax + pad + 25, ay + titleDy, t.free, titleSize, 600),
  ];
  freeBody.forEach((line, i) => {
    partA.push(s.text(ax + pad, ay + bodyDy + i * bodyLh, line, bodySize, 400, c.muted));
  });
  chipRows.forEach((labels, r) => {
    for (const [label, offset] of labels) {
      const x = ax + pad + offset;
      const y = ay + chipsDy + r * 30;
      partA.push(s.chip(x, y, label, 11.5, c.muted, c.card, c.line)[0]);
    }
  });
  s.add(...partA);

  // --- B: the architecture as a bento box -------------------------------------------------
  const [bx, by, , bh] = bBox;
  const boxX = bx + pad;
  const tileY = by + bh - pad - tileH;
  const boxY = tileY - conn - boxH;
  s.add(s.comp(...bBox), s.text(bx + pad, by + titleDy, t.arch, titleSize, 600), s.card(boxX, boxY, boxW, boxH, 14));
  const lx = boxX + 6;
  const cy0 = boxY + 6;
  const lw = m ? 104 : 142;
  const rx = lx + lw + 6;
  const rw = boxW - 12 - lw - 6;
  const half = (rw - 6) / 2;
  const androidW = m ? half : 126;
  const row2 = cy0 + rightH + 6;
  const cells: [string, number, number, number, number][] = [
    ["api", lx, cy0 + strip, lw, leftH],
    ["worker", lx, cy0 + strip + leftH + 6, lw, leftH],
    ["web", rx, cy0, half, rightH],
    ["desktop", rx + half + 6, cy0, half, rightH],
    ["android", rx, row2, androidW, rightH],
    ["relay", rx + androidW + 6, row2, rw - androidW - 6, rightH],
  ];
  const labelW = s.width(t.package as string, 11, 500, "mono");
  s.add(s.text(lx + 4, cy0 + 11.5, t.package, 11, 500, c.faint, { font: "mono" }));
  if (lw - labelW > 40) s.add(s.line(lx + 4 + labelW + 8, cy0 + 8, lx + lw - 4, cy0 + 8, c.line_strong));
  cells.forEach(([name, x, y, cw, ch], i) => {
    const litAt = LIGHT + i * 1.0;
    const lit = s.track(
      [
        [0, { opacity: 0 }],
        [litAt, { opacity: 0 }, "ease-out"],
        [litAt + 0.35, { opacity: 1 }],
        [litAt + 0.95, { opacity: 1 }, "ease-in"],
        [litAt + 1.4, { opacity: 0 }],
        [CYCLE, { opacity: 0 }],
      ],
      { base: { opacity: 0 } },
    );
    const glow = s.rect(x + 0.5, y + 0.5, cw - 1, ch - 1, 10, c.accent_soft, c.accent, 1, {
      extra: 'stroke-opacity=".5"',
    });
    const parts = [s.rect(x, y, cw, ch, 10, c.well), s.g(glow, { cls: lit })];
    if (m) {
      parts.push(s.text(x + 10, y + ch / 2 + 4, name, 11.5, 500, { font: "mono" }));
    } else {
      parts.push(s.text(x + 11, y + ch / 2 - 3, name, 11.5, 500, { font: "mono" }));
      parts.push(s.text(x + 11, y + ch / 2 + 14, t[name], 11.5, 400, c.muted));
    }
    s.add(s.g(...parts, { cls: s.show(FILL + i * 0.15, OUT, { dy: 4, dur: 0.45 }) }));
  });

  // your Telegram, reached only by the package: dots travel both ways along a dashed line
  const linkX = lx + lw / 2;
  const linkY1 = boxY + boxH + 3;
  const linkY2 = tileY - 3;
  const travel = linkY2 - linkY1;
  s.add(s.line(linkX, linkY1, linkX, linkY2, c.line_strong, 1.2, { extra: 'stroke-dasharray="1.5 4"' }));
  for (let i = 0; i < 4; i++) {
    const down = i % 2 === 0;
    const hop = s.loop(
      {
        0: { transform: "translate(0,0)", opacity: 0 },
        25: { opacity: 1 },
        75: { opacity: 1 },
        100: { transform: `translate(0,${pyFixed(down ? travel : -travel, 1)}px)`, opacity: 0 },
      },
      2.8,
      { ease: "linear", delay: i * 0.7 },
    );
    s.add(s.circle(linkX, down ? linkY1 : linkY2, 1.9, c.accent, { cls: hop }));
  }
  s.add(s.card(boxX, tileY, boxW, tileH, 12), s.icon("send", boxX + 14, tileY + (m ? 13 : 13.5), 17, c.accent_ink));
  if (m) {
    s.add(
      s.text(boxX + 42, tileY + 22, t.telegram, 12, 500),
      s.text(boxX + 42, tileY + 39, t.telegram_sub, 11, 400, c.muted),
    );
  } else {
    s.add(
      s.text(boxX + 42, tileY + 26.5, t.telegram, 12, 500),
      s.text(boxX + boxW - 16, tileY + 26.5, t.telegram_sub, 11.5, 400, c.muted, "end"),
    );
  }

  // --- Start here -------------------------------------------------------------------------
  const mono = m ? 11.5 : 12.5;
  const lineH = 20;
  const wellH = m ? 62 : 64;
  const wellW = m ? w - pad * 2 : 300;
  const startBody = s.wrap(t.start_body as string, bodySize, m ? w - pad * 2 : w - pad - 16 - wellW - 28);
  const bodyY = startY + titleDy + (m ? 22 : 23);
  const lastY = bodyY + (startBody.length - 1) * bodyLh;
  let wellX: number;
  let wellY: number;
  let startH: number;
  if (m) {
    wellX = pad;
    wellY = lastY + 16;
    startH = wellY + wellH + pad - startY;
  } else {
    startH = Math.max(96, lastY + pad + 1 - startY);
    wellX = w - 16 - wellW;
    wellY = startY + (startH - wellH) / 2;
  }
  s.add(
    s.comp(0, startY, w, startH),
    s.text(pad, startY + titleDy, t.start, titleSize, 600),
    ...startBody.map((line, i) => s.text(pad, bodyY + i * bodyLh, line, bodySize, 400, c.muted)),
    s.rect(wellX, wellY, wellW, wellH, 10, c.term),
  );
  const promptX = wellX + 14;
  const textX = promptX + s.width("$ ", mono, 400, "mono");
  const firstY = wellY + (m ? 26 : 27);
  let at = TYPE;
  const stops: Stop[] = [];
  COMMANDS.forEach((command, i) => {
    const y = firstY + i * lineH;
    const [typed, end] = s.typed(textX, y, command, at, { cps: 15, size: mono, out: OUT, caret: false });
    s.add(s.text(promptX, y, "$", mono, 400, c.term_accent, { font: "mono" }), typed);
    stops.push([at, end, s.width(command, mono, 400, "mono"), i * lineH, len(command)]);
    at = end + 0.5;
  });
  s.add(caret(s, textX, firstY, mono, stops));

  // --- closing: the mark, with its ume ----------------------------------------------------
  const size = 36;
  const k = size / 32;
  const logoX = (w - size) / 2;
  const logoY = startY + startH + (m ? 24 : 28);
  const ume = s.track(
    [
      [0, { transform: "scale(0)", opacity: 1 }],
      [UME, { transform: "scale(0)", opacity: 1 }],
      [UME + 0.3, { transform: "scale(1.35)", opacity: 1 }],
      [UME + 0.6, { transform: "scale(1)", opacity: 1 }],
      [OUT, { transform: "scale(1)", opacity: 1 }, "ease-in"],
      [OUT + 0.4, { transform: "scale(1)", opacity: 0 }],
      [CYCLE, { transform: "scale(0)", opacity: 0 }],
    ],
    { origin: "center" },
  );
  s.add(
    s.logo(logoX, logoY, size, { ume: false }),
    s.circle(logoX + 22.25 * k, logoY + 22 * k, 2.75 * k, c.shu, { cls: ume }),
    s.text(w / 2, logoY + size + 28, t.closing, 15, 600, { anchor: "middle" }),
  );
  s.h = logoY + size + 28 + 12 + PAD;
  return s;
}

/**
 * One block caret that follows the typing across several `typed` lines (the kit's caret is per line).
 *
 * `stops` holds, per line: start time, end time, text width, y offset and character count.
 */
function caret(s: Scene, x: number, y: number, size: number, stops: Stop[]): string {
  const hold = "steps(1,end)";
  const keys: Parameters<Scene["track"]>[0] = [[0, { transform: "translate(0,0)", opacity: 0 }, hold]];
  stops.forEach(([t0, end, width, dy, count], i) => {
    if (i === 0) keys.push([t0 - 0.6, { transform: "translate(0,0)", opacity: 1 }, hold]);
    keys.push([t0, { transform: `translate(0,${pyFixed(dy, 1)}px)`, opacity: 1 }, `steps(${count},end)`]);
    keys.push([end, { transform: `translate(${pyFixed(width, 2)}px,${pyFixed(dy, 1)}px)`, opacity: 1 }, hold]);
  });
  keys.push([OUT, { transform: "translate(0,0)", opacity: 0 }, hold]);
  keys.push([s.cycle, { transform: "translate(0,0)", opacity: 0 }]);
  const follow = s.track(keys, { base: { opacity: 0 } });
  const blink = s.loop({ 0: { opacity: 1 }, 50: { opacity: 1 }, 51: { opacity: 0 }, 100: { opacity: 0 } }, 1.1);
  const bar = s.rect(x + 1, y - size * 0.86, size * 0.52, size * 1.08, 1, s.c.term_fg, { cls: blink });
  return s.g(bar, { cls: follow });
}

export const SCENES: Record<string, SceneBuilder> = { contribute: build };
