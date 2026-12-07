"""Install panels for the desktop platforms: what installing looks like, next to three steps.

Each panel sits inside a platform drawer, right above the copyable command: a terminal running the Linux
installer, a macOS disk image where Bento is dragged to Applications, and the Windows setup window.
"""

from collections.abc import Callable

from kit import GAP, PAD, Ctx, Scene

THEMED = True

CYCLE = 16.0
VERSION = "0.1.0"
ROW_H = 232  # desktop row height, shared by every panel
MOBILE_ART_H = 200
STEP_GAP = 14
STEP_LH = 19
DOT = 22

T_LINUX = {
    "en": {
        "title": "Install Bento on Linux: paste one line in a terminal.",
        "desc": "A terminal runs the Bento installer: it downloads Bento Desktop, installs it in your home folder "
        "without sudo and reports that it installed cleanly. Then open Bento from your app menu and connect your "
        "Telegram with a QR code, or use Bento only on this computer.",
        "s1": "Paste the line in a terminal. Nothing runs with sudo.",
        "s2": "Open Bento from your app menu.",
        "s3": "Connect your Telegram with a QR code, or use Bento only on this computer.",
    },
    "es": {
        "title": "Instala Bento en Linux: pega una línea en una terminal.",
        "desc": "Una terminal ejecuta el instalador de Bento: descarga Bento Desktop, lo instala en tu carpeta "
        "personal sin sudo y avisa de que se instaló sin problemas. Después abre Bento desde tu menú de aplicaciones "
        "y conecta tu Telegram con un código QR, o usa Bento solo en este equipo.",
        "s1": "Pega la línea en una terminal. Nada se ejecuta con sudo.",
        "s2": "Abre Bento desde tu menú de aplicaciones.",
        "s3": "Conecta tu Telegram con un código QR, o usa Bento solo en este equipo.",
    },
}

T_MACOS = {
    "en": {
        "title": "Install Bento on macOS: drag it to Applications.",
        "desc": "A disk image window shows the Bento icon being dragged into the Applications folder. Download the "
        ".dmg for your chip, Apple silicon or Intel, drag Bento to Applications, allow it once because it is not "
        "notarized yet, open it and connect your Telegram with a QR code.",
        "apps": "Applications",
        "s1": "Download the .dmg for your chip: Apple silicon or Intel.",
        "s2": "Drag Bento to Applications. It is not notarized yet: allow it once, as shown below.",
        "s3": "Connect your Telegram with a QR code.",
    },
    "es": {
        "title": "Instala Bento en macOS: arrástralo a Aplicaciones.",
        "desc": "Una ventana de imagen de disco muestra el icono de Bento arrastrándose a la carpeta Aplicaciones. "
        "Descarga el .dmg de tu procesador, Apple silicon o Intel, arrastra Bento a Aplicaciones, permítelo una vez "
        "porque aún no está notarizado, ábrelo y conecta tu Telegram con un código QR.",
        "apps": "Aplicaciones",
        "s1": "Descarga el .dmg de tu procesador: Apple silicon o Intel.",
        "s2": "Arrastra Bento a Aplicaciones. Aún no está notarizado: permítelo una vez, como se explica abajo.",
        "s3": "Conecta tu Telegram con un código QR.",
    },
}

T_WINDOWS = {
    "en": {
        "title": "Install Bento on Windows: run the installer.",
        "desc": "The Bento setup window fills a progress bar and ends with Bento in your Start menu. Download "
        "Bento-<version>-Setup.exe and run it; if SmartScreen warns you, choose More info, then Run anyway. It "
        "installs for your user and adds Bento to Start and to “Send to”. Then connect your Telegram with a QR code.",
        "window": "Bento Setup",
        "installing": "Installing Bento…",
        "done": "Bento is in your Start menu",
        "s1": "Download and run Bento-<version>-Setup.exe. It installs for your user.",
        "s2": "If SmartScreen warns you, click More info, then Run anyway.",
        "s3": "Connect your Telegram with a QR code.",
    },
    "es": {
        "title": "Instala Bento en Windows: ejecuta el instalador.",
        "desc": "La ventana del instalador de Bento llena una barra de progreso y termina con Bento en tu menú "
        "Inicio. Descarga Bento-<versión>-Setup.exe y ejecútalo; si SmartScreen te avisa, elige Más información y "
        "luego Ejecutar de todas formas. Se instala para tu usuario y añade Bento a Inicio y a «Enviar a». Después "
        "conecta tu Telegram con un código QR.",
        "window": "Instalador de Bento",
        "installing": "Instalando Bento…",
        "done": "Bento está en tu menú Inicio",
        "s1": "Descarga y ejecuta Bento-<versión>-Setup.exe. Se instala para tu usuario.",
        "s2": "Si SmartScreen avisa, pulsa Más información y Ejecutar de todas formas.",
        "s3": "Conecta tu Telegram con un código QR.",
    },
}

# The installer's own words (scripts/install/install-desktop.sh), with its default paths.
COMMANDS = (
    "curl -fsSL https://raw.githubusercontent.com/…/install-desktop.sh | sh",
    "curl -fsSL https://…/install-desktop.sh | sh",
    "curl -fsSL …/install-desktop.sh | sh",
)
OUTPUT = (
    ("plain", f"Downloading Bento Desktop {VERSION} (linux-x64)...", ""),
    ("plain", f"Installing Bento Desktop {VERSION}...", ""),
    ("ok", "Bento Desktop installed cleanly!", ""),
    ("pair", "App:", "~/.local/opt/bento/bento"),
    ("pair", "Command:", "~/.local/bin/bento-desktop"),
    ("pair", "Launcher:", "~/.local/share/applications/bento-desktop.desktop"),
)

Box = tuple[float, float, float, float]
Art = Callable[[Scene, object, Box], None]


# --- steps -----------------------------------------------------------------------------------


def _step_lines(s: Scene, w: float, steps: list[str]) -> list[list[str]]:
    m = s.ctx.mobile
    left = (16 if m else 20) + DOT + 12
    return [s.wrap(step, 12.5 if m else 13.5, w - left - 20) for step in steps]


def _steps_height(rows: list[list[str]]) -> float:
    return sum(DOT + (len(lines) - 1) * STEP_LH for lines in rows) + STEP_GAP * (len(rows) - 1)


def _steps(s: Scene, box: Box, rows: list[list[str]], times: tuple[float, ...]) -> None:
    """Three numbered steps, centered as a block and always readable; a ring marks the one being played."""
    c, m = s.c, s.ctx.mobile
    x, y, _, h = box
    size = 12.5 if m else 13.5
    edge = 16 if m else 20
    row_y = y + (h - _steps_height(rows)) / 2
    for i, lines in enumerate(rows):
        cx, cy = x + edge + DOT / 2, row_y + DOT / 2
        parts = [
            s.circle(cx, cy, DOT / 2, c.accent_soft),
            s.text(cx, cy + 4.1, str(i + 1), 11.5, 600, c.accent_ink, "middle", "mono"),
        ]
        for j, line in enumerate(lines):
            parts.append(s.text(x + edge + DOT + 12, cy + size * 0.35 + j * STEP_LH, line, size, 400, c.ink))
        ring = s.circle(cx, cy, DOT / 2 + 2.5, None, c.accent, 1.5)
        s.add(s.g(*parts), s.g(ring, cls=s.show(times[i], out=times[i] + 2.4, dy=0, dur=0.3, still=False)))
        row_y += DOT + (len(lines) - 1) * STEP_LH + STEP_GAP


def _panel(ctx: Ctx, table: dict, times: tuple[float, ...], art: Art, art_h: Callable[[Scene], float]) -> Scene:
    """Lay out one panel: the illustration and the steps, side by side on desktop and stacked on a phone."""
    t = ctx.pick(table)
    s = Scene(ctx, 0, title=t.title, desc=t.desc, cycle=CYCLE)
    steps = [t.s1, t.s2, t.s3]
    if ctx.mobile:
        rows = _step_lines(s, s.w, steps)
        left = (0, PAD, s.w, max(MOBILE_ART_H, art_h(s)))
        right = (0, PAD + left[3] + GAP, s.w, _steps_height(rows) + 36)
        s.h = right[1] + right[3] + PAD
    else:
        left_w = 500
        right_w = s.w - left_w - GAP
        rows = _step_lines(s, right_w, steps)
        row_h = max(ROW_H, art_h(s), _steps_height(rows) + 48)
        left = (0, PAD, left_w, row_h)
        right = (left_w + GAP, PAD, right_w, row_h)
        s.h = PAD + row_h + PAD
    s.add(s.comp(*left), s.comp(*right))
    inset = 12 if ctx.mobile else 14
    art(s, t, (left[0] + inset, left[1] + inset, left[2] - inset * 2, left[3] - inset * 2))
    _steps(s, right, rows, times)
    return s


# --- Linux: the installer in a terminal --------------------------------------------------------


def _term_metrics(s: Scene) -> tuple[float, float, float, float, float]:
    """(output size, first baseline offset, line height, gap before the result, space under the last line)."""
    return (11, 55, 17, 6, 15) if s.ctx.mobile else (11.5, 57, 20, 8, 18)


def _term_rows(s: Scene, room: float) -> list[tuple[str, list[str], str]]:
    """Installer output that fits `room`: long lines wrap like in a terminal, paths that cannot fit are left out."""
    size = _term_metrics(s)[0]
    ch = s.width("0", size, 400, "mono")
    rows = []
    for kind, value, path in OUTPUT:
        if kind == "pair":
            if 12 * ch + s.width(path, size, 400, "mono") <= room:
                rows.append((kind, [value], path))
        else:
            rows.append((kind, s.wrap(value, size, room - (2 * ch if kind == "ok" else 0), 400, "mono"), ""))
    return rows


def _linux_height(s: Scene) -> float:
    inset = 12 if s.ctx.mobile else 14
    room = (s.w if s.ctx.mobile else 500) - inset * 2 - 32
    _, first, lh, gap, under = _term_metrics(s)
    count = sum(len(lines) for _, lines, _ in _term_rows(s, room))
    return first + count * lh + gap + under + inset * 2


def _linux_art(s: Scene, _t: object, box: Box) -> None:
    c, m = s.c, s.ctx.mobile
    x, y, w, h = box
    size, first, lh, gap, _ = _term_metrics(s)
    cmd_size = 11 if m else 12
    x0, room = x + 16, w - 32
    prompt_w = 2 * s.width("0", cmd_size, 400, "mono")
    command = next((cmd for cmd in COMMANDS if s.width(cmd, cmd_size, 400, "mono") <= room - prompt_w), COMMANDS[-1])
    base = y + first
    typed, end = s.typed(x0 + prompt_w, base, command, 0.7, cps=len(command) / 1.7, size=cmd_size)
    s.add(s.terminal(x, y, w, h, "bash"), s.text(x0, base, "$", cmd_size, 400, c.term_accent, font="mono"), typed)

    ch = s.width("0", size, 400, "mono")
    at = {"plain": end + 0.6, "ok": end + 3.2, "pair": end + 3.5}
    line_y = base
    for kind, lines, path in _term_rows(s, room):
        if kind == "ok":
            line_y += gap
        parts = []
        for line in lines:
            line_y += lh
            if kind == "ok":
                parts.append(s.check(x0 + 5, line_y - size * 0.34, 12, c.term_ok, 1.7))
                parts.append(s.text(x0 + 2 * ch, line_y, line, size, 400, c.term_ok, font="mono"))
            elif kind == "pair":
                parts.append(s.text(x0 + 2 * ch, line_y, line, size, 400, c.term_muted, font="mono"))
                parts.append(s.text(x0 + 12 * ch, line_y, path, size, 400, c.term_muted, font="mono"))
            else:
                parts.append(s.text(x0, line_y, line, size, 400, c.term_muted, font="mono"))
        s.add(s.g(*parts, cls=s.show(at[kind], dy=3, dur=0.3)))
        at[kind] += 1.3 if kind == "plain" else 0.2


def linux(ctx: Ctx) -> Scene:
    return _panel(ctx, T_LINUX, (0.4, 7.2, 8.8), _linux_art, _linux_height)


# --- windows shared by macOS and Windows ----------------------------------------------------------

BAR_H = 34


def _window(s: Scene, box: Box) -> str:
    x, y, w, h = box
    return s.card(x, y, w, h) + s.line(x + 1, y + BAR_H, x + w - 1, y + BAR_H, s.c.line)


def _fixed_height(_s: Scene) -> float:
    return 0


# --- macOS: drag Bento to Applications -----------------------------------------------------------


def _macos_art(s: Scene, t: object, box: Box) -> None:
    c, m = s.c, s.ctx.mobile
    x, y, w, h = box
    s.add(_window(s, box))
    for i in range(3):
        s.add(s.circle(x + 18 + i * 14, y + 17, 4, c.line_strong))
    s.add(s.text(x + w / 2, y + 21, "Bento", 12, 500, c.muted, "middle"))

    size = 48 if m else 56
    spread = w * (0.25 if m else 0.22)
    app_x, folder_x = x + w / 2 - spread, x + w / 2 + spread
    top = y + BAR_H + (h - BAR_H - size - 24) / 2
    mid, label_y = top + size / 2, top + size + 21

    glyph = size * 0.5
    s.add(
        s.arrow(app_x + size / 2 + 16, mid, folder_x - size / 2 - 16, mid, c.faint, 1.6, 5.5),
        s.rect(folder_x - size / 2, top, size, size, size * 0.25, c.folder_soft),
        s.icon("folder", folder_x - glyph / 2, mid - glyph / 2, glyph, c.folder, 1.7),
        s.text(folder_x, label_y, t.apps, 12, 400, c.ink, "middle"),
    )

    travel = folder_x - app_x
    home = {"opacity": 1, "transform": "translate(0,0) scale(1)"}
    landed = {"opacity": 0, "transform": f"translate({travel:.1f}px,0) scale(.84)"}
    drag = s.track(
        [
            (0, home),
            (3.3, home, "cubic-bezier(.5,0,.2,1)"),
            (4.6, {"opacity": 1, "transform": f"translate({travel:.1f}px,0) scale(1)"}, "ease-in"),
            (5.0, landed),
            (13.0, landed, "steps(1,end)"),
            (13.1, {"opacity": 0, "transform": "translate(0,0) scale(1)"}, "ease-out"),
            (13.7, home),
            (CYCLE, home),
        ],
        origin="center",
    )
    # The name stays behind and dims while the icon travels, so it never crosses the folder's label.
    name = s.track(
        [(0, {"opacity": 1}), (3.3, {"opacity": 1}), (3.8, {"opacity": 0}), (13.1, {"opacity": 0}),
         (13.7, {"opacity": 1}), (CYCLE, {"opacity": 1})]
    )  # fmt: skip
    s.add(
        s.g(s.text(app_x, label_y, "Bento", 12, 400, c.ink, "middle"), cls=name),
        s.g(s.logo(app_x - size / 2, top, size), cls=drag),
    )

    small, big = {"opacity": 0, "transform": "scale(.4)"}, {"opacity": 1, "transform": "scale(1)"}
    pop = s.track(
        [
            (0, small),
            (4.9, small),
            (5.2, {"opacity": 1, "transform": "scale(1.18)"}),
            (5.45, big),
            (12.5, big, "ease-in"),
            (12.9, {"opacity": 0, "transform": "scale(1)"}),
            (CYCLE, small),
        ],
        base={"opacity": 0},
        origin="center",
    )
    badge_x, badge_y = folder_x + size / 2 - 3, top + 3
    s.add(
        s.g(
            s.circle(badge_x, badge_y, 10, c.success_soft, c.card, 2),
            s.check(badge_x, badge_y, 11, c.success_ink, 1.7),
            cls=pop,
        )
    )


def macos(ctx: Ctx) -> Scene:
    return _panel(ctx, T_MACOS, (0.4, 2.7, 6.6), _macos_art, _fixed_height)


# --- Windows: the setup window ---------------------------------------------------------------------


def _windows_art(s: Scene, t: object, box: Box) -> None:
    c, m = s.c, s.ctx.mobile
    x, y, w, h = box
    s.add(
        _window(s, box),
        s.text(x + 16, y + 21, t.window, 12, 500, c.muted),
        s.icon("x", x + w - 16 - 12, y + 11, 12, c.faint, 1.5),
    )

    pad = 20 if m else 32
    mark = 40
    top = y + BAR_H + (h - BAR_H - (mark + 20 + 8 + 30)) / 2
    track_y = top + mark + 20
    track_w = w - pad * 2
    s.add(
        s.logo(x + pad, top, mark, ume=False, cell=c.card),
        s.text(x + pad + mark + 14, top + mark / 2 + 4.8, t.installing, 13.5, 600),
        s.rect(x + pad, track_y, track_w, 8, 4, c.well),
    )

    def fill(amount: float, opacity: float = 1) -> dict:
        return {"transform": f"scaleX({amount})", "opacity": opacity}

    grow = s.track(
        [
            (0, fill(0)),
            (3.0, fill(0), "ease-in-out"),
            (4.3, fill(0.42), "ease-in-out"),
            (5.3, fill(0.58), "ease-in-out"),
            (7.0, fill(1)),
            (CYCLE - 0.7, fill(1), "ease-in"),
            (CYCLE - 0.3, fill(1, 0)),
            (CYCLE, fill(0, 0)),
        ],
        origin="left center",
    )
    clip = s.clip(x + pad, track_y, track_w, 8, 4)
    bar = s.g(s.rect(x + pad, track_y, track_w, 8, 0, c.accent), cls=grow)
    s.add(s.g(bar, extra=f'clip-path="url(#{clip})"'))

    done_y = track_y + 8 + 25
    s.add(
        s.g(
            s.check(x + pad + 6, done_y - 4.3, 13, c.success, 1.8),
            s.text(x + pad + 19, done_y, t.done, 12.5, 500, c.success_ink),
            cls=s.show(7.3, dy=4, dur=0.4),
        )
    )


def windows(ctx: Ctx) -> Scene:
    return _panel(ctx, T_WINDOWS, (0.4, 2.6, 8.8), _windows_art, _fixed_height)


SCENES = {"panel-linux": linux, "panel-macos": macos, "panel-windows": windows}
