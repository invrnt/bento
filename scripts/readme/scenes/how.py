"""How it works: three steps, three compartments.

Connect your Telegram (a QR code is scanned and the three private channels appear), choose what to back up
(folders upload one after another) and keep your recovery kit (the code is written down). Only the bits inside
each illustration move; the compartments never leave the page.
"""

from math import sin

from kit import GAP, PAD, Ctx, Scene

THEMED = True

T = {
    "en": {
        "title": "How Bento works: connect your Telegram, choose what to back up, keep your recovery kit.",
        "desc": "Three steps. One: scan a QR code from Telegram on your phone and Bento creates three private "
        "channels in your account. Two: pick the folders to back up; they upload in the background. Three: keep "
        "your recovery kit, the code that recovers everything even if you lose all your devices.",
        "eyebrow": "How it works",
        "heading": "Three steps, then it takes care of itself",
        "t1": "Connect your Telegram",
        "b1": "Scan a QR code from Telegram on your phone. Bento creates three private channels in a “Bento” "
        "folder of your account. No bots, nothing to configure.",
        "t2": "Choose what to back up",
        "b2": "Pictures, Documents, Desktop or any other folder upload in the background, with retries and resume.",
        "t3": "Keep your recovery kit",
        "b3": "With your Telegram and that code you can recover everything, even if you lose all your devices.",
        "folders": "Pictures|Documents|Desktop",
        "kit": "Recovery kit",
    },
    "es": {
        "title": "Cómo funciona Bento: conecta tu Telegram, elige qué respaldar y guarda tu kit de recuperación.",
        "desc": "Tres pasos. Uno: escaneas un QR desde Telegram en tu móvil y Bento crea tres canales privados en "
        "tu cuenta. Dos: eliges las carpetas que quieres respaldar y se suben en segundo plano. Tres: guardas tu "
        "kit de recuperación, el código con el que recuperas todo aunque pierdas tus equipos.",
        "eyebrow": "Cómo funciona",
        "heading": "Tres pasos y después se cuida solo",
        "t1": "Conecta tu Telegram",
        "b1": "Escanea un QR desde Telegram en tu móvil. Bento crea tres canales privados en una carpeta «Bento» "
        "de tu cuenta. Sin bots ni nada que configurar.",
        "t2": "Elige qué respaldar",
        "b2": "Imágenes, Documentos, Escritorio u otras carpetas se suben en segundo plano, con reintentos y "
        "reanudación.",
        "t3": "Guarda tu kit de recuperación",
        "b3": "Con tu Telegram y ese código puedes recuperar todo, aunque pierdas tus equipos.",
        "folders": "Imágenes|Documentos|Escritorio",
        "kit": "Kit de recuperación",
    },
}

CYCLE = 16.0
OUT = CYCLE - 0.7  # everything that animates leaves together, just before the loop restarts
STARTS = (0.6, 5.0, 9.5)  # when each step begins
ENDS = (4.7, 9.2, 13.4)  # when each step's chip stops being the active one
CHANNELS = ("Bento · Archivos", "Bento · Sync", "Bento · Bandeja")  # real channel names, Spanish in every locale
QR_SIZE = 21
QR_MODULE = 3


def _qr_matrix() -> list[list[bool]]:
    """A deterministic QR-like matrix: three finder squares, timing lines and hashed filler. It encodes nothing."""
    grid = [[False] * QR_SIZE for _ in range(QR_SIZE)]
    reserved: set[tuple[int, int]] = set()
    for top, left in ((0, 0), (0, QR_SIZE - 7), (QR_SIZE - 7, 0)):
        for dy in range(-1, 8):
            for dx in range(-1, 8):
                y, x = top + dy, left + dx
                if 0 <= y < QR_SIZE and 0 <= x < QR_SIZE:
                    reserved.add((y, x))
                    ring = max(abs(dy - 3), abs(dx - 3))
                    grid[y][x] = ring == 3 or ring <= 1
    for i in range(8, QR_SIZE - 8):
        grid[6][i] = grid[i][6] = i % 2 == 0
        reserved.update({(6, i), (i, 6)})
    for y in range(QR_SIZE):
        for x in range(QR_SIZE):
            if (y, x) not in reserved:
                value = sin(y * 12.9898 + x * 78.233) * 43758.5453
                grid[y][x] = abs(value - int(value)) < 0.48
    return grid


def _qr_path(x: float, y: float) -> str:
    """The matrix as one path of horizontal runs, top-left module at (x, y)."""
    parts = []
    for row, cells in enumerate(_qr_matrix()):
        col = 0
        while col < QR_SIZE:
            if not cells[col]:
                col += 1
                continue
            end = col
            while end < QR_SIZE and cells[end]:
                end += 1
            run = (end - col) * QR_MODULE
            parts.append(f"M{x + col * QR_MODULE:g} {y + row * QR_MODULE:g}h{run}v{QR_MODULE}h-{run}z")
            col = end
    return "".join(parts)


def _pop(s: Scene, t: float) -> str:
    """Scale-and-fade in at `t` with a small overshoot; leaves with everything else."""
    hidden = {"opacity": 0, "transform": "scale(.5)"}
    shown = {"opacity": 1, "transform": "scale(1)"}
    keys = [
        (0, hidden),
        (t, hidden),
        (t + 0.2, {"opacity": 1, "transform": "scale(1.15)"}),
        (t + 0.4, shown),
        (OUT, shown, "ease-in"),
        (OUT + 0.4, {"opacity": 0, "transform": "scale(1)"}),
        (CYCLE, hidden),
    ]
    return s.track(keys, origin="center")


def _step_chip(s: Scene, cx: float, cy: float, index: int) -> str:
    """The numbered chip; it turns solid indigo while its step is the one playing."""
    c = s.c
    digit = str(index + 1)
    start, end = STARTS[index], ENDS[index]
    active = s.track(
        [(0, {"opacity": 0}), (start - 0.1, {"opacity": 0}), (start + 0.3, {"opacity": 1}),
         (end, {"opacity": 1}, "ease-in"), (end + 0.4, {"opacity": 0}), (CYCLE, {"opacity": 0})],
        base={"opacity": 0},
    )  # fmt: skip
    return (
        s.circle(cx, cy, 11, c.accent_soft)
        + s.text(cx, cy + 4, digit, 11.5, 600, c.accent_ink, "middle", "mono")
        + s.g(
            s.circle(cx, cy, 11, c.accent), s.text(cx, cy + 4, digit, 11.5, 600, c.key_fg, "middle", "mono"), cls=active
        )
    )


def _pill(s: Scene, x: float, y: float, label: str) -> tuple[str, float]:
    """A private-channel pill: a small lock and the channel's name. Returns (markup, width)."""
    c = s.c
    text_w = s.width(label, 11.5, 500)
    w = 8 + 11 + 5 + text_w + 10
    return (
        s.rect(x + 0.5, y + 0.5, w - 1, 21, 11, c.card, c.line)
        + s.icon("lock", x + 8, y + 5.5, 11, c.faint, 1.5)
        + s.text(x + 24, y + 15, label, 11.5, 500, c.ink)
    ), w


def _connect(s: Scene, x: float, y: float, w: float, h: float) -> str:
    """Step 1: a QR code is scanned twice, gets its check, and the three private channels appear."""
    c = s.c
    t0 = STARTS[0]
    tile = QR_SIZE * QR_MODULE + 18
    gap, pill_h, pill_gap = 16, 22, 6
    pill_w = max(_pill(s, 0, 0, label)[1] for label in CHANNELS)
    left = round(x + (w - tile - gap - pill_w) / 2)
    top = round(y + (h - tile) / 2)
    parts = [
        s.card(left, top, tile, tile, 10),
        s.path(_qr_path(left + 9, top + 9), c.ink, extra='shape-rendering="crispEdges"'),
    ]

    travel = tile - 14
    up, down = "translate(0,0)", f"translate(0,{travel}px)"
    sweep = s.track(
        [
            (0, {"opacity": 0, "transform": up}),
            (t0, {"opacity": 0, "transform": up}),
            (t0 + 0.2, {"opacity": 1, "transform": up}, "ease-in-out"),
            (t0 + 1.2, {"opacity": 1, "transform": down}),
            (t0 + 1.35, {"opacity": 0, "transform": down}, "steps(1,end)"),
            (t0 + 1.4, {"opacity": 0, "transform": up}),
            (t0 + 1.6, {"opacity": 1, "transform": up}, "ease-in-out"),
            (t0 + 2.6, {"opacity": 1, "transform": down}),
            (t0 + 2.8, {"opacity": 0, "transform": down}),
            (CYCLE, {"opacity": 0, "transform": down}),
        ],
        base={"opacity": 0},
    )
    parts.append(
        s.g(
            s.rect(left + 5, top + 1, tile - 10, 6, 2, c.accent, extra='opacity=".14"'),
            s.rect(left + 5, top + 6, tile - 10, 2, 1, c.accent),
            cls=sweep,
        )
    )

    bx, by = left + tile - 3, top + 3
    badge = s.circle(bx, by, 10, c.success_soft, c.well, 2) + s.check(bx, by, 11, c.success_ink, 1.7)
    parts.append(s.g(badge, cls=_pop(s, t0 + 2.9)))

    pills_top = y + (h - 3 * pill_h - 2 * pill_gap) / 2
    for i, label in enumerate(CHANNELS):
        pill = _pill(s, left + tile + gap, pills_top + i * (pill_h + pill_gap), label)[0]
        parts.append(s.g(pill, cls=s.show(t0 + 3.3 + i * 0.22, OUT, dy=0, dx=-6, dur=0.45)))
    return "".join(parts)


def _folders(s: Scene, x: float, y: float, w: float, h: float, names: list[str]) -> str:
    """Step 2: three folders upload one after another; each bar fills and earns its check."""
    c, m = s.c, s.ctx.mobile
    t0 = STARTS[1]
    row_h, row_gap, square = (30, 6, 20) if m else (32, 6, 22)
    inset = 14 if m else 12
    row_x, row_w = x + inset, w - inset * 2
    top = y + (h - 3 * row_h - 2 * row_gap) / 2
    name_x = row_x + 6 + square + 8
    bar_x = name_x + max(s.width(name, 12.5, 500) for name in names) + 12
    bar_w = row_x + row_w - 32 - bar_x
    parts = []
    for i, name in enumerate(names):
        ry = top + i * (row_h + row_gap)
        mid = ry + row_h / 2
        start = t0 + 0.2 + i * 1.25
        fill = s.track(
            [
                (0, {"opacity": 1, "transform": "scaleX(0)"}),
                (start, {"opacity": 1, "transform": "scaleX(0)"}, "ease-in-out"),
                (start + 1.05, {"opacity": 1, "transform": "scaleX(1)"}),
                (OUT, {"opacity": 1, "transform": "scaleX(1)"}, "ease-in"),
                (OUT + 0.4, {"opacity": 0, "transform": "scaleX(1)"}, "steps(1,end)"),
                (CYCLE, {"opacity": 0, "transform": "scaleX(0)"}),
            ],
            origin="left center",
        )
        parts += [
            s.card(row_x, ry, row_w, row_h, 9),
            s.rect(row_x + 6, mid - square / 2, square, square, 6, c.folder_soft),
            s.icon("folder", row_x + 6 + (square - 13) / 2, mid - 6.5, 13, c.folder, 1.6),
            s.text(name_x, mid + 4.5, name, 12.5, 500),
            s.rect(bar_x, mid - 1.5, bar_w, 3, 1.5, c.line),
            s.rect(bar_x, mid - 1.5, bar_w, 3, 1.5, c.accent, cls=fill),
            s.g(s.check(row_x + row_w - 16, mid, 13, c.success, 1.8), cls=_pop(s, start + 1.05)),
        ]
    return "".join(parts)


def _kit(s: Scene, x: float, y: float, w: float, h: float, label: str) -> str:
    """Step 3: the recovery kit is written down group by group, then the sheet glows once."""
    c = s.c
    t0 = STARTS[2]
    chip, chip_w = s.chip(0, 0, "PDF", 11, c.muted, c.well, h=20, pad=7, font="mono")
    label_w = s.width(label, 12, 600)
    card_w = max(176, 14 + 15 + 7 + label_w + 14 + chip_w + 12)
    pitch, dot = 13, 2.2
    card_h = 46 + 2 * pitch + 16
    cx, cy = round(x + (w - card_w) / 2), round(y + (h - card_h) / 2)
    parts = [
        s.card(cx, cy, card_w, card_h, 10),
        s.icon("key-round", cx + 14, cy + 12.5, 15, c.accent_ink, 1.6),
        s.text(cx + 36, cy + 24.5, label, 12, 600),
        s.at(cx + card_w - 12 - chip_w, cy + 10, chip),
        s.line(cx + 14, cy + 37.5, cx + card_w - 14, cy + 37.5, c.line),
    ]
    group_w = 3 * 7 + dot * 2
    group_gap = (card_w - 28 - 4 * group_w) / 3
    for row in range(3):
        for col in range(4):
            gx = cx + 14 + col * (group_w + group_gap) + dot
            gy = cy + 37.5 + 14 + row * pitch
            dots = "".join(s.circle(gx + k * 7, gy, dot, c.faint) for k in range(4))
            parts.append(s.g(dots, cls=s.show(t0 + 0.2 + (row * 4 + col) * 0.17, OUT, dy=0, dx=-3, dur=0.3)))
    glow_at = t0 + 0.2 + 12 * 0.17 + 0.45
    glow = s.track(
        [
            (0, {"opacity": 0, "transform": "scale(1)"}),
            (glow_at, {"opacity": 0, "transform": "scale(1)"}, "ease-out"),
            (glow_at + 0.4, {"opacity": 0.9, "transform": "scale(1)"}, "ease-in-out"),
            (glow_at + 1.3, {"opacity": 0, "transform": "scale(1.035)"}),
            (CYCLE, {"opacity": 0, "transform": "scale(1)"}),
        ],
        base={"opacity": 0},
        origin="center",
    )
    parts.append(s.rect(cx - 3.5, cy - 3.5, card_w + 7, card_h + 7, 13, None, c.accent, 1.5, cls=glow))
    turn = f"rotate(-2.5 {cx + card_w / 2:g} {cy + card_h / 2:g})"
    return s.g(*parts, transform=turn)


def build(ctx: Ctx) -> Scene:
    t = ctx.pick(T)
    m = ctx.mobile
    s = Scene(ctx, 0, title=t.title, desc=t.desc, cycle=CYCLE)
    c, w = s.c, s.w
    markup, top = s.heading(t.eyebrow, t.heading)
    s.add(markup)

    inner = 16
    title_size, body_size, body_lh = (14, 12, 18) if m else (15, 13, 19)
    box_w = w if m else (w - 2 * GAP) / 3
    text_w = box_w - inner * 2 - 2
    steps = [(t.t1, t.b1), (t.t2, t.b2), (t.t3, t.b3)]
    titles = [s.wrap(title, title_size, text_w - (32 if m else 0), 600) for title, _ in steps]
    bodies = [s.wrap(body, body_size, text_w) for _, body in steps]

    def illustration(index: int, x: float, y: float, bw: float, bh: float) -> str:
        if index == 0:
            return _connect(s, x, y, bw, bh)
        if index == 1:
            return _folders(s, x, y, bw, bh, t.folders.split("|"))
        return _kit(s, x, y, bw, bh, t.kit)

    def step(index: int, x: float, y: float, h: float) -> None:
        parts = [s.comp(x, y, box_w, h), _step_chip(s, x + inner + 11, y + inner + 11, index)]
        if m:
            ty = y + inner + 16
            for line in titles[index]:
                parts.append(s.text(x + inner + 32, ty, line, title_size, 600))
                ty += 19
            well_y = ty - 19 + 20
            well_h = 116
        else:
            well_y, well_h = y + inner + 22 + 12, 132
        parts.append(s.rect(x + inner, well_y, box_w - inner * 2, well_h, 12, c.well))
        parts.append(illustration(index, x + inner, well_y, box_w - inner * 2, well_h))
        ty = well_y + well_h + (25 if m else 30)
        if not m:
            for line in titles[index]:
                parts.append(s.text(x + inner + 1, ty, line, title_size, 600))
                ty += 20
            ty += 3
        for line in bodies[index]:
            parts.append(s.text(x + inner + 1, ty, line, body_size, 400, c.muted))
            ty += body_lh
        s.add(*parts)

    if m:
        y = top
        for index in range(3):
            h = inner + 16 + (len(titles[index]) - 1) * 19 + 20 + 116 + 25 + (len(bodies[index]) - 1) * body_lh + 20
            step(index, 0, y, h)
            y += h + GAP
        s.h = y - GAP + PAD
    else:
        h = max(inner + 34 + 132 + 30 + len(titles[i]) * 20 + 3 + (len(bodies[i]) - 1) * body_lh + 22 for i in range(3))
        for index in range(3):
            step(index, index * (box_w + GAP), top, h)
        s.h = top + h + PAD
    return s


SCENES = {"how": build}
