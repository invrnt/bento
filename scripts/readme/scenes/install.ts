/**
 * Install: the section header and a hint that points at the platform buttons below.
 *
 * The buttons themselves are controls (`pick-*` in controls.ts): real links, one per platform, that open the matching
 * drawer. This scene only titles the section, so nothing in it looks clickable.
 */

import { type Ctx, PAD, Scene, type SceneBuilder } from "../kit";

export const THEMED = true;

const T = {
  en: {
    title: "Install Bento on your computer, your phone or a server.",
    desc: "Choose your platform below: its drawer opens with the one step that installs Bento.",
    eyebrow: "Install",
    heading: "On your computer, your phone or a server",
    hint: "Choose your platform. Its steps open below.",
  },
  es: {
    title: "Instala Bento en tu computador, tu teléfono o un servidor.",
    desc: "Elige tu plataforma abajo: se abre su cajón con el único paso que instala Bento.",
    eyebrow: "Instalar",
    heading: "En tu computador, tu teléfono o un servidor",
    hint: "Elige tu plataforma. Sus pasos se abren abajo.",
  },
};

function build(ctx: Ctx): Scene {
  const t = ctx.pick(T);
  const m = ctx.mobile;
  const s = new Scene(ctx, 0, { title: t.title, desc: t.desc, cycle: 2.8 });
  const c = s.c;
  const w = s.w;

  const [markup, top] = s.heading(t.eyebrow, t.heading);
  s.add(markup);

  const [hintSize, hintLh] = m ? [12, 17] : [12.5, 19];
  const hintX = 20;
  const hint = s.wrap(t.hint, hintSize, w - hintX - 4);
  const hintY = top + (m ? 4 : 6);
  s.h = hintY + (hint.length - 1) * hintLh + 6 + PAD;

  const nod = s.loop(
    {
      0: { transform: "translate(0,-1.5px)" },
      50: { transform: "translate(0,1.5px)" },
      100: { transform: "translate(0,-1.5px)" },
    },
    2.8,
  );
  s.add(s.g(s.arrow(8, hintY - 10.5, 8, hintY + 0.5, c.faint, 1.5, 4.5), { cls: nod }));
  hint.forEach((line, row) => {
    s.add(s.text(hintX, hintY + row * hintLh, line, hintSize, 400, c.muted));
  });
  return s;
}

export const SCENES: Record<string, SceneBuilder> = { install: build };
