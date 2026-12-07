"""Contribute: the open-source section and the page's closing. "Open the box."

The architecture is drawn as a small bento box whose cells fill in and light up one after another, the two
commands a contributor needs are typed in a terminal well, and the page closes with the mark and its ume.
"""

from kit import GAP, PAD, Ctx, Scene

THEMED = True

T = {
    "en": {
        "title": "Bento is free software: open the box.",
        "desc": "Bento is free software under AGPL-3.0. One Python package runs the API and the worker on every "
        "device, with a React interface, an Electron host, an Android app and a stateless pairing relay; your own "
        "Telegram keeps the encrypted blobs and the sync log. Start with make setup && make up and "
        "scripts/local-ci.sh --light. Everything in its place.",
        "eyebrow": "Open source",
        "heading": "Open the box",
        "free": "Free software, AGPL-3.0",
        "free_body": "Use it, study it, change it and share it. If you distribute a modified version or offer it "
        "as a network service, publish its code under the same license.",
        "arch": "One package, every device",
        "package": "bento package",
        "api": "FastAPI, local only",
        "worker": "backup, sync, OCR",
        "web": "React interface",
        "desktop": "Electron host",
        "android": "Kotlin + Compose",
        "relay": "pairing only, stateless",
        "telegram": "your Telegram",
        "telegram_sub": "encrypted blobs and sync log",
        "start": "Start here",
        "start_body": "Small, focused pull requests. Tests in the same change. Every pull request gets automatic "
        "checks.",
        "closing": "Everything in its place.",
    },
    "es": {
        "title": "Bento es software libre: abre la caja.",
        "desc": "Bento es software libre bajo AGPL-3.0. Un solo paquete de Python ejecuta la API y el worker en "
        "todos tus equipos, con una interfaz React, un anfitrión Electron, una app para Android y un relay de "
        "emparejamiento sin estado; tu propio Telegram guarda los blobs cifrados y el registro de sync. Empieza "
        "con make setup && make up y scripts/local-ci.sh --light. Todo en su lugar.",
        "eyebrow": "Código abierto",
        "heading": "Abre la caja",
        "free": "Software libre, AGPL-3.0",
        "free_body": "Úsalo, estúdialo, modifícalo y compártelo. Si distribuyes una versión modificada o la "
        "ofreces como servicio en red, publica su código bajo la misma licencia.",
        "arch": "Un solo paquete, todos tus equipos",
        "package": "paquete bento",
        "api": "FastAPI, solo local",
        "worker": "respaldo, sync, OCR",
        "web": "interfaz React",
        "desktop": "anfitrión Electron",
        "android": "Kotlin + Compose",
        "relay": "solo emparejar, sin estado",
        "telegram": "tu Telegram",
        "telegram_sub": "blobs cifrados y registro de sync",
        "start": "Empieza aquí",
        "start_body": "Pull requests pequeños y enfocados. Pruebas en el mismo cambio. Cada pull request recibe "
        "revisiones automáticas.",
        "closing": "Todo en su lugar.",
    },
}

CYCLE = 20.0
OUT = CYCLE - 0.7  # everything that animates lets go here, so the loop restarts clean
FILL = 0.3  # the box's cells fill in
LIGHT = 2.2  # then light up one after another
TYPE = 8.8  # then the commands are typed
UME = 13.2  # and the ume lands last
STACK = ("Python", "FastAPI", "SQLite", "React", "Electron", "Kotlin", "Compose", "Cloudflare Workers")
COMMANDS = ("make setup && make up", "scripts/local-ci.sh --light")


def build(ctx: Ctx) -> Scene:
    t = ctx.pick(T)
    m = ctx.mobile
    s = Scene(ctx, 0, title=t.title, desc=t.desc, cycle=CYCLE)
    c, w = s.c, s.w
    head, top = s.heading(t.eyebrow, t.heading)
    s.add(head)

    pad = 16 if m else 20
    title_size = 14 if m else 15
    body_size, body_lh = (12, 18) if m else (13, 19)
    title_dy = pad + 13  # first baseline inside a compartment
    body_dy = title_dy + (24 if m else 26)

    # --- measure ----------------------------------------------------------------------------
    a_w = w if m else 330
    a_inner = a_w - pad * 2
    free_body = s.wrap(t.free_body, body_size, a_inner)
    chips_dy = body_dy + (len(free_body) - 1) * body_lh + 18
    chip_rows, used = [[]], 0.0
    for label in STACK:
        width = s.chip(0, 0, label, 11.5)[1]
        if used and used + width > a_inner:
            chip_rows.append([])
            used = 0.0
        chip_rows[-1].append((label, used))
        used += width + 6
    a_need = chips_dy + len(chip_rows) * 30 - 6 + pad

    b_w = w if m else 500
    box_w = b_w - pad * 2
    strip = 18  # the package label above api and worker
    left_h = 36 if m else 54
    inner_h = strip + left_h * 2 + 6
    right_h = (inner_h - 6) / 2
    box_dy, box_h = title_dy + 17, inner_h + 12
    conn = 22 if m else 26
    tile_h = 52 if m else 44
    b_need = box_dy + box_h + conn + tile_h + pad

    if m:
        a_box = (0, top, w, a_need)
        b_box = (0, top + a_need + GAP, w, b_need)
    else:
        row_h = max(a_need, b_need)
        a_box = (0, top, a_w, row_h)
        b_box = (a_w + GAP, top, b_w, row_h)
    start_y = b_box[1] + b_box[3] + GAP

    # --- A: free software -------------------------------------------------------------------
    ax, ay, _, ah = a_box
    chips_dy += ah - a_need  # the chips rest on the floor of the compartment
    part_a = [
        s.comp(*a_box),
        s.icon("scale", ax + pad, ay + title_dy - 13.5, 17, c.accent_ink),
        s.text(ax + pad + 25, ay + title_dy, t.free, title_size, 600),
    ]
    for i, line in enumerate(free_body):
        part_a.append(s.text(ax + pad, ay + body_dy + i * body_lh, line, body_size, 400, c.muted))
    for r, labels in enumerate(chip_rows):
        for label, offset in labels:
            x, y = ax + pad + offset, ay + chips_dy + r * 30
            part_a.append(s.chip(x, y, label, 11.5, c.muted, c.card, c.line)[0])
    s.add(*part_a)

    # --- B: the architecture as a bento box -------------------------------------------------
    bx, by, _, bh = b_box
    box_x = bx + pad
    tile_y = by + bh - pad - tile_h
    box_y = tile_y - conn - box_h
    s.add(
        s.comp(*b_box),
        s.text(bx + pad, by + title_dy, t.arch, title_size, 600),
        s.card(box_x, box_y, box_w, box_h, 14),
    )
    lx, cy0 = box_x + 6, box_y + 6
    lw = 104 if m else 142
    rx = lx + lw + 6
    rw = box_w - 12 - lw - 6
    half = (rw - 6) / 2
    android_w = half if m else 126
    row2 = cy0 + right_h + 6
    cells = [
        ("api", lx, cy0 + strip, lw, left_h),
        ("worker", lx, cy0 + strip + left_h + 6, lw, left_h),
        ("web", rx, cy0, half, right_h),
        ("desktop", rx + half + 6, cy0, half, right_h),
        ("android", rx, row2, android_w, right_h),
        ("relay", rx + android_w + 6, row2, rw - android_w - 6, right_h),
    ]
    label_w = s.width(t.package, 11, 500, "mono")
    s.add(s.text(lx + 4, cy0 + 11.5, t.package, 11, 500, c.faint, font="mono"))
    if lw - label_w > 40:
        s.add(s.line(lx + 4 + label_w + 8, cy0 + 8, lx + lw - 4, cy0 + 8, c.line_strong))
    for i, (name, x, y, cw, ch) in enumerate(cells):
        lit_at = LIGHT + i * 1.0
        lit = s.track(
            [
                (0, {"opacity": 0}),
                (lit_at, {"opacity": 0}, "ease-out"),
                (lit_at + 0.35, {"opacity": 1}),
                (lit_at + 0.95, {"opacity": 1}, "ease-in"),
                (lit_at + 1.4, {"opacity": 0}),
                (CYCLE, {"opacity": 0}),
            ],
            base={"opacity": 0},
        )
        glow = s.rect(x + 0.5, y + 0.5, cw - 1, ch - 1, 10, c.accent_soft, c.accent, 1, extra='stroke-opacity=".5"')
        parts = [s.rect(x, y, cw, ch, 10, c.well), s.g(glow, cls=lit)]
        if m:
            parts.append(s.text(x + 10, y + ch / 2 + 4, name, 11.5, 500, font="mono"))
        else:
            parts.append(s.text(x + 11, y + ch / 2 - 3, name, 11.5, 500, font="mono"))
            parts.append(s.text(x + 11, y + ch / 2 + 14, getattr(t, name), 11.5, 400, c.muted))
        s.add(s.g(*parts, cls=s.show(FILL + i * 0.15, OUT, dy=4, dur=0.45)))

    # your Telegram, reached only by the package: dots travel both ways along a dashed line
    link_x = lx + lw / 2
    link_y1, link_y2 = box_y + box_h + 3, tile_y - 3
    travel = link_y2 - link_y1
    s.add(s.line(link_x, link_y1, link_x, link_y2, c.line_strong, 1.2, extra='stroke-dasharray="1.5 4"'))
    for i in range(4):
        down = i % 2 == 0
        hop = s.loop(
            {
                0: {"transform": "translate(0,0)", "opacity": 0},
                25: {"opacity": 1},
                75: {"opacity": 1},
                100: {"transform": f"translate(0,{travel if down else -travel:.1f}px)", "opacity": 0},
            },
            2.8,
            ease="linear",
            delay=i * 0.7,
        )
        s.add(s.circle(link_x, link_y1 if down else link_y2, 1.9, c.accent, cls=hop))
    s.add(
        s.card(box_x, tile_y, box_w, tile_h, 12),
        s.icon("send", box_x + 14, tile_y + (13 if m else 13.5), 17, c.accent_ink),
    )
    if m:
        s.add(
            s.text(box_x + 42, tile_y + 22, t.telegram, 12, 500),
            s.text(box_x + 42, tile_y + 39, t.telegram_sub, 11, 400, c.muted),
        )
    else:
        s.add(
            s.text(box_x + 42, tile_y + 26.5, t.telegram, 12, 500),
            s.text(box_x + box_w - 16, tile_y + 26.5, t.telegram_sub, 11.5, 400, c.muted, "end"),
        )

    # --- Start here -------------------------------------------------------------------------
    mono = 11.5 if m else 12.5
    line_h = 20
    well_h = 62 if m else 64
    well_w = w - pad * 2 if m else 300
    start_body = s.wrap(t.start_body, body_size, w - pad * 2 if m else w - pad - 16 - well_w - 28)
    body_y = start_y + title_dy + (22 if m else 23)
    last_y = body_y + (len(start_body) - 1) * body_lh
    if m:
        well_x, well_y = pad, last_y + 16
        start_h = well_y + well_h + pad - start_y
    else:
        start_h = max(96, last_y + pad + 1 - start_y)
        well_x, well_y = w - 16 - well_w, start_y + (start_h - well_h) / 2
    s.add(
        s.comp(0, start_y, w, start_h),
        s.text(pad, start_y + title_dy, t.start, title_size, 600),
        *(s.text(pad, body_y + i * body_lh, line, body_size, 400, c.muted) for i, line in enumerate(start_body)),
        s.rect(well_x, well_y, well_w, well_h, 10, c.term),
    )
    prompt_x = well_x + 14
    text_x = prompt_x + s.width("$ ", mono, 400, "mono")
    first_y = well_y + (26 if m else 27)
    at, stops = TYPE, []
    for i, command in enumerate(COMMANDS):
        y = first_y + i * line_h
        typed, end = s.typed(text_x, y, command, at, cps=15, size=mono, out=OUT, caret=False)
        s.add(s.text(prompt_x, y, "$", mono, 400, c.term_accent, font="mono"), typed)
        stops.append((at, end, s.width(command, mono, 400, "mono"), i * line_h, len(command)))
        at = end + 0.5
    s.add(_caret(s, text_x, first_y, mono, stops))

    # --- closing: the mark, with its ume ----------------------------------------------------
    size = 36
    k = size / 32
    logo_x, logo_y = (w - size) / 2, start_y + start_h + (24 if m else 28)
    ume = s.track(
        [
            (0, {"transform": "scale(0)", "opacity": 1}),
            (UME, {"transform": "scale(0)", "opacity": 1}),
            (UME + 0.3, {"transform": "scale(1.35)", "opacity": 1}),
            (UME + 0.6, {"transform": "scale(1)", "opacity": 1}),
            (OUT, {"transform": "scale(1)", "opacity": 1}, "ease-in"),
            (OUT + 0.4, {"transform": "scale(1)", "opacity": 0}),
            (CYCLE, {"transform": "scale(0)", "opacity": 0}),
        ],
        origin="center",
    )
    s.add(
        s.logo(logo_x, logo_y, size, ume=False),
        s.circle(logo_x + 22.25 * k, logo_y + 22 * k, 2.75 * k, c.shu, cls=ume),
        s.text(w / 2, logo_y + size + 28, t.closing, 15, 600, anchor="middle"),
    )
    s.h = logo_y + size + 28 + 12 + PAD
    return s


def _caret(s: Scene, x: float, y: float, size: float, stops: list[tuple[float, float, float, float, int]]) -> str:
    """One block caret that follows the typing across several `typed` lines (the kit's caret is per line).

    `stops` holds, per line: start time, end time, text width, y offset and character count.
    """
    hold = "steps(1,end)"
    keys = [(0, {"transform": "translate(0,0)", "opacity": 0}, hold)]
    for i, (t0, end, width, dy, count) in enumerate(stops):
        if i == 0:
            keys.append((t0 - 0.6, {"transform": "translate(0,0)", "opacity": 1}, hold))
        keys.append((t0, {"transform": f"translate(0,{dy:.1f}px)", "opacity": 1}, f"steps({count},end)"))
        keys.append((end, {"transform": f"translate({width:.2f}px,{dy:.1f}px)", "opacity": 1}, hold))
    keys.append((OUT, {"transform": "translate(0,0)", "opacity": 0}, hold))
    keys.append((s.cycle, {"transform": "translate(0,0)", "opacity": 0}))
    follow = s.track(keys, base={"opacity": 0})
    blink = s.loop({0: {"opacity": 1}, 50: {"opacity": 1}, 51: {"opacity": 0}, 100: {"opacity": 0}}, 1.1)
    bar = s.rect(x + 1, y - size * 0.86, size * 0.52, size * 1.08, 1, s.c.term_fg, cls=blink)
    return s.g(bar, cls=follow)


SCENES = {"contribute": build}
