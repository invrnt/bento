"""Features ("Every day"): a bento grid of what you do with Bento, one small live illustration per tile.

Every tile rests in its finished state and replays its own short story once per cycle, staggered so that
only one tile moves at a time.
"""

from kit import GAP, ICONS, PAD, Ctx, Scene, n

THEMED = True

T = {
    "en": {
        "title": "Every day with Bento: photos by date, search inside files, Telegram inbox, devices, trash, Android.",
        "desc": "A grid of six tiles. Photos from phone and computer in one timeline grouped by month; search by "
        "the text inside photos and PDFs, recognized on your computer; forward anything to the “Bento · Bandeja” "
        "channel in Telegram; add a device with one code and four matching emojis; deleted items wait 30 days in "
        "the trash; and Bento for Android with camera roll backup, sharing, free up space and fingerprint lock.",
        "eyebrow": "Every day",
        "heading": "Everything in its place",
        "photos_t": "Your photos, by date",
        "photos_b": "Phone and computer in one timeline, grouped by month. Lists use thumbnails, never the originals.",
        "month": "August 2026",
        "search_t": "Search the text inside photos and PDFs",
        "search_b": "Text recognition runs on your computer. Optional search by meaning, also local.",
        "query": "rental contract",
        "pdf_name": "Rental contract.pdf",
        "pdf_pre": "…this ",
        "pdf_post": " begins on…",
        "img_name": "Receipt photo.jpg",
        "img_pre": "Paid: ",
        "img_post": ", August",
        "inbox_t": "Send it from Telegram",
        "inbox_b": "Forward anything to “Bento · Bandeja” from your phone and it lands in your library.",
        "inbox_file": "Invoice.pdf",
        "device_t": "Add a device with one code",
        "device_b": "Type the code on the new device and check that the four emojis match on both screens.",
        "trash_t": "Deleting is not final",
        "trash_b": "Everything waits 30 days in the trash before it is gone.",
        "trash_file": "Notes.docx",
        "days": "30 days",
        "android_t": "Bento for Android",
        "android_b": "Camera roll backup, share to Bento from any app, free up space with what is already safe, "
        "fingerprint lock.",
        "chips": "Backup|Share|Free up space|Lock",
    },
    "es": {
        "title": "Cada día con Bento: fotos por fecha, búsqueda dentro de los archivos, bandeja de Telegram, "
        "equipos, papelera y Android.",
        "desc": "Una cuadrícula de seis casillas. Fotos del teléfono y del computador en una sola línea de tiempo "
        "agrupada por mes; búsqueda por el texto de tus fotos y PDF, reconocido en tu computador; reenvía lo que "
        "sea al canal «Bento · Bandeja» de Telegram; añade un equipo con un código y cuatro emojis que coinciden; "
        "lo borrado espera 30 días en la papelera; y Bento para Android con respaldo de la cámara, compartir, "
        "liberar espacio y bloqueo con huella.",
        "eyebrow": "Cada día",
        "heading": "Todo en su lugar",
        "photos_t": "Tus fotos, por fecha",
        "photos_b": "Teléfono y computador en una sola línea de tiempo, agrupada por mes. Las listas usan "
        "miniaturas, nunca los originales.",
        "month": "Agosto de 2026",
        "search_t": "Busca por el texto de tus fotos y PDF",
        "search_b": "El reconocimiento de texto ocurre en tu computador. Búsqueda por significado opcional, "
        "también local.",
        "query": "contrato de arriendo",
        "pdf_name": "Contrato de arriendo.pdf",
        "pdf_pre": "…este ",
        "pdf_post": " inicia el…",
        "img_name": "Foto del recibo.jpg",
        "img_pre": "Pago: ",
        "img_post": ", agosto",
        "inbox_t": "Mándalo desde Telegram",
        "inbox_b": "Reenvía lo que sea a «Bento · Bandeja» desde tu móvil y aparece en tu biblioteca.",
        "inbox_file": "Factura.pdf",
        "device_t": "Añade un equipo con un código",
        "device_b": "Escribe el código en el equipo nuevo y comprueba que los cuatro emojis coinciden en las dos "
        "pantallas.",
        "trash_t": "Borrar no es definitivo",
        "trash_b": "Todo espera 30 días en la papelera antes de irse.",
        "trash_file": "Notas.docx",
        "days": "30 días",
        "android_t": "Bento para Android",
        "android_b": "Respaldo de la cámara, compartir a Bento desde cualquier app, liberar espacio con lo ya "
        "respaldado y bloqueo con huella.",
        "chips": "Respaldo|Compartir|Liberar espacio|Bloqueo",
    },
}

CYCLE = 22.0
# When each tile replays its story: one idea at a time across the grid.
PHOTOS, SEARCH, INBOX, DEVICE, TRASH, ANDROID = 1.0, 3.5, 7.0, 10.5, 14.8, 18.3
CODE = "K7Q2-MXR9-T4WA"  # the example pairing code of docs/user/en/add-a-device.md
EMOJIS = ("🦊", "🍋", "🚲", "🌙")
CHIP_ICONS = ("camera", "share-2", "hard-drive", "fingerprint")
EMOJI_FONTS = "'Apple Color Emoji','Segoe UI Emoji','Noto Color Emoji',sans-serif"
HOLD = "steps(1,end)"
REST = {"opacity": 1, "transform": "translate(0,0)"}


# --- private motion helpers: the drawn state is the rest state, and it is replayed once per cycle -------------


def _replay(s: Scene, t_in: float, t_out: float, *, dx: float = 0.0, dy: float = 5.0, dur: float = 0.45) -> str:
    """Visible at rest; fades out at `t_out` and comes back at `t_in` (fade and slide), then stays."""
    hidden = {"opacity": 0, "transform": f"translate({n(dx)}px,{n(dy)}px)"}
    gone = {"opacity": 0, "transform": "translate(0,0)"}
    keys = [(0, REST), (t_out, REST, "ease-in"), (t_out + 0.3, gone, HOLD), (t_in, hidden), (t_in + dur, REST),
            (CYCLE, REST)]  # fmt: skip
    return s.track(keys)


def _pop(s: Scene, t_in: float, t_out: float) -> str:
    """Visible at rest; fades out at `t_out` and pops back (scale) at `t_in`."""
    keys = [
        (0, {"opacity": 1, "transform": "scale(1)"}),
        (t_out, {"opacity": 1, "transform": "scale(1)"}, "ease-in"),
        (t_out + 0.3, {"opacity": 0, "transform": "scale(1)"}, HOLD),
        (t_in, {"opacity": 0, "transform": "scale(.4)"}),
        (t_in + 0.25, {"opacity": 1, "transform": "scale(1.2)"}),
        (t_in + 0.45, {"opacity": 1, "transform": "scale(1)"}),
        (CYCLE, {"opacity": 1, "transform": "scale(1)"}),
    ]
    return s.track(keys, origin="center")


def _typed(s: Scene, x, y, value, segments, clear, box, *, size, weight=400, font="ui") -> str:
    """Text that is complete at rest, cleared at `clear` and typed again in `segments`.

    `segments` is a list of `(t0, t1, first, last)`: characters `first..last` are typed between t0 and t1.
    `box` is the field's inner rectangle; the cover that hides the untyped part is clipped to it.
    """
    c = s.c
    full = s.width(value, size, weight, font)

    def key(at: float, chars: int, easing: str):
        shift = s.width(value[:chars], size, weight, font)
        return at, {"transform": f"translate({n(shift)}px,0)", "opacity": 1}, easing

    keys = [key(0, len(value), HOLD), key(clear, 0, HOLD)]
    for t0, t1, first, last in segments:
        keys += [key(t0, first, f"steps({last - first},end)"), key(t1, last, HOLD)]
    keys.append(key(CYCLE, len(value), HOLD))
    cover = s.track(keys, base={"opacity": 0})
    blink = s.loop({0: {"opacity": 1}, 50: {"opacity": 1}, 51: {"opacity": 0}, 100: {"opacity": 0}}, 1.1)
    shield = s.rect(x - 1, y - size * 1.05, full + 6, size * 1.5, 0, c.card)
    caret = s.rect(x + 1.5, y - size * 0.86, 1.5, size * 1.1, 0.75, c.accent, cls=blink)
    clip = s.clip(*box)
    return s.text(x, y, value, size, weight, c.ink, font=font) + s.g(
        s.g(shield, caret, cls=cover), extra=f'clip-path="url(#{clip})"'
    )


def _emoji(x: float, y: float, glyph: str, size: float = 16) -> str:
    """One emoji centered at x on baseline y; drawn by the system emoji font, so it stays out of the subsets."""
    return (
        f'<text x="{n(x)}" y="{n(y)}" font-size="{n(size)}" text-anchor="middle" '
        f'font-family="{EMOJI_FONTS}">{glyph}</text>'
    )


def _heart(s: Scene, cx: float, cy: float, size: float) -> str:
    """A filled favorite heart on a small card-colored disc (kit icons are stroke only)."""
    c = s.c
    scale = size / 24
    shapes = "".join(s.path(attrs["d"], c.shu, c.shu, 2) for tag, attrs in ICONS["heart"] if tag == "path")
    mark = s.g(shapes, transform=f"translate({n(cx - size / 2)} {n(cy - size / 2 + 0.4)}) scale({n(scale)})")
    return s.circle(cx, cy, size * 0.86, c.card) + mark


def _badge(s: Scene, cx: float, cy: float, r: float = 9) -> str:
    """A small "done" disc with a check."""
    c = s.c
    return s.circle(cx, cy, r, c.success, c.comp, 2) + s.check(cx, cy, r * 1.25, c.ink_inverse, 1.7)


# --- text ---------------------------------------------------------------------------------------------------


def _copy(s: Scene, x: float, y: float, w: float, title: str, body: str) -> tuple[str, float]:
    """Tile title and body with the top of the title at `y`. Returns (markup, height)."""
    c, m = s.c, s.ctx.mobile
    size, t_lh, b_size, b_lh = (14, 19, 12, 18) if m else (15, 20, 13, 19)
    parts = []
    base = y + (11 if m else 12)
    for i, line in enumerate(s.wrap(title, size, w, 600)):
        base = y + (11 if m else 12) + i * t_lh
        parts.append(s.text(x, base, line, size, 600))
    base += 3
    # "Bento · Bandeja" is one name: keep it on one line.
    for line in s.wrap(body.replace(" · ", "~·~"), b_size, w):
        base += b_lh
        parts.append(s.text(x, base, line.replace("~", " "), b_size, 400, c.muted))
    return "".join(parts), base + 4 - y


# --- illustrations: each draws inside (x, y, w, h) -------------------------------------------------------------


def _photos(s: Scene, t, x: float, y: float, w: float, h: float) -> str:
    c, m = s.c, s.ctx.mobile
    cols, rows, gap = (4 if m else 6), 2, 6
    top = y + 22
    tile_w = (w - (cols - 1) * gap) / cols
    tile_h = (h - 22 - (rows - 1) * gap) / rows
    out = PHOTOS - 0.6
    parts = [
        s.icon("calendar", x, y, 13, c.faint, 1.5),
        s.text(x + 19, y + 11, t.month, 12, 600),
    ]
    favorite = ""
    for i in range(cols * rows):
        col, row = i % cols, i // cols
        tx, ty = x + col * (tile_w + gap), top + row * (tile_h + gap)
        photo = s.photo(tx, ty, tile_w, tile_h, seed=i * 7 + 3 * row, r=8)
        parts.append(s.g(photo, cls=_replay(s, PHOTOS + 0.2 + i * 0.09, out)))
        if i == cols - 2:
            when = PHOTOS + 0.2 + cols * rows * 0.09 + 0.6
            favorite = s.g(_heart(s, tx + tile_w - 13, ty + 13, 10.5), cls=_pop(s, when, out))
    return "".join(parts) + favorite


def _search(s: Scene, t, x: float, y: float, w: float, h: float) -> str:
    c, m = s.c, s.ctx.mobile
    field_h, row_h = 34, 40
    end = SEARCH + len(t.query) / 13
    query = _typed(s, x + 36, y + 21.5, t.query, [(SEARCH, end, 0, len(t.query))], SEARCH - 0.4,
                   (x + 30, y + 2, w - 32, field_h - 4), size=13)  # fmt: skip
    parts = [s.card(x, y, w, field_h, 10), s.icon("search", x + 11, y + 9, 16, c.faint), query]

    name_size, snip = (12, 11) if m else (12.5, 12)
    rows = (
        (t.pdf_name, t.pdf_pre, t.pdf_post, "pdf"),
        (t.img_name, t.img_pre, t.img_post, "image"),
    )
    for i, (name, pre, post, kind) in enumerate(rows):
        ry = y + field_h + 6 + i * (row_h + 4)
        if kind == "pdf":
            thumb = s.rect(x + 6, ry + 6, 28, 28, 7, c.pdf_soft) + s.icon("file-text", x + 12, ry + 12, 16, c.pdf)
        else:
            thumb = s.photo(x + 6, ry + 6, 28, 28, seed=1, r=7)
        tx = x + 44
        room = w - 44 - 10
        hit_x = tx + s.width(pre, snip)
        hit_w = s.width(t.query, snip)
        lead = s.width(post[: len(post) - len(post.lstrip())], snip)
        tail = s.fit(post.strip(), snip, max(0.0, room - (hit_x - tx) - hit_w - lead))
        row = s.g(
            s.card(x, ry, w, row_h, 10),
            thumb,
            s.text(tx, ry + 17, s.fit(name, name_size, room, 500), name_size, 500),
            s.rect(hit_x - 2, ry + 32 - snip * 0.95, hit_w + 4, snip * 1.35, 3, c.accent_soft),
            s.text(tx, ry + 32, pre.strip(), snip, 400, c.muted),
            s.text(hit_x, ry + 32, t.query, snip, 400, c.accent_ink),
            s.text(hit_x + hit_w + lead, ry + 32, tail, snip, 400, c.muted),
            cls=_replay(s, end + 0.35 + i * 0.35, SEARCH - 0.7),
        )
        parts.append(row)
    return "".join(parts)


def _inbox(s: Scene, t, x: float, y: float, w: float, h: float) -> str:
    c = s.c
    w = min(w, 252)
    out = INBOX - 0.7
    tile = 52
    tile_x, tile_y = x + w - tile, y + (h - tile) / 2
    mid = y + h / 2
    name_w = s.width(t.inbox_file, 12, 500)
    chip_w = 9 + 15 + 6 + name_w + 11
    bubble_w, bubble_h = chip_w + 16, 46
    bubble_y = mid - bubble_h / 2
    # A sent message: every corner round except the one that points at the sender.
    shape = (
        f"M{n(x + 14)} {n(bubble_y)}h{n(bubble_w - 28)}a14 14 0 0 1 14 14v{n(bubble_h - 18)}a4 4 0 0 1 -4 4"
        f"h{n(24 - bubble_w)}a14 14 0 0 1 -14 -14v{n(28 - bubble_h)}a14 14 0 0 1 14 -14Z"
    )
    bubble = s.g(
        s.path(shape, c.accent_soft),
        s.card(x + 8, bubble_y + 8, chip_w, 30, 9),
        s.icon("file-text", x + 17, bubble_y + 15.5, 15, c.pdf),
        s.text(x + 38, bubble_y + 27.5, t.inbox_file, 12, 500),
        cls=_replay(s, INBOX, out, dx=18, dy=0, dur=0.55),
    )
    arrow = s.g(s.arrow(x + bubble_w + 9, mid, tile_x - 9, mid, c.faint), cls=_replay(s, INBOX + 0.9, out, dx=-5, dy=0))
    done = s.g(_badge(s, tile_x + tile - 5, tile_y + 5), cls=_pop(s, INBOX + 1.6, out))
    return (
        bubble
        + arrow
        + s.card(tile_x, tile_y, tile, tile, 14)
        + s.icon("inbox", tile_x + 15, tile_y + 15, 22, c.accent_ink)
        + done
    )


def _device(s: Scene, t, x: float, y: float, w: float, h: float) -> str:
    c = s.c
    out = DEVICE - 0.7
    field_h = 36
    code_w = s.width(CODE, 15, 600, "mono")
    segments = [(DEVICE + i * 0.7, DEVICE + i * 0.7 + 0.4, first, last) for i, (first, last) in
                enumerate(((0, 4), (4, 9), (9, 14)))]  # fmt: skip
    code = _typed(s, x + (w - code_w) / 2, y + 23.5, CODE, segments, DEVICE - 0.5, (x + 2, y + 2, w - 4, field_h - 4),
                  size=15, weight=600, font="mono")  # fmt: skip
    well_y = y + field_h + 8
    well_h = h - field_h - 8
    step, glyph_w, badge_r = 30, 16 * 1.3, 9
    group_w = 3 * step + glyph_w + 12 + badge_r * 2
    gx = x + (w - group_w) / 2
    parts = [s.card(x, y, w, field_h, 10), code, s.rect(x, well_y, w, well_h, 10, c.well)]
    for i, glyph in enumerate(EMOJIS):
        mark = _emoji(gx + glyph_w / 2 + i * step, well_y + well_h / 2 + 5.5, glyph)
        parts.append(s.g(mark, cls=_replay(s, DEVICE + 2.2 + i * 0.28, out, dy=4, dur=0.35)))
    badge = _badge(s, gx + 3 * step + glyph_w + 12 + badge_r, well_y + well_h / 2, badge_r)
    parts.append(s.g(badge, cls=_pop(s, DEVICE + 3.6, out)))
    return "".join(parts)


def _trash(s: Scene, t, x: float, y: float, w: float, h: float) -> str:
    c = s.c
    w = min(w, 252)
    out = TRASH - 0.6
    tile = 48
    tile_x, tile_y = x + w - tile, y + (h - tile) / 2
    row_h = 36
    row_y = y + (h - row_h) / 2
    row_w = 7 + 22 + 7 + s.width(t.trash_file, 12, 500) + 10
    travel = tile_x + tile / 2 - (x + row_w / 2)
    away = {"opacity": 0, "transform": f"translate({n(travel)}px,0)"}
    slide = s.track(
        [
            (0, REST),
            (TRASH, REST, "cubic-bezier(.5,0,.6,1)"),
            (TRASH + 0.6, away, HOLD),
            (TRASH + 2.5, away),
            (TRASH + 3.1, REST),
            (CYCLE, REST),
        ]
    )
    row = s.g(
        s.card(x, row_y, row_w, row_h, 10),
        s.rect(x + 7, row_y + 7, 22, 22, 6, c.doc_soft),
        s.icon("file-text", x + 11, row_y + 11, 14, c.doc),
        s.text(x + 36, row_y + 22.3, t.trash_file, 12, 500),
        cls=slide,
    )
    centre = (x + row_w + tile_x) / 2
    chip, chip_w = s.chip(0, 0, t.days, 11.5, c.muted, c.card, c.line, h=22, pad=7, font="mono")
    days = s.g(s.at(centre - chip_w / 2, y + h / 2 - 25, chip), cls=_replay(s, TRASH + 0.9, out, dy=4))
    undo = s.icon("rotate-ccw", centre - 8, y + h / 2 + 5, 16, c.accent_ink)
    restore = s.g(undo, cls=_replay(s, TRASH + 1.9, out, dy=4))
    return (
        row
        + s.card(tile_x, tile_y, tile, tile, 14)
        + s.icon("trash-2", tile_x + 13, tile_y + 13, 22, c.muted)
        + days
        + restore
    )


def _chips(s: Scene, t, x: float, y: float, widths: list[float], per_row: int, chip_h: float) -> str:
    """Android feature chips; each lights up in turn. `widths` gives every chip's width."""
    c = s.c
    parts = []
    cx, cy = x, y
    for i, (label, icon) in enumerate(zip(t.chips.split("|"), CHIP_ICONS, strict=True)):
        if i and i % per_row == 0:
            cx, cy = x, cy + chip_h + GAP
        at = ANDROID + i * 0.7
        lit = s.track(
            [(0, {"opacity": 0}), (at, {"opacity": 0}), (at + 0.3, {"opacity": 1}), (at + 0.85, {"opacity": 1}),
             (at + 1.25, {"opacity": 0}), (CYCLE, {"opacity": 0})],
            base={"opacity": 0},
        )  # fmt: skip
        chip_w = widths[i]
        parts.append(
            s.card(cx, cy, chip_w, chip_h, 11)
            + s.g(s.rect(cx + 0.5, cy + 0.5, chip_w - 1, chip_h - 1, 11, c.accent_soft, c.accent_soft), cls=lit)
            + s.icon(icon, cx + 12, cy + (chip_h - 16) / 2, 16, c.accent_ink)
            + s.text(cx + 35, cy + chip_h / 2 + 4.3, label, 12, 500)
        )
        cx += chip_w + GAP
    return "".join(parts)


# --- scene --------------------------------------------------------------------------------------------------


def build(ctx: Ctx) -> Scene:
    t = ctx.pick(T)
    m = ctx.mobile
    s = Scene(ctx, 0, title=t.title, desc=t.desc, cycle=CYCLE)
    w = s.w
    head, top = s.heading(t.eyebrow, t.heading)
    s.add(head)
    pad = 16 if m else 20
    between = 16  # illustration to title

    def need(tile_w: float, ill_h: float, title: str, body: str) -> float:
        return pad + ill_h + between + _copy(s, 0, 0, tile_w - pad * 2, title, body)[1] + pad - 2

    def tile(x: float, y: float, tile_w: float, tile_h: float, ill_h: float, draw, title: str, body: str) -> None:
        inner = tile_w - pad * 2
        s.add(
            s.comp(x, y, tile_w, tile_h),
            draw(s, t, x + pad, y + pad, inner, ill_h),
            _copy(s, x + pad, y + pad + ill_h + between, inner, title, body)[0],
        )

    big = (
        (_photos, 132 if m else 124, t.photos_t, t.photos_b),
        (_search, 124, t.search_t, t.search_b),
    )
    small = (
        (_inbox, 76, t.inbox_t, t.inbox_b),
        (_device, 76, t.device_t, t.device_b),
        (_trash, 76, t.trash_t, t.trash_b),
    )
    labels = t.chips.split("|")
    chip_h = 36

    if m:
        y = top
        for draw, ill_h, title, body in (*big, *small):
            tile_h = need(w, ill_h, title, body)
            tile(0, y, w, tile_h, ill_h, draw, title, body)
            y += tile_h + GAP
        inner = w - pad * 2
        copy, copy_h = _copy(s, pad, y + pad, inner, t.android_t, t.android_b)
        chips_y = y + pad + copy_h + 12
        android_h = chips_y + chip_h * 2 + GAP + pad - y
        widths = [(inner - GAP) / 2] * 4
        s.add(s.comp(0, y, w, android_h), copy, _chips(s, t, pad, chips_y, widths, 2, chip_h))
        s.h = y + android_h + PAD
        return s

    y = top
    for row in (big, small):
        tile_w = (w - GAP * (len(row) - 1)) / len(row)
        row_h = max(need(tile_w, ill_h, title, body) for _, ill_h, title, body in row)
        for i, (draw, ill_h, title, body) in enumerate(row):
            tile(i * (tile_w + GAP), y, tile_w, row_h, ill_h, draw, title, body)
        y += row_h + GAP

    pad_x = 24
    widths = [35 + s.width(label, 12, 500) + 14 for label in labels]
    chips_w = sum(widths) + GAP * (len(widths) - 1)
    copy, copy_h = _copy(s, pad_x, 0, w - pad_x * 2 - chips_w - 32, t.android_t, t.android_b)
    android_h = max(copy_h, chip_h) + pad * 2 + 2
    s.add(
        s.comp(0, y, w, android_h),
        s.at(0, y + (android_h - copy_h) / 2 + 1, copy),
        _chips(s, t, w - pad_x - chips_w, y + (android_h - chip_h) / 2, widths, len(widths), chip_h),
    )
    s.h = y + android_h + PAD
    return s


SCENES = {"features": build}
