/**
 * Limits: the honest part, said plainly. Four calm compartments and one line about Telegram.
 *
 * The most readable scene of the page: comfortable text, generous spacing and almost no motion. Amber appears only in
 * the small icon badges; everything else is ink on the tray.
 */

import { type Ctx, GAP, PAD, Scene, type SceneBuilder } from "../kit";

export const THEMED = true;

const T: Record<"en" | "es", Record<string, string>> = {
  en: {
    eyebrow: "Limits",
    heading: "No fine print",
    title: "Limits of Bento, with no fine print.",
    desc:
      "Four honest statements. “No storage limit” is not a contract: Telegram can change its terms. " +
      "Keep your recovery kit: without it and your devices nobody can open your cloud. There is no iPhone app, " +
      "no public links and no shared family clouds yet. Bento is one copy: keep another of what is " +
      "irreplaceable. Bento uses the Telegram API and is not affiliated with Telegram.",
    t1: "“No storage limit” is not a contract",
    b1:
      "It means Telegram does not announce a total limit for its cloud today. Telegram can change its " +
      "terms, limit speed or restrict accounts, and it deletes accounts that stay inactive for too long.",
    t2: "Keep your recovery kit",
    b2: "If you lose all your devices and also the recovery kit, nobody can open your cloud again. Not even us.",
    t3: "Not here yet",
    b3: "There is no iPhone app, no public links and no shared family clouds yet.",
    t4: "Keep another copy of what is irreplaceable",
    b4: "Bento is one copy. For anything you could not bear to lose, keep a second one somewhere else.",
    note: "Bento uses the Telegram API and is not affiliated with Telegram.",
  },
  es: {
    eyebrow: "Límites",
    heading: "Sin letra pequeña",
    title: "Límites de Bento, sin letra pequeña.",
    desc:
      "Cuatro afirmaciones honestas. «Sin límite de espacio» no es un contrato: Telegram puede cambiar " +
      "sus condiciones. Guarda tu kit de recuperación: sin él y sin tus equipos nadie puede abrir tu nube. Aún " +
      "no hay app para iPhone, enlaces públicos ni nubes compartidas en familia. Bento es una copia: conserva " +
      "otra de lo irreemplazable. Bento usa la API de Telegram y no está afiliado a Telegram.",
    t1: "«Sin límite de espacio» no es un contrato",
    b1:
      "Significa que Telegram no anuncia hoy un límite total para su nube. Telegram puede cambiar sus " +
      "condiciones, limitar la velocidad o restringir cuentas, y elimina las cuentas que pasan demasiado " +
      "tiempo inactivas.",
    t2: "Guarda tu kit de recuperación",
    b2:
      "Si pierdes todos tus equipos y también el kit de recuperación, nadie puede volver a abrir tu nube. " +
      "Tampoco nosotros.",
    t3: "Todavía no",
    b3: "Aún no hay app para iPhone, enlaces públicos ni nubes compartidas en familia.",
    t4: "Conserva otra copia de lo irreemplazable",
    b4: "Bento es una copia. Para lo que no soportarías perder, guarda una segunda en otro lugar.",
    note: "Bento usa la API de Telegram y no está afiliado a Telegram.",
  },
};

const CYCLE = 20.0;
const BADGE = 34;
const ICONS = ["cloud", "key-round", "clock", "copy"];

/** Wrap like `Scene.wrap`, then narrow the measure while the line count holds, so no word is left alone. */
function balanced(s: Scene, value: string, size: number, maxW: number, floor = 0.6): string[] {
  let lines = s.wrap(value, size, maxW);
  let room = maxW - 4;
  while (room >= maxW * floor) {
    const tighter = s.wrap(value, size, room);
    if (tighter.length > lines.length) break;
    lines = tighter;
    room = room - 4;
  }
  return lines;
}

/** A clock face whose minute hand turns once per cycle (the kit's icon is a single static group). */
function clock(s: Scene, x: number, y: number, size: number, color: string): string {
  const k = size / 24;
  const cx = x + size / 2;
  const cy = y + size / 2;
  const turn = s.loop({ 0: { transform: "rotate(0deg)" }, 100: { transform: "rotate(360deg)" } }, CYCLE, {
    ease: "linear",
    origin: "center",
  });
  // The invisible circle makes the group's box the clock face, so the hand turns around its centre.
  const hand = s.g(s.circle(cx, cy, 6 * k), s.line(cx, cy, cx, cy - 6 * k, color, 1.6), { cls: turn });
  return s.circle(cx, cy, 10 * k, null, color, 1.6) + s.line(cx, cy, cx + 4 * k, cy + 2 * k, color, 1.6) + hand;
}

/** The amber badge of tile `index` with its icon and one slow ambient detail. */
function mark(s: Scene, index: number, x: number, y: number): string {
  const c = s.c;
  const size = 18;
  const ix = x + (BADGE - size) / 2;
  const iy = y + (BADGE - size) / 2;
  const still = { transform: "translate(0,0)" };
  let glyph: string;
  if (index === 0) {
    const drift = s.loop({ 0: still, 50: { transform: "translate(2px,0)" }, 100: still }, 10);
    glyph = s.g(s.icon(ICONS[0] as string, ix, iy, size, c.warning_ink), { cls: drift });
  } else if (index === 1) {
    const sway = s.loop(
      { 0: { transform: "rotate(0deg)" }, 50: { transform: "rotate(-8deg)" }, 100: { transform: "rotate(0deg)" } },
      10,
      { origin: "center" },
    );
    glyph = s.g(s.icon(ICONS[1] as string, ix, iy, size, c.warning_ink), { cls: sway });
  } else if (index === 2) {
    glyph = clock(s, ix, iy, size, c.warning_ink as string);
  } else {
    const lift = s.loop({ 0: still, 50: { transform: "translate(0,-1.5px)" }, 100: still }, 10);
    glyph = s.g(s.icon(ICONS[3] as string, ix, iy, size, c.warning_ink), { cls: lift });
  }
  return s.rect(x, y, BADGE, BADGE, 10, c.warning_soft) + glyph;
}

function build(ctx: Ctx): Scene {
  const t = ctx.pick(T);
  const m = ctx.mobile;
  const s = new Scene(ctx, 0, { title: t.title as string, desc: t.desc, cycle: CYCLE });
  const c = s.c;
  const w = s.w;

  const [markup, top] = s.heading(t.eyebrow as string, t.heading as string);
  s.add(markup);

  const inset = m ? 16 : 20;
  const [titleSize, titleLh] = m ? [14, 18] : [15, 20];
  const [bodySize, bodyLh] = m ? [12.5, 18] : [13, 19];
  const tileW = m ? w : (w - GAP) / 2;
  const textDx = inset + BADGE + (m ? 12 : 14); // where the text column starts, from the tile's left edge
  const titleW = tileW - textDx - inset;
  const bodyDx = m ? inset : textDx;
  const bodyW = tileW - bodyDx - inset;

  const tiles: [string[], string[], number, number, number][] = [];
  for (let i = 0; i < 4; i++) {
    const title = s.wrap(t[`t${i + 1}`] as string, titleSize, titleW, 600);
    let body = s.wrap(t[`b${i + 1}`] as string, bodySize, bodyW);
    // a lone last word: rebalance this paragraph a little
    if (!(body[body.length - 1] as string).includes(" "))
      body = balanced(s, t[`b${i + 1}`] as string, bodySize, bodyW, 0.85);
    // Title block centred on the badge; offsets are from the tile's top edge.
    const titleY = inset + BADGE / 2 - ((title.length - 1) * titleLh) / 2 + titleSize * 0.36;
    const titleEnd = titleY + (title.length - 1) * titleLh;
    const bodyY = m ? Math.max(inset + BADGE, titleEnd + 5) + 22 : titleEnd + 25;
    const height = bodyY + (body.length - 1) * bodyLh + inset;
    tiles.push([title, body, titleY, bodyY, height]);
  }

  const boxes: [number, number, number, number][] = [];
  let y = top;
  if (m) {
    for (const tile of tiles) {
      boxes.push([0, y, tileW, tile[4]]);
      y += tile[4] + GAP;
    }
  } else {
    for (let row = 0; row < 2; row++) {
      const height = Math.max((tiles[row * 2] as (typeof tiles)[0])[4], (tiles[row * 2 + 1] as (typeof tiles)[0])[4]);
      boxes.push([0, y, tileW, height]);
      boxes.push([tileW + GAP, y, tileW, height]);
      y += height + GAP;
    }
  }
  const gridEnd = y - GAP;

  boxes.forEach(([x, by, bw, bh], i) => {
    const [title, body, titleY, bodyY] = tiles[i] as (typeof tiles)[0];
    const parts = [mark(s, i, x + inset, by + inset)];
    title.forEach((line, j) => {
      parts.push(s.text(x + textDx, by + titleY + j * titleLh, line, titleSize, 600));
    });
    body.forEach((line, j) => {
      parts.push(s.text(x + bodyDx, by + bodyY + j * bodyLh, line, bodySize, 400, c.muted));
    });
    s.add(s.comp(x, by, bw, bh), s.g(...parts, { cls: s.show(0.3 + i * 0.14, { dy: 6, dur: 0.55 }) }));
  });

  const note = balanced(s, t.note as string, 12.5, w - 16);
  const noteY = gridEnd + 25;
  const lines = note.map((line, j) => s.text(w / 2, noteY + j * 18, line, 12.5, 400, c.muted, "middle")).join("");
  s.add(s.g(lines, { cls: s.show(0.3 + 4 * 0.14, { dy: 4, dur: 0.55 }) }));
  s.h = noteY + (note.length - 1) * 18 + 6 + PAD;
  return s;
}

export const SCENES: Record<string, SceneBuilder> = { limits: build };
