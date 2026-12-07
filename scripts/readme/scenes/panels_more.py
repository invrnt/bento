"""Install panels for Android and the terminal, shown inside their platform drawers.

Each panel is one row of two compartments: an illustration of the install experience and three steps.
Android: the "Add device" QR on the computer, the phone scans it and starts backing up. Terminal: the
one-line installer, `bento setup` and its QR, and the cloud connected.
"""

from kit import GAP, PAD, Ctx, Scene, n

THEMED = True

T = {
    "en": {
        "android_title": "Bento on Android: install the APK, scan the QR, back up your photos.",
        "android_desc": "A computer window shows the Add device dialog with a QR code. A phone scans it with its "
        "camera and then shows the photo grid backing up until it is done. Three steps: install the signed APK, "
        "scan the QR from Settings, Devices, Add device, and your photos and videos back up encrypted.",
        "a1": "Install the signed APK: arm64-v8a is the recommended one. Android 10 or later.",
        "a2": "On your computer open Settings › Devices › Add device and scan the QR with your phone’s camera.",
        "a3": "Your photos and videos back up encrypted, and you can free up space once they are safe.",
        "add": "Add device",
        "hint": "Scan it with your phone.",
        "photos": "Photos",
        "backing": "Backing up",
        "backed": "Backed up",
        "term_title": "Bento in the terminal: paste one line, run bento setup, scan the QR.",
        "term_desc": "A terminal runs the one-line installer, which reports Bento CLI installed. Then bento setup "
        "draws a QR code to scan in Telegram, Settings, Devices, and ends with: Connected. Your cloud is ready. "
        "Three steps: paste one line, run bento setup or bento join, and let your assistant read bento guide.",
        "t1": "Paste one line: Linux, macOS, or PowerShell on Windows. No Python needed, no admin password.",
        "t2": "Run bento setup to connect your Telegram, or bento join with a code from another device.",
        "t3": "Ask your assistant to read bento guide first, then let it file things for you.",
        "scan": "Scan in Telegram › Settings › Devices",
        "ready": "Connected. Your cloud is ready.",
    },
    "es": {
        "android_title": "Bento en Android: instala el APK, escanea el QR y respalda tus fotos.",
        "android_desc": "Una ventana del computador muestra el diálogo Añadir dispositivo con un código QR. Un "
        "teléfono lo escanea con la cámara y luego muestra la cuadrícula de fotos respaldándose hasta terminar. "
        "Tres pasos: instala el APK firmado, escanea el QR desde Ajustes, Dispositivos, Añadir dispositivo, y tus "
        "fotos y videos se respaldan cifrados.",
        "a1": "Instala el APK firmado: arm64-v8a es el recomendado. Android 10 o posterior.",
        "a2": "En tu computador abre Ajustes › Dispositivos › Añadir dispositivo y escanea el QR con la cámara "
        "del teléfono.",
        "a3": "Tus fotos y videos se respaldan cifrados y puedes liberar espacio cuando ya están a salvo.",
        "add": "Añadir dispositivo",
        "hint": "Escanéalo con tu teléfono.",
        "photos": "Fotos",
        "backing": "Respaldando",
        "backed": "Respaldadas",
        "term_title": "Bento en la terminal: pega una línea, ejecuta bento setup y escanea el QR.",
        "term_desc": "Una terminal ejecuta el instalador de una línea, que informa que Bento CLI quedó instalado. "
        "Luego bento setup dibuja un código QR para escanear en Telegram, Ajustes, Dispositivos, y termina con: "
        "Conectado. Tu nube está lista. Tres pasos: pega una línea, ejecuta bento setup o bento join, y deja que "
        "tu asistente lea bento guide.",
        "t1": "Pega una línea: Linux, macOS o PowerShell en Windows. Sin Python ni contraseña de administrador.",
        "t2": "Ejecuta bento setup para conectar tu Telegram, o bento join con un código de otro equipo.",
        "t3": "Pídele a tu asistente que lea primero bento guide y deja que ordene por ti.",
        "scan": "Escanea en Telegram › Ajustes › Dispositivos",
        "ready": "Conectado. Tu nube está lista.",
    },
}

CYCLE = 16.0
ART_W = 500  # desktop: illustration compartment; the steps take the rest
ROW_H = 232
PAIRING_CODE = "K7Q2-MXR9-T4WA"  # the sample code used across the user docs
INSTALL_LONG = "curl -fsSL …/bento/main/scripts/install/install.sh | sh"
INSTALL_SHORT = "curl -fsSL …/install.sh | sh"
INSTALLED = "Bento CLI 0.1.0 installed: ~/.local/bin/bento"  # scripts/install/install.sh, with VERSION


# --- shared pieces -------------------------------------------------------------------------


def _qr(size: int, seed: int) -> list[list[bool]]:
    """A deterministic QR-like matrix: three finder squares, timing lines and pseudo-random data."""
    state = seed
    cells = [[False] * size for _ in range(size)]
    for row in range(size):
        for col in range(size):
            state = (state * 1103515245 + 12345) & 0x7FFFFFFF
            cells[row][col] = (state >> 16) % 9 < 4
    for i in range(size):
        cells[6][i] = cells[i][6] = i % 2 == 0
    for top, left in ((0, 0), (0, size - 7), (size - 7, 0)):
        for row in range(max(0, top - 1), min(size, top + 8)):
            for col in range(max(0, left - 1), min(size, left + 8)):
                dr, dc = row - top, col - left
                inside = 0 <= dr <= 6 and 0 <= dc <= 6
                ring = dr in (0, 6) or dc in (0, 6)
                core = 2 <= dr <= 4 and 2 <= dc <= 4
                cells[row][col] = inside and (ring or core)
    return cells


def _qr_path(s: Scene, x: float, y: float, cell: float, cells: list[list[bool]], fill: str) -> str:
    """The matrix as one path, with its top-left corner at (x, y); horizontal runs are merged."""
    d = []
    for row, line in enumerate(cells):
        col = 0
        while col < len(line):
            if not line[col]:
                col += 1
                continue
            start = col
            while col < len(line) and line[col]:
                col += 1
            run = (col - start) * cell
            d.append(f"M{n(x + start * cell)} {n(y + row * cell)}h{n(run)}v{n(cell)}h-{n(run)}z")
    return s.path("".join(d), fill)


def _steps_layout(s: Scene, texts: list[str], w: float) -> tuple[list[list[str]], float]:
    """Wrapped step lines and the height of the three-row block."""
    m = s.ctx.mobile
    size, lh = (12.5, 18) if m else (13.5, 19)
    room = w - (16 if m else 20) - 22 - 12 - 20
    rows = [s.wrap(text, size, room) for text in texts]
    return rows, sum(22 + (len(lines) - 1) * lh for lines in rows) + 14 * (len(rows) - 1)


def _steps(s: Scene, x: float, y: float, w: float, h: float, rows: list[list[str]], block: float,
           times: list[float]) -> None:  # fmt: skip
    """The steps compartment: numbered circles and text, centered as a block; a ring marks the one being played."""
    c, m = s.c, s.ctx.mobile
    size, lh = (12.5, 18) if m else (13.5, 19)
    left = x + (16 if m else 20)
    s.add(s.comp(x, y, w, h))
    top = y + (h - block) / 2
    for i, lines in enumerate(rows):
        cy = top + 11
        parts = [
            s.circle(left + 11, cy, 11, c.accent_soft),
            s.text(left + 11, cy + 4, str(i + 1), 11.5, 600, c.accent_ink, "middle", "mono"),
        ]
        for j, line in enumerate(lines):
            parts.append(s.text(left + 34, cy + size * 0.35 + j * lh, line, size, 400, c.ink))
        ring = s.circle(left + 11, cy, 13.5, None, c.accent, 1.5)
        s.add(s.g(*parts), s.g(ring, cls=s.show(times[i], out=times[i] + 2.4, dy=0, dur=0.3, still=False)))
        top += 22 + (len(lines) - 1) * lh + 14


Box = tuple[float, float, float, float]


def _frame(s: Scene, texts: list[str], mobile_art: float) -> tuple[Box, Box, list[list[str]], float]:
    """Boxes of the illustration and steps compartments for this layout; sets the scene height."""
    if s.ctx.mobile:
        rows, block = _steps_layout(s, texts, s.w)
        art = (0, PAD, s.w, mobile_art)
        steps = (0, PAD + mobile_art + GAP, s.w, block + 36)
        s.h = steps[1] + steps[3] + PAD
    else:
        steps_w = s.w - ART_W - GAP
        rows, block = _steps_layout(s, texts, steps_w)
        h = max(ROW_H, block + 44)
        art = (0, PAD, ART_W, h)
        steps = (ART_W + GAP, PAD, steps_w, h)
        s.h = h + PAD * 2
    return art, steps, rows, block


def _pill(s: Scene, cx: float, y: float, label: str, size: float, fg: str, bg: str, check: bool) -> str:
    """A 20 px status pill centered on `cx`, optionally led by a drawn check."""
    lead = 15 if check else 0
    w = 9 + lead + s.width(label, size, 500) + 9
    x = cx - w / 2
    parts = [s.rect(x, y, w, 20, 10, bg)]
    if check:
        parts.append(s.check(x + 14, y + 10, 11, fg, 1.7))
    parts.append(s.text(x + 9 + lead, y + 10 + size * 0.36, label, size, 500, fg))
    return "".join(parts)


# --- Android -------------------------------------------------------------------------------


def build_android(ctx: Ctx) -> Scene:
    t = ctx.pick(T)
    m = ctx.mobile
    s = Scene(ctx, 0, title=t.android_title, desc=t.android_desc, cycle=CYCLE)
    c = s.c
    art, steps, rows, block = _frame(s, [t.a1, t.a2, t.a3], 212)
    step1, step2, scan, step3 = 0.4, 2.6, 3.7, 7.0
    _steps(s, *steps, rows, block, [step1, step2, step3])

    x, y, w, h = art
    s.add(s.comp(x, y, w, h))
    mx, my = (16, 16) if m else (20, 20)
    oh = h - my * 2
    win_w, phone_w = (150, 112) if m else (292, 118)
    matrix = _qr(21, 7)

    # the computer: a window with the "Add device" dialog
    wx, wy = x + mx, y + my
    window = [s.card(wx, wy, win_w, oh), s.line(wx + 1, wy + 26.5, wx + win_w - 1, wy + 26.5, c.line)]
    window.extend(s.circle(wx + 15 + i * 11, wy + 13.5, 3, c.line_strong) for i in range(3))
    body = oh - 27
    if m:
        cell = 4.5
        tile = 21 * cell + 12
        tile_x, tile_y = wx + (win_w - tile) / 2, wy + 27 + 26 + (body - 26 - tile) / 2
        window.append(s.text(wx + win_w / 2, wy + 27 + 21, t.add, 12, 600, c.ink, "middle"))
    else:
        cell = 5.0
        tile = 21 * cell + 14
        tile_x, tile_y = wx + 18, wy + 27 + (body - tile) / 2
        rx = tile_x + tile + 16
        room = wx + win_w - 16 - rx
        ty = tile_y + 15
        for line in s.wrap(t.add, 12.5, room, 600):
            window.append(s.text(rx, ty, line, 12.5, 600))
            ty += 17
        ty += 3
        for line in s.wrap(t.hint, 12, room):
            window.append(s.text(rx, ty, line, 12, 400, c.muted))
            ty += 17
        window.append(s.rect(rx, tile_y + tile - 28, room, 28, 8, c.well))
        code = s.fit(PAIRING_CODE, 11.5, room - 12, 500, "mono")
        window.append(s.text(rx + room / 2, tile_y + tile - 9.5, code, 11.5, 500, c.ink, "middle", "mono"))
    inset = (tile - 21 * cell) / 2
    window.append(s.card(tile_x, tile_y, tile, tile, 8, c.card, c.line))
    window.append(_qr_path(s, tile_x + inset, tile_y + inset, cell, matrix, c.ink))
    s.add(s.g(*window, cls=s.show(step2, dy=6)))

    # the phone
    px, py = x + w - mx - phone_w, y + my
    s.add(
        s.rect(px + 0.75, py + 0.75, phone_w - 1.5, oh - 1.5, 20 if m else 22, c.card, c.line_strong, 1.5),
        s.circle(px + phone_w / 2, py + 11, 2.4, c.line_strong),
    )
    sx, sy, sw, sh = px + 8, py + 21, phone_w - 16, oh - 21 - 10

    # in between: data travels to the phone while it scans
    gap_x0, gap_x1, mid_y = wx + win_w, px, y + h / 2
    span = gap_x1 - gap_x0
    for i in range(3):
        s.add(s.circle(gap_x0 + span * (i + 1) / 4, mid_y, 1.6, c.line_strong))
    reach = span - 14
    for i in range(3):
        keys = [(0, {"opacity": 0, "transform": "translate(0,0)"}, "steps(1,end)")]
        for k in range(3):
            start = scan + 0.3 + i * 0.27 + k * 0.85
            keys += [
                (start, {"opacity": 0, "transform": "translate(0,0)"}, "linear"),
                (start + 0.16, {"opacity": 1, "transform": f"translate({n(reach * 0.2)}px,0)"}, "linear"),
                (start + 0.64, {"opacity": 1, "transform": f"translate({n(reach * 0.8)}px,0)"}, "linear"),
                (start + 0.8, {"opacity": 0, "transform": f"translate({n(reach)}px,0)"}, "steps(1,end)"),
            ]
        keys.append((CYCLE, {"opacity": 0, "transform": "translate(0,0)"}))
        s.add(s.circle(gap_x0 + 7, mid_y, 2.2, c.accent, cls=s.track(keys, base={"opacity": 0})))

    # phone, first: the app just installed
    logo = 30
    installed = s.g(
        s.logo(sx + (sw - logo) / 2, sy + sh / 2 - logo + 2, logo, ume=False, cell=c.card),
        s.text(sx + sw / 2, sy + sh / 2 + 22, "Bento", 12.5, 600, c.ink, "middle", spacing=-0.02),
    )
    s.add(s.g(installed, cls=s.show(step1 + 0.2, out=scan - 0.3, dy=4, still=False)))

    # phone, last (and at rest): the photo grid, backed up
    size = 11 if m else 12
    grid_y = sy + 21
    grid_h = sh - 21 - 34
    tile_w, tile_h = (sw - 4) / 2, (grid_h - 8) / 3
    library = [s.text(sx + 3, sy + 12, t.photos, size, 600)]
    for i in range(6):
        col, row = i % 2, i // 2
        photo = s.photo(sx + col * (tile_w + 4), grid_y + row * (tile_h + 4), tile_w, tile_h, seed=i + 1, r=6)
        library.append(s.g(photo, cls=s.show(step3 + 0.15 + i * 0.08, dy=4, dur=0.4)))
    pill_y = grid_y + grid_h + 6
    bar_y = pill_y + 20 + 5
    fill = s.track(
        [
            (0, {"transform": "scaleX(0)"}),
            (step3 + 0.9, {"transform": "scaleX(0)"}, "ease-in-out"),
            (step3 + 4.3, {"transform": "scaleX(1)"}),
            (CYCLE, {"transform": "scaleX(1)"}),
        ],
        origin="left center",
    )
    library += [
        s.rect(sx + 2, bar_y, sw - 4, 3, 1.5, c.line),
        s.rect(sx + 2, bar_y, sw - 4, 3, 1.5, c.accent, cls=fill),
        s.g(
            _pill(s, sx + sw / 2, pill_y, t.backing, size, c.accent_ink, c.accent_soft, check=False),
            cls=s.show(step3 + 0.6, out=step3 + 4.2, dy=0, dur=0.4, still=False),
        ),
        s.g(
            s.rect(sx + 2, bar_y, sw - 4, 3, 1.5, c.success),
            _pill(s, sx + sw / 2, pill_y, t.backed, size, c.success_ink, c.success_soft, check=True),
            cls=s.show(step3 + 4.4, dy=0, dur=0.4),
        ),
    ]
    s.add(s.g(*library, cls=s.show(step3, dy=0, dur=0.4)))

    # phone, in between: the camera finds the QR
    mini = 2.5
    code_w = 21 * mini + 8
    cx, cy = sx + sw / 2, sy + sh / 2
    half = code_w / 2 + 9
    arm = 9
    brackets = "".join(
        f"M{n(cx + dx * half)} {n(cy + dy * (half - arm))}V{n(cy + dy * half)}H{n(cx + dx * (half - arm))}"
        for dx in (-1, 1)
        for dy in (-1, 1)
    )
    travel = (half - 5) * 2
    sweep = s.track(
        [
            (0, {"transform": "translate(0,0)"}),
            (scan + 0.3, {"transform": "translate(0,0)"}, "ease-in-out"),
            (scan + 1.5, {"transform": f"translate(0,{n(travel)}px)"}, "ease-in-out"),
            (scan + 2.7, {"transform": "translate(0,0)"}),
            (CYCLE, {"transform": "translate(0,0)"}),
        ]
    )
    viewfinder = [
        s.rect(sx, sy, sw, sh, 14, c.term),
        s.rect(cx - code_w / 2, cy - code_w / 2, code_w, code_w, 4, c.term_fg),
        _qr_path(s, cx - 21 * mini / 2, cy - 21 * mini / 2, mini, matrix, c.term),
        s.path(brackets, None, c.term_fg, 1.8),
        s.g(s.line(cx - half + 4, cy - half + 5, cx + half - 4, cy - half + 5, c.term_accent, 2), cls=sweep),
    ]
    s.add(s.g(*viewfinder, cls=s.show(scan, out=step3 - 0.1, dy=0, dur=0.4, still=False)))
    return s


# --- Terminal ------------------------------------------------------------------------------


def _caret(s: Scene, x: float, y: float, value: str, size: float, t0: float, end: float) -> str:
    """A block caret that follows a `typed` line and leaves when the line is done."""
    start = {"opacity": 1, "transform": "translate(0,0)"}
    done = f"translate({n(s.width(value, size, 400, 'mono'))}px,0)"
    cls = s.track(
        [
            (0, {"opacity": 0, "transform": "translate(0,0)"}, "steps(1,end)"),
            (t0 - 0.35, start, "steps(1,end)"),
            (t0, start, f"steps({len(value)},end)"),
            (end, {"opacity": 1, "transform": done}, "steps(1,end)"),
            (end + 0.4, {"opacity": 0, "transform": done}, "steps(1,end)"),
            (s.cycle, {"opacity": 0, "transform": "translate(0,0)"}),
        ],
        base={"opacity": 0},
    )
    return s.rect(x + 1, y - size * 0.86, size * 0.52, size * 1.08, 1, s.c.term_fg, cls=cls)


def build_terminal(ctx: Ctx) -> Scene:
    t = ctx.pick(T)
    m = ctx.mobile
    s = Scene(ctx, 0, title=t.term_title, desc=t.term_desc, cycle=CYCLE)
    c = s.c
    art, steps, rows, block = _frame(s, [t.t1, t.t2, t.t3], 190)
    step1, step2, step3 = 0.4, 4.3, 10.0
    _steps(s, *steps, rows, block, [step1, step2, step3])

    x, y, w, h = art
    tx, ty, tw, th = x + 14, y + 14, w - 28, h - 28
    s.add(s.comp(x, y, w, h), s.terminal(tx, ty, tw, th, "bento"))
    left = tx + 16
    cmd, out = (11, 11) if m else (12.5, 11.5)
    indent = s.width("$ ", cmd, 400, "mono")
    cell = 2.5 if m else 4
    code = 21 * cell
    qx = tx + tw - 16 - code

    def command(base: float, value: str, t0: float, cps: float) -> float:
        typed, end = s.typed(left + indent, base, value, t0, cps=cps, size=cmd, caret=False)
        prompt = s.text(left, base, "$", cmd, 400, c.term_accent, font="mono")
        caret = _caret(s, left + indent, base, value, cmd, t0, end)
        s.add(s.g(prompt, cls=s.show(t0 - 0.4, dy=0, dur=0.3)), typed, caret)
        return end

    # 1: the one-line installer and what it reports
    base = ty + (56 if m else 58)
    end = command(base, INSTALL_SHORT if m else INSTALL_LONG, step1 + 0.5, 20)
    if not m:
        base += 23
        report = s.text(left, base, INSTALLED, out, 400, c.term_muted, font="mono")
        s.add(s.g(report, cls=s.show(end + 0.5, dy=3, dur=0.3)))

    # 2: bento setup draws a QR to scan in Telegram
    base += 24 if m else 29
    end = command(base, "bento setup", step2 + 0.4, 11)
    qy = base - (10 if m else 12)
    s.add(s.g(_qr_path(s, qx, qy, cell, _qr(21, 23), c.term_fg), cls=s.show(end + 0.5, dy=0, dur=0.5)))
    scan = []
    lh = 16 if m else 24
    for line in s.wrap(t.scan, out, qx - 12 - left, 400, "mono"):
        base += 22 if not scan and m else lh
        scan.append(s.text(left, base, line, out, 400, c.term_muted, font="mono"))
    s.add(s.g(*scan, cls=s.show(end + 0.9, dy=3, dur=0.3)))

    # 3: connected
    base = max(base + (24 if m else 29), qy + code + 20 if m else 0)
    ready = s.text(left + 17, base, t.ready, cmd, 400, c.term_fg, font="mono")
    s.add(s.g(s.check(left + 5, base - 4, 12, c.term_ok, 1.8), ready, cls=s.show(end + 3.6, dy=3, dur=0.4)))
    return s


SCENES = {"panel-android": build_android, "panel-terminal": build_terminal}
