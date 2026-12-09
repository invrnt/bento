/**
 * Agents: Bento in the terminal, driven by an AI assistant.
 *
 * You ask in your own words; the assistant types real `bento` commands (guide, tree, a dry run, the uploads) and each
 * file slides into its folder. Commands, flags and JSON keys come from docs/user/en/cli.md and the CLI in
 * apps/engine/crates/bento-cli (guide, transfer, drive commands).
 */

import { pyFixed } from "../../lib/pyformat";
import { type Ctx, GAP, len, PAD, Scene, type SceneBuilder } from "../kit";

export const THEMED = true;

const T = {
  en: {
    title: "Bento in the terminal: a CLI your AI assistant can drive.",
    desc:
      "You ask in your own words. The assistant reads bento guide, looks at your folders with bento tree, " +
      "does a dry run and uploads each file to its folder. Every command can answer in JSON, uploading twice " +
      "never duplicates and deletes go to the 30-day trash.",
    eyebrow: "For AI agents",
    heading: "A CLI your assistant can drive",
    ask: "You ask",
    quote: "Put the photos and PDFs in ~/Downloads where they belong in my Bento.",
    works: "Works with Claude Code, Codex and any assistant that can use a terminal.",
    place: "Everything in its place",
    downloads: "Downloads",
    docs: "Documents",
    invoices: "Invoices",
    photos: "Photos",
    pdf: "invoice-0331.pdf",
    jpg: "beach.jpg",
    f1: "Structured output for every command",
    f2: "--dry-run shows the plan before uploading",
    f3: "Uploading twice never duplicates",
    f4: "Deletes go to the 30-day trash",
  },
  es: {
    title: "Bento en la terminal: un CLI que tu asistente de IA sabe usar.",
    desc:
      "Tú pides con tus palabras. El asistente lee bento guide, mira tus carpetas con bento tree, hace una " +
      "simulación y sube cada archivo a su carpeta. Cada comando puede responder en JSON, subir dos veces nunca " +
      "duplica y lo borrado va a la papelera de 30 días.",
    eyebrow: "Para agentes de IA",
    heading: "Un CLI que tu asistente sabe usar",
    ask: "Tú pides",
    quote: "Pon las fotos y los PDF de ~/Descargas en su sitio en mi Bento.",
    works: "Funciona con Claude Code, Codex y cualquier asistente que use la terminal.",
    place: "Todo en su lugar",
    downloads: "Descargas",
    docs: "Documentos",
    invoices: "Facturas",
    photos: "Fotos",
    pdf: "factura-0331.pdf",
    jpg: "playa.jpg",
    f1: "Salida estructurada en cada comando",
    f2: "--dry-run muestra el plan antes de subir",
    f3: "Subir dos veces nunca duplica",
    f4: "Lo borrado va a la papelera de 30 días",
  },
};

const GUIDE_HEAD = "# Bento CLI — guide for AI agents"; // first line of what `bento guide` prints
const PLAN = '{"dry_run": true, "uploaded": 0, … "planned": 1, …}';
const DONE = '{"dry_run": false, "uploaded": 1, "duplicates": 0, …}';
const DONE_SHORT = '{… "uploaded": 1, "duplicates": 0, …}';
const FACT_ICONS = ["code", "shield-check", "copy", "trash-2"];

type Box = [number, number, number, number];

/**
 * One caret for a typed line: visible only from `t0` until `hold` seconds after the line is typed.
 *
 * `Scene.typed` draws a caret per text that stays for the whole cycle; a session with several lines needs a single
 * one that walks from line to line.
 */
function caret(s: Scene, x: number, y: number, value: string, t0: number, end: number, size: number, hold: number) {
  const c = s.c;
  const width = s.width(value, size, 400, "mono");
  const start = { opacity: 0, transform: "translate(0,0)" };
  const typed = `translate(${pyFixed(width, 2)}px,0)`;
  const move = s.track(
    [
      [0, start, "steps(1,end)"],
      [t0, { opacity: 1, transform: "translate(0,0)" }, `steps(${Math.max(1, len(value))},end)`],
      [end, { opacity: 1, transform: typed }, "steps(1,end)"],
      [end + hold, { opacity: 0, transform: typed }, "steps(1,end)"],
      [s.cycle, start],
    ],
    { base: { opacity: 0 } },
  );
  const blink = s.loop({ 0: { opacity: 1 }, 50: { opacity: 1 }, 51: { opacity: 0 }, 100: { opacity: 0 } }, 1.1);
  return s.g(s.rect(x + 1, y - size * 0.86, size * 0.52, size * 1.08, 1, c.term_fg, { cls: blink }), { cls: move });
}

function build(ctx: Ctx): Scene {
  const t = ctx.pick(T);
  const m = ctx.mobile;
  const cycle = m ? 20.0 : 24.0;
  const s = new Scene(ctx, 0, { title: t.title, desc: t.desc, cycle });
  const c = s.c;
  const w = s.w;
  const out = cycle - 0.7;
  const [head, top] = s.heading(t.eyebrow, t.heading);
  s.add(head);

  // --- the session: real commands, in the order the guide teaches ---------------------------
  const inv = `/${t.docs}/${t.invoices}`;
  const pho = `/${t.photos}`;
  const src = m ? "" : `~/${t.downloads}/`;
  const script: [string[], string][] = [[["bento guide"], "guide"]];
  if (!m) {
    script.push([["bento tree --no-files"], "tree"]);
    script.push([[`bento upload ${src}${t.pdf} \\`, `--to ${inv} --dry-run --json`], "plan"]);
  }
  script.push([[`bento upload ${src}${t.pdf} \\`, `--to ${inv} --json`], "pdf"]);
  if (m) script.push([[`bento upload ${t.jpg} \\`, `--to ${pho} --json`], "jpg"]);
  else script.push([[`bento upload ${src}${t.jpg} --to ${pho} --json`], "jpg"]);
  const treeRows: [number, string][] = [
    [0, t.docs],
    [1, t.invoices],
    [0, t.photos],
  ];

  // --- measures -----------------------------------------------------------------------------
  const pad = m ? 14 : 16;
  const [mono, monoOut, lh, blockGap] = m ? [11, 11, 17, 6] : [12, 11.5, 17, 6];
  const cps = m ? 22.0 : 26.0;
  const ch = s.width("0", mono, 400, "mono");
  const bW = m ? w : 330;
  const aW = m ? w : w - bW - GAP;
  const inner = bW - pad * 2;
  const [qSize, qLh] = m ? [13, 19] : [13.5, 20];
  const quote = s.wrap(`“${t.quote}”`, qSize, inner - 26);
  const quoteH = quote.length * qLh + 18;
  const works = s.wrap(t.works, 12, inner - 4);
  const b1H = 42 + quoteH + 24 + (works.length - 1) * 17 + pad - 2;
  let rowH = 34.0;
  let b2H = 42 + 3 * rowH + pad;
  const lines = script.reduce((sum, [cmd, kind]) => sum + cmd.length + (kind === "tree" ? treeRows.length : 1), 0);
  let termH = 56 + (lines - 1) * lh + (script.length - 1) * blockGap + 15;
  let aH = termH + 28;

  let a: Box;
  let b1: Box;
  let b2: Box;
  let factsY: number;
  if (m) {
    b1 = [0, top, w, b1H];
    a = [0, top + b1H + GAP, w, aH];
    b2 = [0, a[1] + aH + GAP, w, b2H];
    factsY = b2[1] + b2H + GAP;
  } else {
    aH = Math.max(aH, b1H + GAP + b2H);
    termH = aH - 28;
    b2H = aH - b1H - GAP;
    rowH = (b2H - 42 - pad) / 3;
    a = [0, top, aW, aH];
    b1 = [aW + GAP, top, bW, b1H];
    b2 = [aW + GAP, top + b1H + GAP, bW, b2H];
    factsY = top + aH + GAP;
  }

  const label = (x: number, y: number, icon: string, value: string) =>
    s.icon(icon, x + pad + 1, y + 16, 14, c.muted, { sw: 1.5 }) +
    s.text(x + pad + 22, y + 27.5, value, 12, 500, c.muted);

  // --- B1: you ask --------------------------------------------------------------------------
  {
    const [bx, by] = b1;
    const bubble = [s.card(bx + pad, by + 42, inner, quoteH)];
    quote.forEach((line, i) => {
      bubble.push(s.text(bx + pad + 13, by + 42 + 24 + i * qLh, line, qSize, 400, c.ink));
    });
    const note = works
      .map((line, i) => s.text(bx + pad + 2, by + 42 + quoteH + 22 + i * 17, line, 12, 400, c.muted))
      .join("");
    s.add(
      s.comp(...b1),
      label(bx, by, "message-square", t.ask),
      s.g(...bubble, { cls: s.show(0.3, { dy: 5, dur: 0.5 }) }),
      note,
    );
  }

  // --- A: the terminal ----------------------------------------------------------------------
  const [ax, ay] = a;
  const tx = ax + 14;
  const ty = ay + 14;
  const tw = aW - 28;
  const x0 = tx + 16;
  let ly = ty + 56.0;
  const session: string[] = [];
  const marks: Record<string, number> = {};
  let clock = 1.4;
  script.forEach(([cmd, kind], index) => {
    const final = index === script.length - 1;
    const prompt = s.text(x0, ly, "$", mono, 400, c.term_accent, { font: "mono" });
    session.push(s.g(prompt, { cls: s.show(clock - 0.3, { dy: 0, dur: 0.2 }) }));
    cmd.forEach((line, i) => {
      const x = x0 + ch * (i === 0 ? 2 : 4);
      const [typed, end] = s.typed(x, ly, line, clock, { cps, size: mono, out: cycle - 0.2, caret: false });
      const hold = i < cmd.length - 1 ? 0.02 : final ? out - end : 0.4;
      session.push(typed, caret(s, x, ly, line, clock, end, mono, hold));
      clock = end + 0.05;
      ly = ly + lh;
    });
    const shown = clock + 0.35;
    marks[kind] = shown;
    const replies: string[] = [];
    if (kind === "guide") {
      replies.push(s.text(x0, ly, GUIDE_HEAD, monoOut, 400, c.term_muted, { font: "mono" }));
    } else if (kind === "tree") {
      for (const [depth, name] of treeRows) {
        const x = x0 + depth * ch * 4;
        const elbow = s.path(
          `M${pyFixed(x + 3, 1)} ${pyFixed(ly - 11, 1)}V${pyFixed(ly - 4, 1)}H${pyFixed(x + 12, 1)}`,
          null,
          c.term_muted,
          1,
        );
        replies.push(elbow + s.text(x + 18, ly, `${name}/`, monoOut, 400, c.term_muted, { font: "mono" }));
        ly += lh;
      }
      ly -= lh;
    } else if (kind === "plan") {
      replies.push(s.text(x0, ly, PLAN, monoOut, 400, c.term_muted, { font: "mono" }));
    } else {
      const reply = m ? DONE_SHORT : DONE;
      replies.push(
        s.check(x0 + 5, ly - 4, 12, c.term_ok, 1.7) +
          s.text(x0 + 17, ly, reply, monoOut, 400, c.term_muted, { font: "mono" }),
      );
    }
    replies.forEach((reply, i) => {
      session.push(s.g(reply, { cls: s.show(shown + i * 0.12, { dy: 3, dur: 0.3 }) }));
    });
    clock = shown + (kind === "tree" ? 1.3 : 1.0);
    ly += lh + blockGap;
  });
  const gone = { opacity: 0 };
  const fade = s.track([
    [0, { opacity: 1 }],
    [out, { opacity: 1 }, "ease-in"],
    [out + 0.4, gone],
    [cycle, gone],
  ]);
  s.add(s.comp(...a), s.terminal(tx, ty, tw, termH, "bento"), s.g(...session, { cls: fade }));

  // --- B2: everything in its place ----------------------------------------------------------
  {
    const [bx, by] = b2;
    const cx = bx + pad;
    const cy0 = by + 42;
    const chipSize = m ? 11 : 11.5;
    const files: Record<number, [string, string, string, string, string]> = {
      1: [t.pdf, "file-text", c.pdf as string, c.pdf_soft as string, "pdf"],
      2: [t.jpg, "image", c.image as string, c.image_soft as string, "jpg"],
    };
    const tray = [s.comp(...b2), label(bx, by, "layout-grid", t.place), s.card(cx, cy0, inner, 3 * rowH)];
    treeRows.forEach(([depth, name], i) => {
      const cy = cy0 + rowH * (i + 0.5);
      if (i) tray.push(s.line(cx + 12, cy0 + rowH * i, cx + inner - 12, cy0 + rowH * i, c.line));
      const fx = cx + 13 + depth * 16;
      let row = s.icon("folder", fx, cy - 8, 16, c.folder, { sw: 1.7 }) + s.text(fx + 24, cy + 4.5, name, 13, 500);
      if (depth) {
        row += s.path(
          `M${pyFixed(fx - 12, 1)} ${pyFixed(cy - rowH / 2 + 5, 1)}V${pyFixed(cy, 1)}H${pyFixed(fx - 5, 1)}`,
          null,
          c.line_strong,
          1.2,
        );
      }
      tray.push(
        "tree" in marks ? s.g(row, { cls: s.show((marks.tree as number) + i * 0.12, { dy: 4, dur: 0.4 }) }) : row,
      );
      const file = files[i];
      if (!file) return;
      const [fileName, icon, tone, soft, kind] = file;
      const chipW = 8 + 13 + 6 + s.width(fileName, chipSize, 400, "mono") + 9;
      const chipX = cx + inner - 34 - chipW;
      const chip =
        s.rect(chipX, cy - 11, chipW, 22, 7, soft) +
        s.icon(icon, chipX + 8, cy - 6.5, 13, tone, { sw: 1.5 }) +
        s.text(chipX + 27, cy + 4, fileName, chipSize, 400, c.ink, { font: "mono" });
      const landed = marks[kind] as number;
      tray.push(s.g(chip, { cls: s.show(landed, { dx: -40, dy: 0, dur: 0.7 }) }));
      tray.push(
        s.g(s.check(cx + inner - 18, cy, 13, c.success, 1.8), { cls: s.show(landed + 0.75, { dy: 0, dur: 0.3 }) }),
      );
    });
    s.add(...tray);
  }

  // --- facts --------------------------------------------------------------------------------
  const texts = [t.f1, t.f2, t.f3, t.f4];
  const parts: string[] = [];
  let factsH: number;
  if (m) {
    const colW = (w - pad * 2 - 12) / 2;
    const wrapped = texts.map((text) => s.wrap(text, 12, colW - 2, 500));
    let y = factsY + pad;
    for (let r = 0; r < 2; r++) {
      for (let col = 0; col < 2; col++) {
        const icon = FACT_ICONS[r * 2 + col] as string;
        const x = pad + col * (colW + 12);
        parts.push(s.icon(icon, x + 1, y, 16, c.accent_ink, { sw: 1.6 }));
        (wrapped[r * 2 + col] as string[]).forEach((line, i) => {
          parts.push(s.text(x + 1, y + 35 + i * 16, line, 12, 500));
        });
      }
      y +=
        24 +
        Math.max((wrapped[r * 2] as string[]).length, (wrapped[r * 2 + 1] as string[]).length) * 16 +
        (r === 0 ? 14 : 0);
    }
    factsH = y + pad - factsY;
  } else {
    const side = 22;
    const gutter = 18;
    const colW = (w - side * 2 - gutter * 3) / 4;
    const wrapped = texts.map((text) => s.wrap(text, 12.5, colW - 28, 500));
    factsH = Math.max(76, 42 + Math.max(...wrapped.map((lines_) => lines_.length)) * 17);
    FACT_ICONS.forEach((icon, i) => {
      const x = side + i * (colW + gutter);
      const lines_ = wrapped[i] as string[];
      const first = factsY + (factsH - lines_.length * 17) / 2 + 12.5;
      parts.push(s.icon(icon, x, factsY + factsH / 2 - 8.5, 17, c.accent_ink, { sw: 1.6 }));
      lines_.forEach((line, k) => {
        parts.push(s.text(x + 28, first + k * 17, line, 12.5, 500));
      });
    });
  }
  s.add(s.comp(0, factsY, w, factsH), ...parts);

  s.h = factsY + factsH + PAD;
  return s;
}

export const SCENES: Record<string, SceneBuilder> = { agents: build };
