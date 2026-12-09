/**
 * Hero: an ordinary README tidies itself into a bento tray. "Todo en su lugar."
 *
 * For the first seconds the scene is drawn in GitHub's own typography, at native size, as the plain README this could
 * have been. Then every line goes to its place: the tray appears, compartment by compartment, and the ume lands last,
 * like in the app's loader.
 */

import { pyFixed } from "../../lib/pyformat";
import { type Ctx, GAP, type Key, PAD, range, Scene, type SceneBuilder } from "../kit";

export const THEMED = true;

const T = {
  en: {
    title: "Bento: your private cloud, with no storage limit, kept in your Telegram.",
    desc:
      "What looks like a plain README tidies itself into a bento tray: photos and files, encrypted on " +
      "your device, kept in your own Telegram, in order on Windows, macOS, Linux and Android.",
    headline: "Your private cloud, with no storage limit, kept in your Telegram.",
    sub:
      "Bento backs up your photos and files to your own Telegram account, encrypted before they leave " +
      "your device, and keeps them in order on all your devices.",
    chips: "Free and open source|No bots|No Bento servers",
    photos: "Photos",
    backed: "Backed up",
    cipher: "Encrypted on your device",
    telegram: "Kept in your own Telegram",
    telegram_sub: "Three private channels that only you can open.",
    devices: "In order on every device",
    devices_sub: "Windows, macOS, Linux and Android.",
    agents: "Built for AI agents too",
    install: "Install",
    b1: "Photos and videos from your phone, backed up automatically",
    b2: "Everything encrypted with AES-256-GCM before it is uploaded",
    b3: "Stored in three private channels of your own Telegram account",
    b4: "The same library on Windows, macOS, Linux and Android",
  },
  es: {
    title: "Bento: tu nube privada, sin límite de espacio, guardada en tu Telegram.",
    desc:
      "Lo que parece un README corriente se ordena solo en una bandeja bento: fotos y archivos, cifrados " +
      "en tu equipo, guardados en tu propio Telegram y en orden en Windows, macOS, Linux y Android.",
    headline: "Tu nube privada, sin límite de espacio, guardada en tu Telegram.",
    sub:
      "Bento respalda tus fotos y archivos en tu propia cuenta de Telegram, cifrados antes de salir de tu " +
      "equipo, y los mantiene en orden en todos tus dispositivos.",
    chips: "Libre y de código abierto|Sin bots|Sin servidores de Bento",
    photos: "Fotos",
    backed: "Respaldadas",
    cipher: "Cifrado en tu equipo",
    telegram: "Guardado en tu propio Telegram",
    telegram_sub: "Tres canales privados que solo tú puedes abrir.",
    devices: "En orden en todos tus equipos",
    devices_sub: "Windows, macOS, Linux y Android.",
    agents: "También para agentes de IA",
    install: "Instalar",
    b1: "Fotos y videos del teléfono, respaldados automáticamente",
    b2: "Todo cifrado con AES-256-GCM antes de subirse",
    b3: "Guardado en tres canales privados de tu propia cuenta de Telegram",
    b4: "La misma biblioteca en Windows, macOS, Linux y Android",
  },
};

const CYCLE = 30.0;
const TIDY = 2.8; // the moment the plain README starts going to its place
const COMMAND = "curl -fsSL https://raw.githubusercontent.com/invrnt/bento/main/scripts/install/install.sh | sh";

type Box = [number, number, number, number];

function hexRows(count: number, groups: number): string[] {
  const rows: string[] = [];
  for (const row of range(count)) {
    const cells: string[] = [];
    for (const col of range(groups)) {
      const value = Math.sin((row % (count - 2)) * 12.9898 + col * 78.233) * 43758.5453;
      cells.push((Math.trunc((value - Math.trunc(value)) * 65535) & 0xffff).toString(16).padStart(4, "0"));
    }
    rows.push(cells.join(" "));
  }
  return rows;
}

function build(ctx: Ctx): Scene {
  const t = ctx.pick(T);
  const m = ctx.mobile;
  const s = new Scene(ctx, 0, { title: t.title, desc: t.desc, cycle: CYCLE });
  const c = s.c;
  const w = s.w;

  // --- final layout: the tray -------------------------------------------------------------
  const pad = m ? 20 : 28;
  const aW = m ? w : 546;
  const [headSize, headLh] = m ? [25, 31] : [33, 40];
  const [subSize, subLh] = m ? [14, 21] : [15, 23];
  const head = s.wrap(t.headline, headSize, aW - pad * 2, 600);
  const sub = s.wrap(t.sub, subSize, aW - pad * 2 - (m ? 0 : 16));
  const headY = PAD + (m ? 84 : 108);
  const subY = headY + (head.length - 1) * headLh + (m ? 30 : 36);
  const chipsY = subY + (sub.length - 1) * subLh + (m ? 22 : 26);
  const chipRows: [string, number][][] = [[]];
  let row = 0;
  let used = 0.0;
  for (const label of t.chips.split("|")) {
    const width = s.chip(0, 0, label, 12)[1];
    if (used && used + width > aW - pad * 2) {
      chipRows.push([]);
      row += 1;
      used = 0.0;
    }
    (chipRows[row] as [string, number][]).push([label, used]);
    used += width + 6;
  }
  let aH = chipsY + chipRows.length * 30 + (pad - 8) - PAD;
  if (!m) aH = Math.max(aH, 324);

  let boxes: Record<string, Box>;
  if (m) {
    const half = (w - GAP) / 2;
    const row2 = PAD + aH + GAP;
    const row3 = row2 + 136 + GAP;
    const need = (title: string, body: string): number => {
      const linesT = s.wrap(title, 13, half - 32, 600).length;
      return 62 + linesT * 17 + 1 + s.wrap(body, 11.5, half - 32).length * 16.5 + 6;
    };
    const h3 = Math.max(need(t.telegram, t.telegram_sub), need(t.devices, t.devices_sub));
    boxes = {
      a: [0, PAD, w, aH],
      b: [0, row2, half, 136],
      c: [half + GAP, row2, half, 136],
      d: [0, row3, half, h3],
      e: [half + GAP, row3, half, h3],
    };
    s.h = row3 + h3 + PAD;
  } else {
    const right = aW + GAP;
    const rightW = w - aW - GAP;
    const row2 = PAD + aH + GAP;
    boxes = {
      a: [0, PAD, aW, aH],
      b: [right, PAD, rightW, aH - 120 - GAP],
      c: [right, PAD + aH - 120, rightW, 120],
      d: [0, row2, 273, 128],
      e: [273 + GAP, row2, aW - 273 - GAP, 128],
      f: [right, row2, rightW, 128],
    };
    s.h = row2 + 128 + PAD;
  }
  const box = (key: string) => boxes[key] as Box;
  const appear: Record<string, string> = Object.fromEntries(
    Object.keys(boxes).map((key, i) => [key, s.show(TIDY + 0.28 + i * 0.08, { dy: 10, dur: 0.6 })]),
  );

  // A: brand, promise
  const [ax, ay] = box("a");
  const logo = m ? 26 : 30;
  const ume = s.track(
    [
      [0, { transform: "scale(0)" }],
      [TIDY + 1.9, { transform: "scale(0)" }],
      [TIDY + 2.2, { transform: "scale(1.35)" }],
      [TIDY + 2.5, { transform: "scale(1)" }],
      [CYCLE, { transform: "scale(1)" }],
    ],
    { origin: "center" },
  );
  const k = logo / 32;
  const partA = [
    s.comp(...box("a")),
    s.logo(ax + pad, ay + pad - 4, logo, { ume: false }),
    s.circle(ax + pad + 22.25 * k, ay + pad - 4 + 22 * k, 2.75 * k, c.shu, { cls: ume }),
    s.text(ax + pad + logo + 10, ay + pad - 4 + logo * 0.74, "Bento", logo * 0.74, 600, { spacing: -0.03 }),
  ];
  head.forEach((line, i) => {
    partA.push(s.text(ax + pad, headY + i * headLh, line, headSize, 600));
  });
  sub.forEach((line, i) => {
    partA.push(s.text(ax + pad, subY + i * subLh, line, subSize, 400, c.muted));
  });
  chipRows.forEach((labels, r) => {
    for (const [label, offset] of labels) {
      partA.push(s.chip(ax + pad + offset, chipsY + r * 30, label, 12, c.muted, c.card, c.line)[0]);
    }
  });
  s.add(s.g(...partA, { cls: appear.a }));

  // B: photos
  const [bx, by, bw, bh] = box("b");
  const inner = m ? 14 : 16;
  const partB = [s.comp(bx, by, bw, bh), s.text(bx + inner + 2, by + 27, t.photos, 13, 600)];
  if (!m) {
    const [chip, chipW] = s.chip(0, 0, t.backed, 11.5, c.success_ink, c.success_soft, { h: 22, pad: 9 });
    partB.push(s.at(bx + bw - inner - chipW, by + 11, chip));
  }
  const [cols, rows] = m ? [2, 2] : [3, 2];
  const gridY = by + 40;
  const tileW = (bw - inner * 2 - (cols - 1) * 6) / cols;
  const tileH = (bh - 40 - inner - (rows - 1) * 6) / rows;
  for (const i of range(cols * rows)) {
    const col = i % cols;
    const r = Math.floor(i / cols);
    const tile = s.photo(bx + inner + col * (tileW + 6), gridY + r * (tileH + 6), tileW, tileH, i, 8);
    partB.push(s.g(tile, { cls: s.show(TIDY + 1.2 + i * 0.12, { dy: 5, dur: 0.45 }) }));
  }
  s.add(s.g(...partB, { cls: appear.b }));

  // C: encryption
  const [cx, cy, cw, ch] = box("c");
  const partC = [s.comp(cx, cy, cw, ch), s.icon("lock", cx + inner + 2, cy + 15, 17, c.accent_ink)];
  const titleLines = s.wrap(t.cipher, m ? 13 : 14, cw - inner * 2 - (m ? 0 : 26), 600);
  titleLines.forEach((line, i) => {
    const x = cx + inner + 2 + (m ? 0 : 25);
    const y = cy + (m ? 54 : 29) + i * 17;
    partC.push(s.text(x, y, line, m ? 13 : 14, 600));
  });
  const wellY = cy + (m ? 58 + titleLines.length * 17 - 8 : 46);
  const wellH = cy + ch - inner - wellY;
  partC.push(s.rect(cx + inner, wellY, cw - inner * 2, wellH, 9, c.well));
  const hexSize = 11;
  const hexLh = 17;
  const groups = Math.floor((cw - inner * 2 - 20) / s.width("0000 ", hexSize, 400, "mono"));
  const visible = Math.max(1, Math.floor((wellH - 10) / hexLh));
  const lines = hexRows(6 + visible, groups);
  const ticker = s.loop(
    { 0: { transform: "translate(0,0)" }, 100: { transform: `translate(0,-${6 * hexLh}px)` } },
    7.2,
    { ease: "steps(6,end)" },
  );
  const top = wellY + (wellH - visible * hexLh) / 2;
  const clip = s.clip(cx + inner, top, cw - inner * 2, visible * hexLh);
  const rowsMarkup = lines
    .map((line, i) => s.text(cx + inner + 10, top + 12.5 + i * hexLh, line, hexSize, 400, c.faint, { font: "mono" }))
    .join("");
  partC.push(s.g(s.g(rowsMarkup, { cls: ticker }), { extra: `clip-path="url(#${clip})"` }));
  if (!m) {
    const [chip, chipW] = s.chip(0, 0, "AES-256-GCM", 10.5, c.accent_ink, c.card, c.line, {
      h: 20,
      pad: 8,
      font: "mono",
    });
    partC.push(s.at(cx + cw - inner - chipW - 7, wellY + wellH - 27, chip));
  }
  s.add(s.g(...partC, { cls: appear.c }));

  const tile = (key: string, iconMarkup: string, title: string, body: string): void => {
    const [x, y, bw_] = box(key);
    const bh_ = box(key)[3];
    const [size, bodySize] = m ? [13, 11.5] : [15, 13];
    const parts = [s.comp(x, y, bw_, bh_), iconMarkup];
    let ty = y + (m ? 62 : 60);
    for (const line of s.wrap(title, size, bw_ - inner * 2 - 4, 600)) {
      parts.push(s.text(x + inner + 2, ty, line, size, 600));
      ty += size + 4;
    }
    ty += 1;
    for (const line of s.wrap(body, bodySize, bw_ - inner * 2 - 4)) {
      parts.push(s.text(x + inner + 2, ty, line, bodySize, 400, c.muted));
      ty += bodySize + 5;
    }
    s.add(s.g(...parts, { cls: appear[key] }));
  };

  // D: Telegram
  const [dx, dy] = box("d");
  const fly = s.loop(
    {
      0: { transform: "translate(0,0)" },
      50: { transform: "translate(5px,-5px)" },
      100: { transform: "translate(0,0)" },
    },
    3.6,
  );
  const plane = s.g(s.icon("send", dx + inner + 2, dy + 18, 21, c.accent_ink), { cls: fly });
  tile("d", plane, t.telegram, t.telegram_sub);

  // E: devices
  const [ex, ey] = box("e");
  const ix = ex + inner + 2;
  const iy = ey + 17;
  let dots = "";
  for (const i of range(3)) {
    const travel = s.loop(
      {
        0: { transform: "translate(0,0)", opacity: 0 },
        20: { opacity: 1 },
        80: { opacity: 1 },
        100: { transform: "translate(26px,0)", opacity: 0 },
      },
      2.4,
      { ease: "linear", delay: i * 0.8 },
    );
    dots += s.circle(ix + 31, iy + 12, 1.8, c.accent, { cls: travel });
  }
  const devices = s.icon("laptop", ix, iy, 23, c.muted) + dots + s.icon("smartphone", ix + 64, iy + 1, 21, c.muted);
  tile("e", devices, t.devices, t.devices_sub);

  // F: agents (desktop only)
  if ("f" in boxes) {
    const [fx, fy, fw, fh] = box("f");
    const termY = fy + 44;
    const [typed, end] = s.typed(fx + inner + 26, termY + 25, "bento guide", TIDY + 3.2, { cps: 11, size: 12.5 });
    const reply = s.text(fx + inner + 12, termY + 46, '{"ok": true, "next": "bento ls"}', 11.5, 400, c.term_muted, {
      font: "mono",
    });
    s.add(
      s.g(
        s.comp(fx, fy, fw, fh),
        s.text(fx + inner + 2, fy + 29, t.agents, 14, 600),
        s.rect(fx + inner, termY, fw - inner * 2, fh - 44 - inner, 9, c.term),
        s.text(fx + inner + 12, termY + 25, "$", 12.5, 400, c.term_accent, { font: "mono" }),
        typed,
        s.g(reply, { cls: s.show(end + 0.5, { dy: 3, dur: 0.3 }) }),
        { cls: appear.f },
      ),
    );
  }

  // --- before: the plain README, in GitHub's own type --------------------------------------
  const centre = (key: string): [number, number] => {
    const [x, y, bw_, bh_] = box(key);
    return [x + bw_ / 2, y + bh_ / 2];
  };

  const pieces: [string, number, number, string][] = []; // markup, centre x, centre y, target box
  const piece = (markup: string, y: number, target: string, x: number | null = null): void => {
    pieces.push([markup, x === null ? w / 4 : x, y, target]);
  };
  const rule = (y: number): string => s.rect(0, y, w, 1, 0, c.gh_border, { extra: 'opacity=".7"' });

  let y = 38.0;
  piece(s.text(0, y, "Bento", 32, 600, c.gh_fg, { font: "gh", spacing: 0 }) + rule(y + 15), y, "a");
  y += 36;
  let badges = "";
  let bx_ = 0.0;
  for (const [label, value, color] of [
    ["license", "AGPL-3.0-only", "#007ec6"],
    ["versioning", "SemVer 2.0.0", "#007ec6"],
  ] as const) {
    const lw = s.width(label, 11, 400, "gh") + 12;
    const vw = s.width(value, 11, 400, "gh") + 12;
    if (bx_ + lw + vw > w) break;
    badges +=
      s.rect(bx_, y - 14, lw + 4, 20, 3, "#555") +
      s.rect(bx_ + lw, y - 14, vw, 20, 3, color) +
      s.rect(bx_ + lw - 2, y - 14, 6, 20, 0, color) +
      s.text(bx_ + 6, y, label, 11, 400, "#fff", { font: "gh", spacing: 0 }) +
      s.text(bx_ + lw + 6, y, value, 11, 400, "#fff", { font: "gh", spacing: 0 });
    bx_ += lw + vw + 5;
  }
  piece(badges, y, "a");
  y += 38;
  for (const line of s.wrap(t.headline, 16, w * 0.95, 600, "gh")) {
    piece(s.text(0, y, line, 16, 600, c.gh_fg, { font: "gh", spacing: 0 }), y, "a");
    y += 24;
  }
  y += 16;
  for (const line of s.wrap(t.sub, 16, w * 0.95, 400, "gh")) {
    piece(s.text(0, y, line, 16, 400, c.gh_fg, { font: "gh", spacing: 0 }), y, "a");
    y += 24;
  }
  y += 22;
  piece(
    s.text(0, y, t.install, 24, 600, c.gh_fg, { font: "gh", spacing: 0 }) + rule(y + 11),
    y,
    "f" in boxes ? "f" : "d",
  );
  y += 28;
  const code = s.fit(COMMAND, 13.6, w - 32, 400, "mono");
  piece(
    s.rect(0, y, w, 51, 6, c.gh_code) + s.text(16, y + 30, code, 13.6, 400, c.gh_fg, { font: "mono" }),
    y + 25,
    "f" in boxes ? "f" : "e",
    w / 2,
  );
  y += 51 + 28;
  for (const [key, target] of [
    ["b1", "b"],
    ["b2", "c"],
    ["b3", "d"],
    ["b4", "e"],
  ] as const) {
    const lines = s.wrap(t[key], 16, (w - 32) * 0.95, 400, "gh");
    if (y + (lines.length - 1) * 24 > s.h - 8) break;
    let markup = s.circle(11, y - 5.5, 2.6, c.gh_fg);
    lines.forEach((line, i) => {
      markup += s.text(32, y + i * 24, line, 16, 400, c.gh_fg, { font: "gh", spacing: 0 });
    });
    piece(markup, y, target);
    y += lines.length * 24 + 4;
  }

  pieces.forEach(([markup, px, py, target], i) => {
    const [tx, ty] = centre(target);
    const start = TIDY + i * 0.045;
    const move = `translate(${pyFixed((tx - px) * 0.45, 1)}px,${pyFixed((ty - py) * 0.45, 1)}px) scale(.92)`;
    const rest = { opacity: 1, transform: "translate(0,0) scale(1)" };
    const keys: Key[] = [
      [0, { opacity: 0, transform: "translate(0,0) scale(1)" }],
      [0.5, rest],
      [start, rest, "cubic-bezier(.4,0,.6,1)"],
      [start + 0.5, { opacity: 0, transform: move }],
      [CYCLE, { opacity: 0, transform: move }],
    ];
    const cls = s.track(keys, { base: { opacity: 0 }, origin: "center" });
    s.add(s.g(markup, { cls }));
  });
  return s;
}

export const SCENES: Record<string, SceneBuilder> = { hero: build };
