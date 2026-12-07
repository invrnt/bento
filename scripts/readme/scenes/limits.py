"""Limits: the honest part, said plainly. Four calm compartments and one line about Telegram.

The most readable scene of the page: comfortable text, generous spacing and almost no motion. Amber appears
only in the small icon badges; everything else is ink on the tray.
"""

from kit import GAP, PAD, Ctx, Scene

THEMED = True

T = {
    "en": {
        "eyebrow": "Limits",
        "heading": "No fine print",
        "title": "Limits of Bento, with no fine print.",
        "desc": "Four honest statements. “No storage limit” is not a contract: Telegram can change its terms. "
        "Keep your recovery kit: without it and your devices nobody can open your cloud. There is no iPhone app, "
        "no public links and no shared family clouds yet. Bento is one copy: keep another of what is "
        "irreplaceable. Bento uses the Telegram API and is not affiliated with Telegram.",
        "t1": "“No storage limit” is not a contract",
        "b1": "It means Telegram does not announce a total limit for its cloud today. Telegram can change its "
        "terms, limit speed or restrict accounts, and it deletes accounts that stay inactive for too long.",
        "t2": "Keep your recovery kit",
        "b2": "If you lose all your devices and also the recovery kit, nobody can open your cloud again. Not even us.",
        "t3": "Not here yet",
        "b3": "There is no iPhone app, no public links and no shared family clouds yet.",
        "t4": "Keep another copy of what is irreplaceable",
        "b4": "Bento is one copy. For anything you could not bear to lose, keep a second one somewhere else.",
        "note": "Bento uses the Telegram API and is not affiliated with Telegram.",
    },
    "es": {
        "eyebrow": "Límites",
        "heading": "Sin letra pequeña",
        "title": "Límites de Bento, sin letra pequeña.",
        "desc": "Cuatro afirmaciones honestas. «Sin límite de espacio» no es un contrato: Telegram puede cambiar "
        "sus condiciones. Guarda tu kit de recuperación: sin él y sin tus equipos nadie puede abrir tu nube. Aún "
        "no hay app para iPhone, enlaces públicos ni nubes compartidas en familia. Bento es una copia: conserva "
        "otra de lo irreemplazable. Bento usa la API de Telegram y no está afiliado a Telegram.",
        "t1": "«Sin límite de espacio» no es un contrato",
        "b1": "Significa que Telegram no anuncia hoy un límite total para su nube. Telegram puede cambiar sus "
        "condiciones, limitar la velocidad o restringir cuentas, y elimina las cuentas que pasan demasiado "
        "tiempo inactivas.",
        "t2": "Guarda tu kit de recuperación",
        "b2": "Si pierdes todos tus equipos y también el kit de recuperación, nadie puede volver a abrir tu nube. "
        "Tampoco nosotros.",
        "t3": "Todavía no",
        "b3": "Aún no hay app para iPhone, enlaces públicos ni nubes compartidas en familia.",
        "t4": "Conserva otra copia de lo irreemplazable",
        "b4": "Bento es una copia. Para lo que no soportarías perder, guarda una segunda en otro lugar.",
        "note": "Bento usa la API de Telegram y no está afiliado a Telegram.",
    },
}

CYCLE = 20.0
BADGE = 34
ICONS = ("cloud", "key-round", "clock", "copy")


def _balanced(s: Scene, value: str, size: float, max_w: float, floor: float = 0.6) -> list[str]:
    """Wrap like `Scene.wrap`, then narrow the measure while the line count holds, so no word is left alone."""
    lines = s.wrap(value, size, max_w)
    room = max_w - 4
    while room >= max_w * floor:
        tighter = s.wrap(value, size, room)
        if len(tighter) > len(lines):
            break
        lines, room = tighter, room - 4
    return lines


def _clock(s: Scene, x: float, y: float, size: float, color: str) -> str:
    """A clock face whose minute hand turns once per cycle (the kit's icon is a single static group)."""
    k = size / 24
    cx, cy = x + size / 2, y + size / 2
    turn = s.loop({0: {"transform": "rotate(0deg)"}, 100: {"transform": "rotate(360deg)"}}, CYCLE, ease="linear",
                  origin="center")  # fmt: skip
    # The invisible circle makes the group's box the clock face, so the hand turns around its centre.
    hand = s.g(s.circle(cx, cy, 6 * k), s.line(cx, cy, cx, cy - 6 * k, color, 1.6), cls=turn)
    return s.circle(cx, cy, 10 * k, None, color, 1.6) + s.line(cx, cy, cx + 4 * k, cy + 2 * k, color, 1.6) + hand


def _mark(s: Scene, index: int, x: float, y: float) -> str:
    """The amber badge of tile `index` with its icon and one slow ambient detail."""
    c = s.c
    size = 18
    ix, iy = x + (BADGE - size) / 2, y + (BADGE - size) / 2
    still = {"transform": "translate(0,0)"}
    if index == 0:
        drift = s.loop({0: still, 50: {"transform": "translate(2px,0)"}, 100: still}, 10)
        glyph = s.g(s.icon(ICONS[0], ix, iy, size, c.warning_ink), cls=drift)
    elif index == 1:
        sway = s.loop({0: {"transform": "rotate(0deg)"}, 50: {"transform": "rotate(-8deg)"},
                       100: {"transform": "rotate(0deg)"}}, 10, origin="center")  # fmt: skip
        glyph = s.g(s.icon(ICONS[1], ix, iy, size, c.warning_ink), cls=sway)
    elif index == 2:
        glyph = _clock(s, ix, iy, size, c.warning_ink)
    else:
        lift = s.loop({0: still, 50: {"transform": "translate(0,-1.5px)"}, 100: still}, 10)
        glyph = s.g(s.icon(ICONS[3], ix, iy, size, c.warning_ink), cls=lift)
    return s.rect(x, y, BADGE, BADGE, 10, c.warning_soft) + glyph


def build(ctx: Ctx) -> Scene:
    t = ctx.pick(T)
    m = ctx.mobile
    s = Scene(ctx, 0, title=t.title, desc=t.desc, cycle=CYCLE)
    c, w = s.c, s.w

    markup, top = s.heading(t.eyebrow, t.heading)
    s.add(markup)

    inset = 16 if m else 20
    title_size, title_lh = (14, 18) if m else (15, 20)
    body_size, body_lh = (12.5, 18) if m else (13, 19)
    tile_w = w if m else (w - GAP) / 2
    text_dx = inset + BADGE + (12 if m else 14)  # where the text column starts, from the tile's left edge
    title_w = tile_w - text_dx - inset
    body_dx = inset if m else text_dx
    body_w = tile_w - body_dx - inset

    tiles = []
    for i in range(4):
        title = s.wrap(getattr(t, f"t{i + 1}"), title_size, title_w, 600)
        body = s.wrap(getattr(t, f"b{i + 1}"), body_size, body_w)
        if " " not in body[-1]:  # a lone last word: rebalance this paragraph a little
            body = _balanced(s, getattr(t, f"b{i + 1}"), body_size, body_w, 0.85)
        # Title block centred on the badge; offsets are from the tile's top edge.
        title_y = inset + BADGE / 2 - (len(title) - 1) * title_lh / 2 + title_size * 0.36
        title_end = title_y + (len(title) - 1) * title_lh
        body_y = max(inset + BADGE, title_end + 5) + 22 if m else title_end + 25
        height = body_y + (len(body) - 1) * body_lh + inset
        tiles.append((title, body, title_y, body_y, height))

    boxes: list[tuple[float, float, float, float]] = []
    y = top
    if m:
        for tile in tiles:
            boxes.append((0, y, tile_w, tile[4]))
            y += tile[4] + GAP
    else:
        for row in range(2):
            height = max(tiles[row * 2][4], tiles[row * 2 + 1][4])
            boxes.append((0, y, tile_w, height))
            boxes.append((tile_w + GAP, y, tile_w, height))
            y += height + GAP
    grid_end = y - GAP

    for i, ((x, by, bw, bh), (title, body, title_y, body_y, _)) in enumerate(zip(boxes, tiles, strict=True)):
        parts = [_mark(s, i, x + inset, by + inset)]
        for j, line in enumerate(title):
            parts.append(s.text(x + text_dx, by + title_y + j * title_lh, line, title_size, 600))
        for j, line in enumerate(body):
            parts.append(s.text(x + body_dx, by + body_y + j * body_lh, line, body_size, 400, c.muted))
        s.add(s.comp(x, by, bw, bh), s.g(*parts, cls=s.show(0.3 + i * 0.14, dy=6, dur=0.55)))

    note = _balanced(s, t.note, 12.5, w - 16)
    note_y = grid_end + 14 + 11
    lines = "".join(s.text(w / 2, note_y + j * 18, line, 12.5, 400, c.muted, "middle") for j, line in enumerate(note))
    s.add(s.g(lines, cls=s.show(0.3 + 4 * 0.14, dy=4, dur=0.55)))
    s.h = note_y + (len(note) - 1) * 18 + 6 + PAD
    return s


SCENES = {"limits": build}
