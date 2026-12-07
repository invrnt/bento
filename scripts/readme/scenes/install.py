"""Install: the section header, with a platform switcher that plays by itself.

One compartment: five tabs, a dark well with the single step for the active platform, and a hint pointing
at the native drawers below. A pill slides from tab to tab while the five contents cross-fade in place.
With motion off the scene rests on Linux.
"""

from kit import PAD, Ctx, Scene

THEMED = True

RAW = "https://raw.githubusercontent.com/invrnt/bento/main/scripts/install"
SHORT = "https://raw.githubusercontent.com/…"

T = {
    "en": {
        "title": "Install Bento on your computer, your phone or a server.",
        "desc": "A switcher goes through Linux, macOS, Windows, Android and the terminal, showing the one step that "
        "installs Bento on each. The copyable commands are in the drawers below.",
        "eyebrow": "Install",
        "heading": "On your computer, your phone or a server",
        "terminal": "Terminal",
        "linux": "Desktop app for any distro. Nothing runs with sudo.",
        "macos_main": "Signed and notarized .dmg",
        "macos": "macOS 13 or later, Apple silicon or Intel. Drag Bento to Applications.",
        "windows_main": "Bento-<version>-Setup.exe",
        "windows": "Signed installer for Windows x64. Installs for your user.",
        "android_main": "Signed APK, arm64-v8a or universal",
        "android": "Android 10 or later. Join by scanning a QR from your computer.",
        "cli": "The bento CLI for servers and AI agents.|Then: bento setup",
        "hint": "Open your platform below to copy the command.",
    },
    "es": {
        "title": "Instala Bento en tu computador, tu teléfono o un servidor.",
        "desc": "Un selector recorre Linux, macOS, Windows, Android y la terminal, y muestra el único paso que "
        "instala Bento en cada uno. Los comandos para copiar están en los cajones de abajo.",
        "eyebrow": "Instalar",
        "heading": "En tu computador, tu teléfono o un servidor",
        "terminal": "Terminal",
        "linux": "App de escritorio para cualquier distro. Nada se ejecuta con sudo.",
        "macos_main": ".dmg firmado y notarizado",
        "macos": "macOS 13 o posterior, Apple silicon o Intel. Arrastra Bento a Aplicaciones.",
        "windows_main": "Bento-<versión>-Setup.exe",
        "windows": "Instalador firmado para Windows x64. Se instala para tu usuario.",
        "android_main": "APK firmado, arm64-v8a o universal",
        "android": "Android 10 o posterior. Únete escaneando un QR desde tu computador.",
        "cli": "El CLI bento para servidores y agentes de IA.|Después: bento setup",
        "hint": "Abre tu plataforma abajo para copiar el comando.",
    },
}

SLOT = 3.4  # seconds per platform
CYCLE = SLOT * 5
MOVE = 0.45  # the pill travels during the last MOVE seconds of a slot
FADE = 0.2  # old content leaves, then the new one arrives, inside the same MOVE window


def _slot(s: Scene, index: int, lift: float = 0.0) -> str:
    """Visibility track for the thing that belongs to slot `index`; slot 0 is the resting state."""
    start, end = index * SLOT, (index + 1) * SLOT
    arriving = {"opacity": 0, "transform": f"translate(0,{lift}px)"}
    shown = {"opacity": 1, "transform": "translate(0,0)"}
    gone = {"opacity": 0, "transform": "translate(0,0)"}
    leave = [(end - MOVE, shown, "ease-in"), (end - MOVE + FADE, gone)]
    if index == 0:
        return s.track([(0, shown), *leave, (CYCLE - MOVE + FADE, arriving), (CYCLE, shown)])
    keys = [(0, arriving), (start - MOVE + FADE, arriving), (start, shown), *leave, (CYCLE, gone)]
    return s.track(keys, base={"opacity": 0})


def _command(s: Scene, script: str, size: float, room: float) -> str:
    """The longest form of the install command that fits in `room` px."""
    if s.ctx.mobile:
        return f"curl -fsSL …/{script} | sh"
    for url in (f"{RAW}/{script}", f"{SHORT}/{script}"):
        command = f"curl -fsSL {url} | sh"
        if s.width(f"$ {command}", size, 400, "mono") <= room:
            return command
    return f"curl -fsSL …/{script} | sh"


def build(ctx: Ctx) -> Scene:
    t = ctx.pick(T)
    m = ctx.mobile
    s = Scene(ctx, 0, title=t.title, desc=t.desc, cycle=CYCLE)
    c, w = s.c, s.w

    markup, top = s.heading(t.eyebrow, t.heading)
    s.add(markup)

    pad = 12 if m else 20
    inner = w - pad * 2

    # --- geometry ----------------------------------------------------------------------------
    tabs_y = top + pad
    tabs_h = 36 if m else 42
    inset = 3 if m else 4
    seg = (inner - inset * 2) / 5
    label_size = 11 if m else 12.5
    icon_size = 15

    well_y = tabs_y + tabs_h + (8 if m else 10)
    well_pad = 14 if m else 18
    mono = 11.5 if m else 12
    prose = 12.5 if m else 13
    cap_size, cap_lh = (11, 16) if m else (11.5, 17)
    room = inner - well_pad * 2
    main_top = well_y + (25 if m else 28)
    cap_top = main_top + (19 if m else 21)

    platforms = [
        ("Linux", "monitor", ("cmd", _command(s, "install-desktop.sh", mono, room)), t.linux),
        ("macOS", "laptop", ("text", t.macos_main), t.macos),
        ("Windows", "layout-grid", ("file", t.windows_main), t.windows),
        ("Android", "smartphone", ("text", t.android_main), t.android),
        (t.terminal, "square-terminal", ("cmd", _command(s, "install.sh", mono, room)), t.cli),
    ]
    # "|" marks where a caption breaks on a phone, so a command is never split across lines.
    captions = [s.wrap(caption.replace("|", "\n" if m else " "), cap_size, room) for *_, caption in platforms]
    well_h = cap_top - well_y + (max(len(lines) for lines in captions) - 1) * cap_lh + (13 if m else 15)

    hint_size, hint_lh = (12, 17) if m else (12.5, 19)
    hint_x = pad + 20
    hint = s.wrap(t.hint, hint_size, w - pad - hint_x)
    hint_y = well_y + well_h + (25 if m else 28)
    bottom = hint_y + (len(hint) - 1) * hint_lh + (pad + 1 if m else pad - 2)
    s.h = bottom + PAD

    s.add(s.comp(0, top, w, bottom - top))

    # --- tabs --------------------------------------------------------------------------------
    s.add(s.card(pad, tabs_y, inner, tabs_h, r=12))
    travel = []
    for i in range(5):
        at = {"transform": f"translate({seg * i:.2f}px,0)"}
        travel += [(i * SLOT, at), ((i + 1) * SLOT - MOVE, at, "cubic-bezier(.5,0,.2,1)")]
    travel.append((CYCLE, {"transform": "translate(0,0)"}))
    pill = s.rect(pad + inset, tabs_y + inset, seg, tabs_h - inset * 2, 12 - inset, c.accent_soft)
    s.add(s.g(pill, cls=s.track(travel)))

    base_y = tabs_y + tabs_h / 2 + label_size * 0.36
    for i, (label, icon, _, _) in enumerate(platforms):
        label_w = s.width(label, label_size, 500)
        content_w = label_w if m else icon_size + 7 + label_w
        x = pad + inset + seg * i + (seg - content_w) / 2

        def tab(ink: str, x=x, label=label, icon=icon) -> str:
            if m:
                return s.text(x, base_y, label, label_size, 500, ink)
            return s.icon(icon, x, tabs_y + (tabs_h - icon_size) / 2, icon_size, ink) + s.text(
                x + icon_size + 7, base_y, label, label_size, 500, ink
            )

        s.add(tab(c.muted), s.g(tab(c.accent_ink), cls=_slot(s, i)))

    # --- the step for the active platform ------------------------------------------------------
    s.add(s.rect(pad + 0.5, well_y + 0.5, inner - 1, well_h - 1, 12, c.term, c.term_line))
    x = pad + well_pad
    tallest = max(len(lines) for lines in captions)
    for i, (_, _, (kind, main), _) in enumerate(platforms):
        drop = (tallest - len(captions[i])) * cap_lh / 2  # shorter captions sit centered in the well
        main_y, cap_y = main_top + drop, cap_top + drop
        if kind == "cmd":
            lead = s.width("$ ", mono, 400, "mono")
            parts = [
                s.text(x, main_y, "$", mono, 400, c.term_accent, font="mono"),
                s.text(x + lead, main_y, main, mono, 400, c.term_fg, font="mono"),
            ]
        else:
            glyph = 14 if m else 15
            parts = [s.icon("download", x, main_y - glyph + 2.5, glyph, c.term_accent)]
            if kind == "file":
                parts.append(s.text(x + glyph + 8, main_y, main, mono, 400, c.term_fg, font="mono"))
            else:
                parts.append(s.text(x + glyph + 8, main_y, main, prose, 500, c.term_fg))
        for row, line in enumerate(captions[i]):
            parts.append(s.text(x, cap_y + row * cap_lh, line, cap_size, 400, c.term_muted))
        s.add(s.g(*parts, cls=_slot(s, i, lift=4)))

    # --- hint --------------------------------------------------------------------------------
    nod = s.loop({0: {"transform": "translate(0,-1.5px)"}, 50: {"transform": "translate(0,1.5px)"},
                  100: {"transform": "translate(0,-1.5px)"}}, 2.8)  # fmt: skip
    arrow_x = pad + 8
    s.add(s.g(s.arrow(arrow_x, hint_y - 10.5, arrow_x, hint_y + 0.5, c.faint, 1.5, 4.5), cls=nod))
    for row, line in enumerate(hint):
        s.add(s.text(hint_x, hint_y + row * hint_lh, line, hint_size, 400, c.muted))
    return s


SCENES = {"install": build}
