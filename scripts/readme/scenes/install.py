"""Install: the section header and a hint that points at the platform buttons below.

The buttons themselves are controls (`pick-*` in controls.py): real links, one per platform, that open the
matching drawer. This scene only titles the section, so nothing in it looks clickable.
"""

from kit import PAD, Ctx, Scene

THEMED = True

T = {
    "en": {
        "title": "Install Bento on your computer, your phone or a server.",
        "desc": "Choose your platform below: its drawer opens with the one step that installs Bento.",
        "eyebrow": "Install",
        "heading": "On your computer, your phone or a server",
        "hint": "Choose your platform. Its steps open below.",
    },
    "es": {
        "title": "Instala Bento en tu computador, tu teléfono o un servidor.",
        "desc": "Elige tu plataforma abajo: se abre su cajón con el único paso que instala Bento.",
        "eyebrow": "Instalar",
        "heading": "En tu computador, tu teléfono o un servidor",
        "hint": "Elige tu plataforma. Sus pasos se abren abajo.",
    },
}


def build(ctx: Ctx) -> Scene:
    t = ctx.pick(T)
    m = ctx.mobile
    s = Scene(ctx, 0, title=t.title, desc=t.desc, cycle=2.8)
    c, w = s.c, s.w

    markup, top = s.heading(t.eyebrow, t.heading)
    s.add(markup)

    hint_size, hint_lh = (12, 17) if m else (12.5, 19)
    hint_x = 20
    hint = s.wrap(t.hint, hint_size, w - hint_x - 4)
    hint_y = top + (4 if m else 6)
    s.h = hint_y + (len(hint) - 1) * hint_lh + 6 + PAD

    nod = s.loop({0: {"transform": "translate(0,-1.5px)"}, 50: {"transform": "translate(0,1.5px)"},
                  100: {"transform": "translate(0,-1.5px)"}}, 2.8)  # fmt: skip
    s.add(s.g(s.arrow(8, hint_y - 10.5, 8, hint_y + 0.5, c.faint, 1.5, 4.5), cls=nod))
    for row, line in enumerate(hint):
        s.add(s.text(hint_x, hint_y + row * hint_lh, line, hint_size, 400, c.muted))
    return s


SCENES = {"install": build}
