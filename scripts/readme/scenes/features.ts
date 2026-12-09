/**
 * Features ("Every day"): a bento grid of what you do with Bento, one small live illustration per tile.
 *
 * Every tile rests in its finished state and replays its own short story once per cycle, staggered so that
 * only one tile moves at a time.
 */

import { pySum } from "../../lib/pyformat";
import { type Ctx, type Font, GAP, ICONS, type Key, len, n, PAD, range, Scene, type SceneBuilder } from "../kit";

export const THEMED = true;

const T = {
  en: {
    title: "Every day with Bento: photos by date, search inside files, Telegram inbox, devices, trash, Android.",
    desc:
      "A grid of six tiles. Photos from phone and computer in one timeline grouped by month; search by " +
      "the text inside photos and PDFs, recognized on your computer; forward anything to the “Bento · Bandeja” " +
      "channel in Telegram; add a device with one code and four matching emojis; deleted items wait 30 days in " +
      "the trash; and Bento for Android with camera roll backup, sharing, free up space and fingerprint lock.",
    eyebrow: "Every day",
    heading: "Everything in its place",
    photos_t: "Your photos, by date",
    photos_b: "Phone and computer in one timeline, grouped by month. Lists use thumbnails, never the originals.",
    month: "August 2026",
    search_t: "Search the text inside photos and PDFs",
    search_b: "Text recognition runs on your computer. Optional search by meaning, also local.",
    query: "rental contract",
    pdf_name: "Rental contract.pdf",
    pdf_pre: "…this ",
    pdf_post: " begins on…",
    img_name: "Receipt photo.jpg",
    img_pre: "Paid: ",
    img_post: ", August",
    inbox_t: "Send it from Telegram",
    inbox_b: "Forward anything to “Bento · Bandeja” from your phone and it lands in your library.",
    inbox_file: "Invoice.pdf",
    device_t: "Add a device with one code",
    device_b: "Type the code on the new device and check that the four emojis match on both screens.",
    trash_t: "Deleting is not final",
    trash_b: "Everything waits 30 days in the trash before it is gone.",
    trash_file: "Notes.docx",
    days: "30 days",
    android_t: "Bento for Android",
    android_b:
      "Camera roll backup, share to Bento from any app, free up space with what is already safe, " +
      "fingerprint lock.",
    chips: "Backup|Share|Free up space|Lock",
  },
  es: {
    title:
      "Cada día con Bento: fotos por fecha, búsqueda dentro de los archivos, bandeja de Telegram, " +
      "equipos, papelera y Android.",
    desc:
      "Una cuadrícula de seis casillas. Fotos del teléfono y del computador en una sola línea de tiempo " +
      "agrupada por mes; búsqueda por el texto de tus fotos y PDF, reconocido en tu computador; reenvía lo que " +
      "sea al canal «Bento · Bandeja» de Telegram; añade un equipo con un código y cuatro emojis que coinciden; " +
      "lo borrado espera 30 días en la papelera; y Bento para Android con respaldo de la cámara, compartir, " +
      "liberar espacio y bloqueo con huella.",
    eyebrow: "Cada día",
    heading: "Todo en su lugar",
    photos_t: "Tus fotos, por fecha",
    photos_b:
      "Teléfono y computador en una sola línea de tiempo, agrupada por mes. Las listas usan " +
      "miniaturas, nunca los originales.",
    month: "Agosto de 2026",
    search_t: "Busca por el texto de tus fotos y PDF",
    search_b:
      "El reconocimiento de texto ocurre en tu computador. Búsqueda por significado opcional, " + "también local.",
    query: "contrato de arriendo",
    pdf_name: "Contrato de arriendo.pdf",
    pdf_pre: "…este ",
    pdf_post: " inicia el…",
    img_name: "Foto del recibo.jpg",
    img_pre: "Pago: ",
    img_post: ", agosto",
    inbox_t: "Mándalo desde Telegram",
    inbox_b: "Reenvía lo que sea a «Bento · Bandeja» desde tu móvil y aparece en tu biblioteca.",
    inbox_file: "Factura.pdf",
    device_t: "Añade un equipo con un código",
    device_b:
      "Escribe el código en el equipo nuevo y comprueba que los cuatro emojis coinciden en las dos " + "pantallas.",
    trash_t: "Borrar no es definitivo",
    trash_b: "Todo espera 30 días en la papelera antes de irse.",
    trash_file: "Notas.docx",
    days: "30 días",
    android_t: "Bento para Android",
    android_b:
      "Respaldo de la cámara, compartir a Bento desde cualquier app, liberar espacio con lo ya " +
      "respaldado y bloqueo con huella.",
    chips: "Respaldo|Compartir|Liberar espacio|Bloqueo",
  },
};

type Copy = (typeof T)["en"];

const CYCLE = 22.0;
// When each tile replays its story: one idea at a time across the grid.
const PHOTOS = 1.0;
const SEARCH = 3.5;
const INBOX = 7.0;
const DEVICE = 10.5;
const TRASH = 14.8;
const ANDROID = 18.3;
const CODE = "K7Q2-MXR9-T4WA"; // the example pairing code of docs/user/en/add-a-device.md
const EMOJIS = ["🦊", "🍋", "🚲", "🌙"];
const CHIP_ICONS = ["camera", "share-2", "hard-drive", "fingerprint"];
const EMOJI_FONTS = "'Apple Color Emoji','Segoe UI Emoji','Noto Color Emoji',sans-serif";
const HOLD = "steps(1,end)";
const REST = { opacity: 1, transform: "translate(0,0)" };

/** Python's str.strip() / lstrip() for the whitespace used here. */
const lstrip = (value: string) => value.replace(/^\s+/, "");
const strip = (value: string) => value.replace(/^\s+|\s+$/g, "");
/** Python's value[:chars], by code point. */
const head = (value: string, chars: number) => [...value].slice(0, chars).join("");

// --- private motion helpers: the drawn state is the rest state, and it is replayed once per cycle

/** Visible at rest; fades out at `tOut` and comes back at `tIn` (fade and slide), then stays. */
function replay(s: Scene, tIn: number, tOut: number, options: { dx?: number; dy?: number; dur?: number } = {}): string {
  const dx = options.dx ?? 0.0;
  const dy = options.dy ?? 5.0;
  const dur = options.dur ?? 0.45;
  const hidden = { opacity: 0, transform: `translate(${n(dx)}px,${n(dy)}px)` };
  const gone = { opacity: 0, transform: "translate(0,0)" };
  const keys: Key[] = [
    [0, REST],
    [tOut, REST, "ease-in"],
    [tOut + 0.3, gone, HOLD],
    [tIn, hidden],
    [tIn + dur, REST],
    [CYCLE, REST],
  ];
  return s.track(keys);
}

/** Visible at rest; fades out at `tOut` and pops back (scale) at `tIn`. */
function pop(s: Scene, tIn: number, tOut: number): string {
  const keys: Key[] = [
    [0, { opacity: 1, transform: "scale(1)" }],
    [tOut, { opacity: 1, transform: "scale(1)" }, "ease-in"],
    [tOut + 0.3, { opacity: 0, transform: "scale(1)" }, HOLD],
    [tIn, { opacity: 0, transform: "scale(.4)" }],
    [tIn + 0.25, { opacity: 1, transform: "scale(1.2)" }],
    [tIn + 0.45, { opacity: 1, transform: "scale(1)" }],
    [CYCLE, { opacity: 1, transform: "scale(1)" }],
  ];
  return s.track(keys, { origin: "center" });
}

/**
 * Text that is complete at rest, cleared at `clear` and typed again in `segments`.
 *
 * `segments` is a list of [t0, t1, first, last]: characters `first..last` are typed between t0 and t1.
 * `box` is the field's inner rectangle; the cover that hides the untyped part is clipped to it.
 */
function typed(
  s: Scene,
  x: number,
  y: number,
  value: string,
  segments: [number, number, number, number][],
  clear: number,
  box: [number, number, number, number],
  options: { size: number; weight?: number; font?: Font },
): string {
  const c = s.c;
  const size = options.size;
  const weight = options.weight ?? 400;
  const font = options.font ?? "ui";
  const full = s.width(value, size, weight, font);

  const key = (at: number, chars: number, easing: string): Key => {
    const shift = s.width(head(value, chars), size, weight, font);
    return [at, { transform: `translate(${n(shift)}px,0)`, opacity: 1 }, easing];
  };

  const keys: Key[] = [key(0, len(value), HOLD), key(clear, 0, HOLD)];
  for (const [t0, t1, first, last] of segments) {
    keys.push(key(t0, first, `steps(${last - first},end)`), key(t1, last, HOLD));
  }
  keys.push(key(CYCLE, len(value), HOLD));
  const cover = s.track(keys, { base: { opacity: 0 } });
  const blink = s.loop({ 0: { opacity: 1 }, 50: { opacity: 1 }, 51: { opacity: 0 }, 100: { opacity: 0 } }, 1.1);
  const shield = s.rect(x - 1, y - size * 1.05, full + 6, size * 1.5, 0, c.card);
  const caret = s.rect(x + 1.5, y - size * 0.86, 1.5, size * 1.1, 0.75, c.accent, { cls: blink });
  const clip = s.clip(...box);
  return (
    s.text(x, y, value, size, weight, c.ink, { font }) +
    s.g(s.g(shield, caret, { cls: cover }), { extra: `clip-path="url(#${clip})"` })
  );
}

/** One emoji centered at x on baseline y; drawn by the system emoji font, so it stays out of the subsets. */
function emoji(x: number, y: number, glyph: string, size = 16): string {
  return (
    `<text x="${n(x)}" y="${n(y)}" font-size="${n(size)}" text-anchor="middle" ` +
    `font-family="${EMOJI_FONTS}">${glyph}</text>`
  );
}

/** A filled favorite heart on a small card-colored disc (kit icons are stroke only). */
function heart(s: Scene, cx: number, cy: number, size: number): string {
  const c = s.c;
  const scale = size / 24;
  const shapes = (ICONS.heart ?? [])
    .filter(([tag]) => tag === "path")
    .map(([, attrs]) => s.path(attrs.d as string, c.shu, c.shu, 2))
    .join("");
  const mark = s.g(shapes, {
    transform: `translate(${n(cx - size / 2)} ${n(cy - size / 2 + 0.4)}) scale(${n(scale)})`,
  });
  return s.circle(cx, cy, size * 0.86, c.card) + mark;
}

/** A small "done" disc with a check. */
function badge(s: Scene, cx: number, cy: number, r = 9): string {
  const c = s.c;
  return s.circle(cx, cy, r, c.success, c.comp, 2) + s.check(cx, cy, r * 1.25, c.ink_inverse, 1.7);
}

// --- text

/** Tile title and body with the top of the title at `y`. Returns [markup, height]. */
function copy(s: Scene, x: number, y: number, w: number, title: string, body: string): [string, number] {
  const c = s.c;
  const m = s.ctx.mobile;
  const [size, tLh, bSize, bLh] = m ? [14, 19, 12, 18] : [15, 20, 13, 19];
  const parts: string[] = [];
  let base = y + (m ? 11 : 12);
  for (const [i, line] of s.wrap(title, size, w, 600).entries()) {
    base = y + (m ? 11 : 12) + i * tLh;
    parts.push(s.text(x, base, line, size, 600));
  }
  base += 3;
  // "Bento · Bandeja" is one name: keep it on one line.
  for (const line of s.wrap(body.replaceAll(" · ", "~·~"), bSize, w)) {
    base += bLh;
    parts.push(s.text(x, base, line.replaceAll("~", " "), bSize, 400, c.muted));
  }
  return [parts.join(""), base + 4 - y];
}

// --- illustrations: each draws inside (x, y, w, h)

type Draw = (s: Scene, t: Copy, x: number, y: number, w: number, h: number) => string;

const photos: Draw = (s, t, x, y, w, h) => {
  const c = s.c;
  const m = s.ctx.mobile;
  const cols = m ? 4 : 6;
  const rows = 2;
  const gap = 6;
  const top = y + 22;
  const tileW = (w - (cols - 1) * gap) / cols;
  const tileH = (h - 22 - (rows - 1) * gap) / rows;
  const out = PHOTOS - 0.6;
  const parts = [s.icon("calendar", x, y, 13, c.faint, 1.5), s.text(x + 19, y + 11, t.month, 12, 600)];
  let favorite = "";
  for (const i of range(cols * rows)) {
    const col = i % cols;
    const row = Math.floor(i / cols);
    const tx = x + col * (tileW + gap);
    const ty = top + row * (tileH + gap);
    const photo = s.photo(tx, ty, tileW, tileH, i * 7 + 3 * row, 8);
    parts.push(s.g(photo, { cls: replay(s, PHOTOS + 0.2 + i * 0.09, out) }));
    if (i === cols - 2) {
      const when = PHOTOS + 0.2 + cols * rows * 0.09 + 0.6;
      favorite = s.g(heart(s, tx + tileW - 13, ty + 13, 10.5), { cls: pop(s, when, out) });
    }
  }
  return parts.join("") + favorite;
};

const search: Draw = (s, t, x, y, w, _h) => {
  const c = s.c;
  const m = s.ctx.mobile;
  const fieldH = 34;
  const rowH = 40;
  const end = SEARCH + len(t.query) / 13;
  const query = typed(
    s,
    x + 36,
    y + 21.5,
    t.query,
    [[SEARCH, end, 0, len(t.query)]],
    SEARCH - 0.4,
    [x + 30, y + 2, w - 32, fieldH - 4],
    { size: 13 },
  );
  const parts = [s.card(x, y, w, fieldH, 10), s.icon("search", x + 11, y + 9, 16, c.faint), query];

  const [nameSize, snip] = m ? [12, 11] : [12.5, 12];
  const rows: [string, string, string, string][] = [
    [t.pdf_name, t.pdf_pre, t.pdf_post, "pdf"],
    [t.img_name, t.img_pre, t.img_post, "image"],
  ];
  for (const [i, [name, pre, post, kind]] of rows.entries()) {
    const ry = y + fieldH + 6 + i * (rowH + 4);
    const thumb =
      kind === "pdf"
        ? s.rect(x + 6, ry + 6, 28, 28, 7, c.pdf_soft) + s.icon("file-text", x + 12, ry + 12, 16, c.pdf)
        : s.photo(x + 6, ry + 6, 28, 28, 1, 7);
    const tx = x + 44;
    const room = w - 44 - 10;
    const hitX = tx + s.width(pre, snip);
    const hitW = s.width(t.query, snip);
    const lead = s.width(head(post, len(post) - len(lstrip(post))), snip);
    const tail = s.fit(strip(post), snip, Math.max(0.0, room - (hitX - tx) - hitW - lead));
    const row = s.g(
      s.card(x, ry, w, rowH, 10),
      thumb,
      s.text(tx, ry + 17, s.fit(name, nameSize, room, 500), nameSize, 500),
      s.rect(hitX - 2, ry + 32 - snip * 0.95, hitW + 4, snip * 1.35, 3, c.accent_soft),
      s.text(tx, ry + 32, strip(pre), snip, 400, c.muted),
      s.text(hitX, ry + 32, t.query, snip, 400, c.accent_ink),
      s.text(hitX + hitW + lead, ry + 32, tail, snip, 400, c.muted),
      { cls: replay(s, end + 0.35 + i * 0.35, SEARCH - 0.7) },
    );
    parts.push(row);
  }
  return parts.join("");
};

const inbox: Draw = (s, t, x, y, wIn, h) => {
  const c = s.c;
  const w = Math.min(wIn, 252);
  const out = INBOX - 0.7;
  const tile = 52;
  const tileX = x + w - tile;
  const tileY = y + (h - tile) / 2;
  const mid = y + h / 2;
  const nameW = s.width(t.inbox_file, 12, 500);
  const chipW = 9 + 15 + 6 + nameW + 11;
  const bubbleW = chipW + 16;
  const bubbleH = 46;
  const bubbleY = mid - bubbleH / 2;
  // A sent message: every corner round except the one that points at the sender.
  const shape =
    `M${n(x + 14)} ${n(bubbleY)}h${n(bubbleW - 28)}a14 14 0 0 1 14 14v${n(bubbleH - 18)}a4 4 0 0 1 -4 4` +
    `h${n(24 - bubbleW)}a14 14 0 0 1 -14 -14v${n(28 - bubbleH)}a14 14 0 0 1 14 -14Z`;
  const bubble = s.g(
    s.path(shape, c.accent_soft),
    s.card(x + 8, bubbleY + 8, chipW, 30, 9),
    s.icon("file-text", x + 17, bubbleY + 15.5, 15, c.pdf),
    s.text(x + 38, bubbleY + 27.5, t.inbox_file, 12, 500),
    { cls: replay(s, INBOX, out, { dx: 18, dy: 0, dur: 0.55 }) },
  );
  const arrow = s.g(s.arrow(x + bubbleW + 9, mid, tileX - 9, mid, c.faint), {
    cls: replay(s, INBOX + 0.9, out, { dx: -5, dy: 0 }),
  });
  const done = s.g(badge(s, tileX + tile - 5, tileY + 5), { cls: pop(s, INBOX + 1.6, out) });
  return (
    bubble +
    arrow +
    s.card(tileX, tileY, tile, tile, 14) +
    s.icon("inbox", tileX + 15, tileY + 15, 22, c.accent_ink) +
    done
  );
};

const device: Draw = (s, _t, x, y, w, h) => {
  const c = s.c;
  const out = DEVICE - 0.7;
  const fieldH = 36;
  const codeW = s.width(CODE, 15, 600, "mono");
  const segments = (
    [
      [0, 4],
      [4, 9],
      [9, 14],
    ] as [number, number][]
  ).map(([first, last], i): [number, number, number, number] => [
    DEVICE + i * 0.7,
    DEVICE + i * 0.7 + 0.4,
    first,
    last,
  ]);
  const code = typed(
    s,
    x + (w - codeW) / 2,
    y + 23.5,
    CODE,
    segments,
    DEVICE - 0.5,
    [x + 2, y + 2, w - 4, fieldH - 4],
    {
      size: 15,
      weight: 600,
      font: "mono",
    },
  );
  const wellY = y + fieldH + 8;
  const wellH = h - fieldH - 8;
  const step = 30;
  const glyphW = 16 * 1.3;
  const badgeR = 9;
  const groupW = 3 * step + glyphW + 12 + badgeR * 2;
  const gx = x + (w - groupW) / 2;
  const parts = [s.card(x, y, w, fieldH, 10), code, s.rect(x, wellY, w, wellH, 10, c.well)];
  for (const [i, glyph] of EMOJIS.entries()) {
    const mark = emoji(gx + glyphW / 2 + i * step, wellY + wellH / 2 + 5.5, glyph);
    parts.push(s.g(mark, { cls: replay(s, DEVICE + 2.2 + i * 0.28, out, { dy: 4, dur: 0.35 }) }));
  }
  const done = badge(s, gx + 3 * step + glyphW + 12 + badgeR, wellY + wellH / 2, badgeR);
  parts.push(s.g(done, { cls: pop(s, DEVICE + 3.6, out) }));
  return parts.join("");
};

const trash: Draw = (s, t, x, y, wIn, h) => {
  const c = s.c;
  const w = Math.min(wIn, 252);
  const out = TRASH - 0.6;
  const tile = 48;
  const tileX = x + w - tile;
  const tileY = y + (h - tile) / 2;
  const rowH = 36;
  const rowY = y + (h - rowH) / 2;
  const rowW = 7 + 22 + 7 + s.width(t.trash_file, 12, 500) + 10;
  const travel = tileX + tile / 2 - (x + rowW / 2);
  const away = { opacity: 0, transform: `translate(${n(travel)}px,0)` };
  const slide = s.track([
    [0, REST],
    [TRASH, REST, "cubic-bezier(.5,0,.6,1)"],
    [TRASH + 0.6, away, HOLD],
    [TRASH + 2.5, away],
    [TRASH + 3.1, REST],
    [CYCLE, REST],
  ]);
  const row = s.g(
    s.card(x, rowY, rowW, rowH, 10),
    s.rect(x + 7, rowY + 7, 22, 22, 6, c.doc_soft),
    s.icon("file-text", x + 11, rowY + 11, 14, c.doc),
    s.text(x + 36, rowY + 22.3, t.trash_file, 12, 500),
    { cls: slide },
  );
  const centre = (x + rowW + tileX) / 2;
  const [chip, chipW] = s.chip(0, 0, t.days, 11.5, c.muted, c.card, c.line, { h: 22, pad: 7, font: "mono" });
  const days = s.g(s.at(centre - chipW / 2, y + h / 2 - 25, chip), { cls: replay(s, TRASH + 0.9, out, { dy: 4 }) });
  const undo = s.icon("rotate-ccw", centre - 8, y + h / 2 + 5, 16, c.accent_ink);
  const restore = s.g(undo, { cls: replay(s, TRASH + 1.9, out, { dy: 4 }) });
  return (
    row + s.card(tileX, tileY, tile, tile, 14) + s.icon("trash-2", tileX + 13, tileY + 13, 22, c.muted) + days + restore
  );
};

/** Android feature chips; each lights up in turn. `widths` gives every chip's width. */
function chips(s: Scene, t: Copy, x: number, y: number, widths: number[], perRow: number, chipH: number): string {
  const c = s.c;
  const parts: string[] = [];
  let cx = x;
  let cy = y;
  for (const [i, label] of t.chips.split("|").entries()) {
    const icon = CHIP_ICONS[i] as string;
    if (i && i % perRow === 0) {
      cx = x;
      cy = cy + chipH + GAP;
    }
    const at = ANDROID + i * 0.7;
    const lit = s.track(
      [
        [0, { opacity: 0 }],
        [at, { opacity: 0 }],
        [at + 0.3, { opacity: 1 }],
        [at + 0.85, { opacity: 1 }],
        [at + 1.25, { opacity: 0 }],
        [CYCLE, { opacity: 0 }],
      ],
      { base: { opacity: 0 } },
    );
    const chipW = widths[i] as number;
    parts.push(
      s.card(cx, cy, chipW, chipH, 11) +
        s.g(s.rect(cx + 0.5, cy + 0.5, chipW - 1, chipH - 1, 11, c.accent_soft, c.accent_soft), { cls: lit }) +
        s.icon(icon, cx + 12, cy + (chipH - 16) / 2, 16, c.accent_ink) +
        s.text(cx + 35, cy + chipH / 2 + 4.3, label, 12, 500),
    );
    cx += chipW + GAP;
  }
  return parts.join("");
}

// --- scene

function build(ctx: Ctx): Scene {
  const t = ctx.pick(T) as Copy;
  const m = ctx.mobile;
  const s = new Scene(ctx, 0, { title: t.title, desc: t.desc, cycle: CYCLE });
  const w = s.w;
  const [headMarkup, top] = s.heading(t.eyebrow, t.heading);
  s.add(headMarkup);
  const pad = m ? 16 : 20;
  const between = 16; // illustration to title

  const need = (tileW: number, illH: number, title: string, body: string): number =>
    pad + illH + between + copy(s, 0, 0, tileW - pad * 2, title, body)[1] + pad - 2;

  const tile = (
    x: number,
    y: number,
    tileW: number,
    tileH: number,
    illH: number,
    draw: Draw,
    title: string,
    body: string,
  ): void => {
    const inner = tileW - pad * 2;
    s.add(
      s.comp(x, y, tileW, tileH),
      draw(s, t, x + pad, y + pad, inner, illH),
      copy(s, x + pad, y + pad + illH + between, inner, title, body)[0],
    );
  };

  type Spec = [Draw, number, string, string];
  const big: Spec[] = [
    [photos, m ? 132 : 124, t.photos_t, t.photos_b],
    [search, 124, t.search_t, t.search_b],
  ];
  const small: Spec[] = [
    [inbox, 76, t.inbox_t, t.inbox_b],
    [device, 76, t.device_t, t.device_b],
    [trash, 76, t.trash_t, t.trash_b],
  ];
  const labels = t.chips.split("|");
  const chipH = 36;

  if (m) {
    let y = top;
    for (const [draw, illH, title, body] of [...big, ...small]) {
      const tileH = need(w, illH, title, body);
      tile(0, y, w, tileH, illH, draw, title, body);
      y += tileH + GAP;
    }
    const inner = w - pad * 2;
    const [copyMarkup, copyH] = copy(s, pad, y + pad, inner, t.android_t, t.android_b);
    const chipsY = y + pad + copyH + 12;
    const androidH = chipsY + chipH * 2 + GAP + pad - y;
    const widths = range(4).map(() => (inner - GAP) / 2);
    s.add(s.comp(0, y, w, androidH), copyMarkup, chips(s, t, pad, chipsY, widths, 2, chipH));
    s.h = y + androidH + PAD;
    return s;
  }

  let y = top;
  for (const row of [big, small]) {
    const tileW = (w - GAP * (row.length - 1)) / row.length;
    const rowH = Math.max(...row.map(([, illH, title, body]) => need(tileW, illH, title, body)));
    for (const [i, [draw, illH, title, body]] of row.entries()) {
      tile(i * (tileW + GAP), y, tileW, rowH, illH, draw, title, body);
    }
    y += rowH + GAP;
  }

  const padX = 24;
  const widths = labels.map((label) => 35 + s.width(label, 12, 500) + 14);
  const chipsW = pySum(widths) + GAP * (widths.length - 1);
  const [copyMarkup, copyH] = copy(s, padX, 0, w - padX * 2 - chipsW - 32, t.android_t, t.android_b);
  const androidH = Math.max(copyH, chipH) + pad * 2 + 2;
  s.add(
    s.comp(0, y, w, androidH),
    s.at(0, y + (androidH - copyH) / 2 + 1, copyMarkup),
    chips(s, t, w - padX - chipsW, y + (androidH - chipH) / 2, widths, widths.length, chipH),
  );
  s.h = y + androidH + PAD;
  return s;
}

export const SCENES: Record<string, SceneBuilder> = { features: build };
