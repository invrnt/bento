"""Controls: the navigation bar, the drawer fronts and the keys.

These images are real links and native `<details>` summaries, so they cannot follow GitHub's theme: each one
is drawn once, in dark lacquer or indigo, and reads on the white canvas and on the dark one. They are static
and transparent outside their own pill or card.
"""

from collections.abc import Callable

from kit import Ctx, Scene

THEMED = False

# Per language: navigation labels are (desktop, mobile, accessible name), drawers are (name, description),
# keys are (desktop, mobile).
T = {
    "en": {
        "brand": ("Bento", "Bento", "Bento"),
        "install": ("Install", "Install", "Install"),
        "how": ("How it works", "How", "How it works"),
        "privacy": ("Privacy", "Privacy", "Privacy"),
        "agents": ("For agents", "Agents", "For agents"),
        "lang": ("Español", "Español", "Leer en español"),
        "linux": ("Linux", "Desktop app for any distro. No sudo."),
        "macos": ("macOS", "macOS 13 or later, Apple silicon or Intel."),
        "windows": ("Windows", "Windows x64 installer."),
        "android": ("Android", "Android 10 or later, signed APK."),
        "terminal": ("Terminal and AI agents", "CLI for servers, Raspberry Pi and coding agents."),
        "pick-terminal": "Terminal",
        "source": ("Build from source", "For contributors: API, worker and web on your machine."),
        "text": ("Text edition", "This whole page as plain text."),
        "download-macos": ("Download for macOS", "Download"),
        "download-windows": ("Download for Windows", "Download"),
        "download-android": ("Download for Android", "Download"),
        "site": ("bentocloud.app", "bentocloud.app"),
        "guides": ("User guides", "User guides"),
        "contributing": ("Contributing guide", "Contribute"),
        "issues": ("Good first issues", "Issues"),
        "security": ("Security policy", "Security"),
        "docs": ("Developer docs", "Docs"),
    },
    "es": {
        "brand": ("Bento", "Bento", "Bento"),
        "install": ("Instalar", "Instalar", "Instalar"),
        "how": ("Cómo funciona", "Cómo", "Cómo funciona"),
        "privacy": ("Privacidad", "Cifrado", "Privacidad"),
        "agents": ("Para agentes", "Agentes", "Para agentes"),
        "lang": ("English", "English", "Read in English"),
        "linux": ("Linux", "App de escritorio para cualquier distro. Sin sudo."),
        "macos": ("macOS", "macOS 13+, Apple silicon o Intel."),
        "windows": ("Windows", "Windows x64, instalador."),
        "android": ("Android", "Android 10 o posterior, APK firmado."),
        "terminal": ("Terminal y agentes de IA", "CLI para servidores, Raspberry Pi y agentes de código."),
        "pick-terminal": "Terminal",
        "source": ("Compilar desde el código", "Para quien contribuye: API, worker y web en tu equipo."),
        "text": ("Edición en texto", "Toda esta página en texto plano."),
        "download-macos": ("Descargar para macOS", "Descargar"),
        "download-windows": ("Descargar para Windows", "Descargar"),
        "download-android": ("Descargar para Android", "Descargar"),
        "site": ("bentocloud.app", "bentocloud.app"),
        "guides": ("Guías de uso", "Guías de uso"),
        "contributing": ("Guía para contribuir", "Contribuir"),
        "issues": ("Primeros issues", "Issues"),
        "security": ("Política de seguridad", "Seguridad"),
        "docs": ("Docs de desarrollo", "Docs"),
    },
}

NAV = ("brand", "install", "how", "privacy", "agents", "lang")
DRAWERS = {  # key -> (icon, chip)
    "linux": ("monitor", "curl | sh"),
    "macos": ("laptop", ".dmg"),
    "windows": ("layout-grid", "Setup.exe"),
    "android": ("smartphone", ".apk"),
    "terminal": ("square-terminal", "bento"),
    "source": ("code", "make up"),
    "text": ("file-text", "README"),
}
KEYS = {  # key -> (icon, primary, quarter width)
    "download-macos": ("download", True, False),
    "download-windows": ("download", True, False),
    "download-android": ("download", True, False),
    "site": ("globe", True, False),
    "guides": ("book-open", False, False),
    "contributing": ("git-pull-request", False, True),
    "issues": ("sparkles", False, True),
    "security": ("shield", False, True),
    "docs": ("book-open", False, True),
}

PICKS = ("linux", "macos", "windows", "android", "terminal")  # platform buttons above the drawers, same icons

NAV_SIZE = ((139.667, 48), (54, 40))  # (desktop, mobile): one sixth of the column
DRAWER_SIZE = ((787.72, 56), (304.56, 60))  # 94% of the column, next to the native disclosure triangle
HALF_KEY = ((419, 52), (162, 48))
QUARTER_KEY = ((209.5, 52), (81, 48))
PICK_SIZE = ((167.6, 56), (64.8, 60))  # one fifth of the column


def _plate(s: Scene, x: float, y: float, w: float, h: float, r: float, fill: str, stroke: str | None = None) -> str:
    """A filled shape whose 1 px border, when it has one, stays inside its box."""
    if stroke:
        return s.rect(x + 0.5, y + 0.5, w - 1, h - 1, r - 0.5, fill, stroke)
    return s.rect(x, y, w, h, r, fill)


def _label_w(s: Scene, label: str, size: float, weight: int, icon: float = 0, gap: float = 7) -> float:
    return s.width(label, size, weight) + (icon + gap if icon else 0)


def _label(s: Scene, cx: float, cy: float, label: str, size: float, weight: int, fill: str, icon: str | None = None,
           icon_size: float = 16, gap: float = 7) -> str:  # fmt: skip
    """An optional icon and one line of text, centered together on (cx, cy)."""
    x = cx - _label_w(s, label, size, weight, icon_size if icon else 0, gap) / 2
    parts = []
    if icon:
        parts.append(s.icon(icon, x, cy - icon_size / 2, icon_size, fill, sw=1.7))
        x += icon_size + gap
    parts.append(s.text(x, cy + size * 0.355, label, size, weight, fill))
    return "".join(parts)


def _nav(key: str) -> Callable[[Ctx], Scene]:
    def build(ctx: Ctx) -> Scene:
        desktop, mobile, title = T[ctx.lang][key]
        m = ctx.mobile
        w, h = NAV_SIZE[m]
        s = Scene(ctx, h, w=w, title=title)
        c = s.c
        inset = 2 if m else 3
        cx, cy = w / 2, h / 2
        fill = c.lacquer_hi if key == "lang" else c.lacquer
        s.add(_plate(s, inset, 4, w - inset * 2, h - 8, (h - 8) / 2, fill, c.lacquer_line))
        if key == "brand":
            mark = 20 if m else 21
            word_w = 0 if m else 7 + s.width(desktop, 15, 600, spacing=-0.03)
            x = cx - (mark + word_w) / 2
            s.add(s.logo(x, cy - mark / 2, mark, box=c.lacquer_fg, cell=c.lacquer))
            if not m:
                s.add(s.text(x + mark + 7, cy + 5.4, desktop, 15, 600, c.lacquer_fg, spacing=-0.03))
        elif m:
            s.add(_label(s, cx, cy, mobile, 11, 500, c.lacquer_fg))
        else:
            icon = "globe" if key == "lang" else None
            s.add(_label(s, cx, cy, desktop, 13, 500, c.lacquer_fg, icon, 14, 6))
        return s

    return build


def _drawer(key: str) -> Callable[[Ctx], Scene]:
    def build(ctx: Ctx) -> Scene:
        name, desc = T[ctx.lang][key]
        icon, chip_label = DRAWERS[key]
        m = ctx.mobile
        w, h = DRAWER_SIZE[m]
        s = Scene(ctx, h, w=w, title=f"{name}. {desc}")
        c = s.c
        edge = 12 if m else 16
        box_x = 10 if m else 12
        text_x = box_x + 32 + (10 if m else 14)
        s.add(
            _plate(s, 0, 0, w, h, 14, c.lacquer, c.lacquer_line),
            s.rect(box_x, (h - 32) / 2, 32, 32, 9, c.lacquer_hi),
            s.icon(icon, box_x + 7, (h - 32) / 2 + 7, 18, c.lacquer_fg, sw=1.6),
        )
        chip_size, chip_pad = (11, 9) if m else (11.5, 11)
        chip_w = s.width(chip_label, chip_size, 500, "mono") + chip_pad * 2
        chip_x = w - edge - chip_w
        s.add(
            s.rect(chip_x, (h - 24) / 2, chip_w, 24, 12, c.lacquer_hi),
            s.text(chip_x + chip_pad, h / 2 + chip_size * 0.35, chip_label, chip_size, 500, c.lacquer_fg, font="mono"),
        )
        room = chip_x - (8 if m else 16) - text_x
        if m:
            size = next((size for size in (14, 13.5, 13) if s.width(name, size, 600) <= room), 13)
            s.add(
                s.text(text_x, 26, s.fit(name, size, room, 600), size, 600, c.lacquer_fg),
                s.text(text_x, 43.5, s.fit(desc, 11.5, room), 11.5, 400, c.lacquer_muted),
            )
        else:
            name_w = s.width(name, 15, 600)
            s.add(
                s.text(text_x, 33.5, name, 15, 600, c.lacquer_fg),
                s.text(text_x + name_w + 12, 33.5, s.fit(desc, 12.5, room - name_w - 12), 12.5, 400, c.lacquer_muted),
            )
        return s

    return build


def _key(key: str) -> Callable[[Ctx], Scene]:
    def build(ctx: Ctx) -> Scene:
        desktop, mobile = T[ctx.lang][key]
        icon, primary, quarter = KEYS[key]
        m = ctx.mobile
        w, h = (QUARTER_KEY if quarter else HALF_KEY)[m]
        s = Scene(ctx, h, w=w, title=desktop)
        c = s.c
        fg = c.key_fg if primary else c.lacquer_fg
        weight = 600 if primary else 500
        s.add(_plate(s, 3, 4, w - 6, h - 8, 12, c.key if primary else c.lacquer, None if primary else c.lacquer_line))
        if m and quarter:
            options = [(mobile, 11, False)]
        elif m:
            options = [(mobile, 12.5, True), (mobile, 12, True), (mobile, 12, False)]
        elif primary:
            options = [(desktop, 14, True), (desktop, 13, True)]
        else:
            options = [(desktop, 13.5, True), (desktop, 12.5, True), (desktop, 12.5, False)]
        room = w - 6 - (12 if m else 24)
        label, size, with_icon = next(
            (o for o in options if _label_w(s, o[0], o[1], weight, 16 if o[2] else 0, 8) <= room), options[-1]
        )
        s.add(_label(s, w / 2, h / 2, label, size, weight, fg, icon if with_icon else None, 16, 8))
        return s

    return build


def _pick(key: str) -> Callable[[Ctx], Scene]:
    """A platform button: a link that opens that platform's drawer. Icon beside the name, or above it on a phone."""

    def build(ctx: Ctx) -> Scene:
        t = T[ctx.lang]
        label = t["pick-terminal"] if key == "terminal" else t[key][0]
        icon = DRAWERS[key][0]
        m = ctx.mobile
        w, h = PICK_SIZE[m]
        s = Scene(ctx, h, w=w, title=label)
        c = s.c
        inset = 2 if m else 3
        s.add(_plate(s, inset, 4, w - inset * 2, h - 8, 12 if m else 14, c.lacquer, c.lacquer_line))
        if m:
            s.add(
                s.icon(icon, (w - 18) / 2, 12, 18, c.lacquer_fg, sw=1.6),
                s.text(w / 2, 45, s.fit(label, 11, w - inset * 2 - 6, 500), 11, 500, c.lacquer_fg, anchor="middle"),
            )
        else:
            s.add(_label(s, w / 2, h / 2, label, 14, 500, c.lacquer_fg, icon, 17, 8))
        return s

    return build


SCENES = {
    **{f"nav-{key}": _nav(key) for key in NAV},
    **{f"drawer-{key}": _drawer(key) for key in DRAWERS},
    **{f"key-{key}": _key(key) for key in KEYS},
    **{f"pick-{key}": _pick(key) for key in PICKS},
}
