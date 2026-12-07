"""Hero: an ordinary README tidies itself into a bento tray. "Todo en su lugar."

For the first seconds the scene is drawn in GitHub's own typography, at native size, as the plain README
this could have been. Then every line goes to its place: the tray appears, compartment by compartment,
and the ume lands last, like in the app's loader.
"""

from kit import GAP, PAD, Ctx, Scene

THEMED = True

T = {
    "en": {
        "title": "Bento: your private cloud, with no storage limit, kept in your Telegram.",
        "desc": "What looks like a plain README tidies itself into a bento tray: photos and files, encrypted on "
        "your device, kept in your own Telegram, in order on Windows, macOS, Linux and Android.",
        "headline": "Your private cloud, with no storage limit, kept in your Telegram.",
        "sub": "Bento backs up your photos and files to your own Telegram account, encrypted before they leave "
        "your device, and keeps them in order on all your devices.",
        "chips": "Free and open source|No bots|No Bento servers",
        "photos": "Photos",
        "backed": "Backed up",
        "cipher": "Encrypted on your device",
        "telegram": "Kept in your own Telegram",
        "telegram_sub": "Three private channels that only you can open.",
        "devices": "In order on every device",
        "devices_sub": "Windows, macOS, Linux and Android.",
        "agents": "Built for AI agents too",
        "install": "Install",
        "b1": "Photos and videos from your phone, backed up automatically",
        "b2": "Everything encrypted with AES-256-GCM before it is uploaded",
        "b3": "Stored in three private channels of your own Telegram account",
        "b4": "The same library on Windows, macOS, Linux and Android",
    },
    "es": {
        "title": "Bento: tu nube privada, sin límite de espacio, guardada en tu Telegram.",
        "desc": "Lo que parece un README corriente se ordena solo en una bandeja bento: fotos y archivos, cifrados "
        "en tu equipo, guardados en tu propio Telegram y en orden en Windows, macOS, Linux y Android.",
        "headline": "Tu nube privada, sin límite de espacio, guardada en tu Telegram.",
        "sub": "Bento respalda tus fotos y archivos en tu propia cuenta de Telegram, cifrados antes de salir de tu "
        "equipo, y los mantiene en orden en todos tus dispositivos.",
        "chips": "Libre y de código abierto|Sin bots|Sin servidores de Bento",
        "photos": "Fotos",
        "backed": "Respaldadas",
        "cipher": "Cifrado en tu equipo",
        "telegram": "Guardado en tu propio Telegram",
        "telegram_sub": "Tres canales privados que solo tú puedes abrir.",
        "devices": "En orden en todos tus equipos",
        "devices_sub": "Windows, macOS, Linux y Android.",
        "agents": "También para agentes de IA",
        "install": "Instalar",
        "b1": "Fotos y videos del teléfono, respaldados automáticamente",
        "b2": "Todo cifrado con AES-256-GCM antes de subirse",
        "b3": "Guardado en tres canales privados de tu propia cuenta de Telegram",
        "b4": "La misma biblioteca en Windows, macOS, Linux y Android",
    },
}

CYCLE = 30.0
TIDY = 2.8  # the moment the plain README starts going to its place
COMMAND = "curl -fsSL https://raw.githubusercontent.com/invrnt/bento/main/scripts/install/install.sh | sh"


def _hex_rows(count: int, groups: int) -> list[str]:
    from math import sin

    rows = []
    for row in range(count):
        cells = []
        for col in range(groups):
            value = sin((row % (count - 2)) * 12.9898 + col * 78.233) * 43758.5453
            cells.append(f"{int((value - int(value)) * 65535) & 0xFFFF:04x}")
        rows.append(" ".join(cells))
    return rows


def build(ctx: Ctx) -> Scene:
    t = ctx.pick(T)
    m = ctx.mobile
    s = Scene(ctx, 0, title=t.title, desc=t.desc, cycle=CYCLE)
    c, w = s.c, s.w

    # --- final layout: the tray -------------------------------------------------------------
    pad = 20 if m else 28
    a_w = w if m else 546
    head_size, head_lh = (25, 31) if m else (33, 40)
    sub_size, sub_lh = (14, 21) if m else (15, 23)
    head = s.wrap(t.headline, head_size, a_w - pad * 2, 600)
    sub = s.wrap(t.sub, sub_size, a_w - pad * 2 - (0 if m else 16))
    head_y = PAD + (84 if m else 108)
    sub_y = head_y + (len(head) - 1) * head_lh + (30 if m else 36)
    chips_y = sub_y + (len(sub) - 1) * sub_lh + (22 if m else 26)
    chip_rows, row, used = [[]], 0, 0.0
    for label in t.chips.split("|"):
        width = s.chip(0, 0, label, 12)[1]
        if used and used + width > a_w - pad * 2:
            chip_rows.append([])
            row, used = row + 1, 0.0
        chip_rows[row].append((label, used))
        used += width + 6
    a_h = chips_y + len(chip_rows) * 30 + (pad - 8) - PAD
    if not m:
        a_h = max(a_h, 324)

    if m:
        half = (w - GAP) / 2
        row2 = PAD + a_h + GAP
        row3 = row2 + 136 + GAP

        def need(title: str, body: str) -> float:
            lines_t = len(s.wrap(title, 13, half - 32, 600))
            return 62 + lines_t * 17 + 1 + len(s.wrap(body, 11.5, half - 32)) * 16.5 + 6

        h3 = max(need(t.telegram, t.telegram_sub), need(t.devices, t.devices_sub))
        boxes = {
            "a": (0, PAD, w, a_h),
            "b": (0, row2, half, 136),
            "c": (half + GAP, row2, half, 136),
            "d": (0, row3, half, h3),
            "e": (half + GAP, row3, half, h3),
        }
        s.h = row3 + h3 + PAD
    else:
        right, right_w = a_w + GAP, w - a_w - GAP
        row2 = PAD + a_h + GAP
        boxes = {
            "a": (0, PAD, a_w, a_h),
            "b": (right, PAD, right_w, a_h - 120 - GAP),
            "c": (right, PAD + a_h - 120, right_w, 120),
            "d": (0, row2, 273, 128),
            "e": (273 + GAP, row2, a_w - 273 - GAP, 128),
            "f": (right, row2, right_w, 128),
        }
        s.h = row2 + 128 + PAD
    appear = {key: s.show(TIDY + 0.28 + i * 0.08, dy=10, dur=0.6) for i, key in enumerate(boxes)}

    # A: brand, promise
    ax, ay, _, _ = boxes["a"]
    logo = 26 if m else 30
    ume = s.track(
        [
            (0, {"transform": "scale(0)"}),
            (TIDY + 1.9, {"transform": "scale(0)"}),
            (TIDY + 2.2, {"transform": "scale(1.35)"}),
            (TIDY + 2.5, {"transform": "scale(1)"}),
            (CYCLE, {"transform": "scale(1)"}),
        ],
        origin="center",
    )
    k = logo / 32
    part_a = [
        s.comp(*boxes["a"]),
        s.logo(ax + pad, ay + pad - 4, logo, ume=False),
        s.circle(ax + pad + 22.25 * k, ay + pad - 4 + 22 * k, 2.75 * k, c.shu, cls=ume),
        s.text(ax + pad + logo + 10, ay + pad - 4 + logo * 0.74, "Bento", logo * 0.74, 600, spacing=-0.03),
    ]
    for i, line in enumerate(head):
        part_a.append(s.text(ax + pad, head_y + i * head_lh, line, head_size, 600))
    for i, line in enumerate(sub):
        part_a.append(s.text(ax + pad, sub_y + i * sub_lh, line, sub_size, 400, c.muted))
    for r, labels in enumerate(chip_rows):
        for label, offset in labels:
            part_a.append(s.chip(ax + pad + offset, chips_y + r * 30, label, 12, c.muted, c.card, c.line)[0])
    s.add(s.g(*part_a, cls=appear["a"]))

    # B: photos
    bx, by, bw, bh = boxes["b"]
    inner = 14 if m else 16
    part_b = [s.comp(bx, by, bw, bh), s.text(bx + inner + 2, by + 27, t.photos, 13, 600)]
    if not m:
        chip, chip_w = s.chip(0, 0, t.backed, 11.5, c.success_ink, c.success_soft, h=22, pad=9)
        part_b.append(s.at(bx + bw - inner - chip_w, by + 11, chip))
    cols, rows = (2, 2) if m else (3, 2)
    grid_y = by + 40
    tile_w = (bw - inner * 2 - (cols - 1) * 6) / cols
    tile_h = (bh - 40 - inner - (rows - 1) * 6) / rows
    for i in range(cols * rows):
        col, r = i % cols, i // cols
        tile = s.photo(bx + inner + col * (tile_w + 6), grid_y + r * (tile_h + 6), tile_w, tile_h, seed=i, r=8)
        part_b.append(s.g(tile, cls=s.show(TIDY + 1.2 + i * 0.12, dy=5, dur=0.45)))
    s.add(s.g(*part_b, cls=appear["b"]))

    # C: encryption
    cx, cy, cw, ch = boxes["c"]
    part_c = [s.comp(cx, cy, cw, ch), s.icon("lock", cx + inner + 2, cy + 15, 17, c.accent_ink)]
    title_lines = s.wrap(t.cipher, 13 if m else 14, cw - inner * 2 - (0 if m else 26), 600)
    for i, line in enumerate(title_lines):
        x = cx + inner + 2 + (0 if m else 25)
        y = cy + (54 if m else 29) + i * 17
        part_c.append(s.text(x, y, line, 13 if m else 14, 600))
    well_y = cy + (58 + len(title_lines) * 17 - 8 if m else 46)
    well_h = cy + ch - inner - well_y
    part_c.append(s.rect(cx + inner, well_y, cw - inner * 2, well_h, 9, c.well))
    hex_size, hex_lh = 11, 17
    groups = int((cw - inner * 2 - 20) // s.width("0000 ", hex_size, 400, "mono"))
    visible = max(1, int((well_h - 10) // hex_lh))
    lines = _hex_rows(6 + visible, groups)
    ticker = s.loop({0: {"transform": "translate(0,0)"}, 100: {"transform": f"translate(0,-{6 * hex_lh}px)"}}, 7.2,
                    ease="steps(6,end)")  # fmt: skip
    top = well_y + (well_h - visible * hex_lh) / 2
    clip = s.clip(cx + inner, top, cw - inner * 2, visible * hex_lh)
    rows_markup = "".join(
        s.text(cx + inner + 10, top + 12.5 + i * hex_lh, line, hex_size, 400, c.faint, font="mono")
        for i, line in enumerate(lines)
    )
    part_c.append(s.g(s.g(rows_markup, cls=ticker), extra=f'clip-path="url(#{clip})"'))
    if not m:
        chip, chip_w = s.chip(0, 0, "AES-256-GCM", 10.5, c.accent_ink, c.card, c.line, h=20, pad=8, font="mono")
        part_c.append(s.at(cx + cw - inner - chip_w - 7, well_y + well_h - 27, chip))
    s.add(s.g(*part_c, cls=appear["c"]))

    def tile(key: str, icon_markup: str, title: str, body: str) -> None:
        x, y, bw_, bh_ = boxes[key]
        size, body_size = (13, 11.5) if m else (15, 13)
        parts = [s.comp(x, y, bw_, bh_), icon_markup]
        ty = y + (62 if m else 60)
        for line in s.wrap(title, size, bw_ - inner * 2 - 4, 600):
            parts.append(s.text(x + inner + 2, ty, line, size, 600))
            ty += size + 4
        ty += 1
        for line in s.wrap(body, body_size, bw_ - inner * 2 - 4):
            parts.append(s.text(x + inner + 2, ty, line, body_size, 400, c.muted))
            ty += body_size + 5
        s.add(s.g(*parts, cls=appear[key]))

    # D: Telegram
    dx, dy, _, _ = boxes["d"]
    fly = s.loop({0: {"transform": "translate(0,0)"}, 50: {"transform": "translate(5px,-5px)"},
                  100: {"transform": "translate(0,0)"}}, 3.6)  # fmt: skip
    plane = s.g(s.icon("send", dx + inner + 2, dy + 18, 21, c.accent_ink), cls=fly)
    tile("d", plane, t.telegram, t.telegram_sub)

    # E: devices
    ex, ey, _, _ = boxes["e"]
    ix, iy = ex + inner + 2, ey + 17
    dots = ""
    for i in range(3):
        travel = s.loop(
            {0: {"transform": "translate(0,0)", "opacity": 0}, 20: {"opacity": 1}, 80: {"opacity": 1},
             100: {"transform": "translate(26px,0)", "opacity": 0}},
            2.4, ease="linear", delay=i * 0.8,
        )  # fmt: skip
        dots += s.circle(ix + 31, iy + 12, 1.8, c.accent, cls=travel)
    devices = s.icon("laptop", ix, iy, 23, c.muted) + dots + s.icon("smartphone", ix + 64, iy + 1, 21, c.muted)
    tile("e", devices, t.devices, t.devices_sub)

    # F: agents (desktop only)
    if "f" in boxes:
        fx, fy, fw, fh = boxes["f"]
        term_y = fy + 44
        typed, end = s.typed(fx + inner + 26, term_y + 25, "bento guide", TIDY + 3.2, cps=11, size=12.5)
        reply = s.text(fx + inner + 12, term_y + 46, '{"ok": true, "next": "bento ls"}', 11.5, 400, c.term_muted,
                       font="mono")  # fmt: skip
        s.add(
            s.g(
                s.comp(fx, fy, fw, fh),
                s.text(fx + inner + 2, fy + 29, t.agents, 14, 600),
                s.rect(fx + inner, term_y, fw - inner * 2, fh - 44 - inner, 9, c.term),
                s.text(fx + inner + 12, term_y + 25, "$", 12.5, 400, c.term_accent, font="mono"),
                typed,
                s.g(reply, cls=s.show(end + 0.5, dy=3, dur=0.3)),
                cls=appear["f"],
            )
        )

    # --- before: the plain README, in GitHub's own type --------------------------------------
    def centre(key: str) -> tuple[float, float]:
        x, y, bw_, bh_ = boxes[key]
        return x + bw_ / 2, y + bh_ / 2

    pieces: list[tuple[str, float, float, str]] = []  # markup, centre x, centre y, target box

    def piece(markup: str, y: float, target: str, x: float | None = None) -> None:
        pieces.append((markup, w / 4 if x is None else x, y, target))

    def rule(y: float) -> str:
        return s.rect(0, y, w, 1, 0, c.gh_border, extra='opacity=".7"')

    y = 38.0
    piece(s.text(0, y, "Bento", 32, 600, c.gh_fg, font="gh", spacing=0) + rule(y + 15), y, "a")
    y += 36
    badges, bx_ = "", 0.0
    for label, value, color in (("license", "AGPL-3.0-only", "#007ec6"), ("versioning", "SemVer 2.0.0", "#007ec6")):
        lw, vw = s.width(label, 11, 400, "gh") + 12, s.width(value, 11, 400, "gh") + 12
        if bx_ + lw + vw > w:
            break
        badges += (
            s.rect(bx_, y - 14, lw + 4, 20, 3, "#555")
            + s.rect(bx_ + lw, y - 14, vw, 20, 3, color)
            + s.rect(bx_ + lw - 2, y - 14, 6, 20, 0, color)
            + s.text(bx_ + 6, y, label, 11, 400, "#fff", font="gh", spacing=0)
            + s.text(bx_ + lw + 6, y, value, 11, 400, "#fff", font="gh", spacing=0)
        )
        bx_ += lw + vw + 5
    piece(badges, y, "a")
    y += 38
    for line in s.wrap(t.headline, 16, w * 0.95, 600, "gh"):
        piece(s.text(0, y, line, 16, 600, c.gh_fg, font="gh", spacing=0), y, "a")
        y += 24
    y += 16
    for line in s.wrap(t.sub, 16, w * 0.95, 400, "gh"):
        piece(s.text(0, y, line, 16, 400, c.gh_fg, font="gh", spacing=0), y, "a")
        y += 24
    y += 22
    piece(
        s.text(0, y, t.install, 24, 600, c.gh_fg, font="gh", spacing=0) + rule(y + 11), y, "f" if "f" in boxes else "d"
    )
    y += 28
    code = s.fit(COMMAND, 13.6, w - 32, 400, "mono")
    piece(
        s.rect(0, y, w, 51, 6, c.gh_code) + s.text(16, y + 30, code, 13.6, 400, c.gh_fg, font="mono"),
        y + 25,
        "f" if "f" in boxes else "e",
        w / 2,
    )
    y += 51 + 28
    for key, target in (("b1", "b"), ("b2", "c"), ("b3", "d"), ("b4", "e")):
        lines = s.wrap(getattr(t, key), 16, (w - 32) * 0.95, 400, "gh")
        if y + (len(lines) - 1) * 24 > s.h - 8:
            break
        markup = s.circle(11, y - 5.5, 2.6, c.gh_fg)
        for i, line in enumerate(lines):
            markup += s.text(32, y + i * 24, line, 16, 400, c.gh_fg, font="gh", spacing=0)
        piece(markup, y, target)
        y += len(lines) * 24 + 4

    for i, (markup, px, py, target) in enumerate(pieces):
        tx, ty = centre(target)
        start = TIDY + i * 0.045
        move = f"translate({(tx - px) * 0.45:.1f}px,{(ty - py) * 0.45:.1f}px) scale(.92)"
        rest = {"opacity": 1, "transform": "translate(0,0) scale(1)"}
        cls = s.track(
            [
                (0, {"opacity": 0, "transform": "translate(0,0) scale(1)"}),
                (0.5, rest),
                (start, rest, "cubic-bezier(.4,0,.6,1)"),
                (start + 0.5, {"opacity": 0, "transform": move}),
                (CYCLE, {"opacity": 0, "transform": move}),
            ],
            base={"opacity": 0},
            origin="center",
        )
        s.add(s.g(markup, cls=cls))
    return s


SCENES = {"hero": build}
