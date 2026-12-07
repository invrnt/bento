"""Agents: Bento in the terminal, driven by an AI assistant.

You ask in your own words; the assistant types real `bento` commands (guide, tree, a dry run, the uploads)
and each file slides into its folder. Commands, flags and JSON keys come from docs/user/en/cli.md and
apps/api/src/bento/interfaces/cli (guide.md, transfer.py, commands/drive.py).
"""

from kit import GAP, PAD, Ctx, Scene

THEMED = True

T = {
    "en": {
        "title": "Bento in the terminal: a CLI your AI assistant can drive.",
        "desc": "You ask in your own words. The assistant reads bento guide, looks at your folders with bento tree, "
        "does a dry run and uploads each file to its folder. Every command can answer in JSON, uploading twice "
        "never duplicates and deletes go to the 30-day trash.",
        "eyebrow": "For AI agents",
        "heading": "A CLI your assistant can drive",
        "ask": "You ask",
        "quote": "Put the photos and PDFs in ~/Downloads where they belong in my Bento.",
        "works": "Works with Claude Code, Codex and any assistant that can use a terminal.",
        "place": "Everything in its place",
        "downloads": "Downloads",
        "docs": "Documents",
        "invoices": "Invoices",
        "photos": "Photos",
        "pdf": "invoice-0331.pdf",
        "jpg": "beach.jpg",
        "f1": "Structured output for every command",
        "f2": "--dry-run shows the plan before uploading",
        "f3": "Uploading twice never duplicates",
        "f4": "Deletes go to the 30-day trash",
    },
    "es": {
        "title": "Bento en la terminal: un CLI que tu asistente de IA sabe usar.",
        "desc": "Tú pides con tus palabras. El asistente lee bento guide, mira tus carpetas con bento tree, hace una "
        "simulación y sube cada archivo a su carpeta. Cada comando puede responder en JSON, subir dos veces nunca "
        "duplica y lo borrado va a la papelera de 30 días.",
        "eyebrow": "Para agentes de IA",
        "heading": "Un CLI que tu asistente sabe usar",
        "ask": "Tú pides",
        "quote": "Pon las fotos y los PDF de ~/Descargas en su sitio en mi Bento.",
        "works": "Funciona con Claude Code, Codex y cualquier asistente que use la terminal.",
        "place": "Todo en su lugar",
        "downloads": "Descargas",
        "docs": "Documentos",
        "invoices": "Facturas",
        "photos": "Fotos",
        "pdf": "factura-0331.pdf",
        "jpg": "playa.jpg",
        "f1": "Salida estructurada en cada comando",
        "f2": "--dry-run muestra el plan antes de subir",
        "f3": "Subir dos veces nunca duplica",
        "f4": "Lo borrado va a la papelera de 30 días",
    },
}

GUIDE_HEAD = "# Bento CLI — guide for AI agents"  # first line of interfaces/cli/guide.md, what `bento guide` prints
PLAN = '{"dry_run": true, "uploaded": 0, … "planned": 1, …}'
DONE = '{"dry_run": false, "uploaded": 1, "duplicates": 0, …}'
DONE_SHORT = '{… "uploaded": 1, "duplicates": 0, …}'
FACT_ICONS = ("code", "shield-check", "copy", "trash-2")


def _caret(s: Scene, x: float, y: float, value: str, t0: float, end: float, size: float, hold: float) -> str:
    """One caret for a typed line: visible only from `t0` until `hold` seconds after the line is typed.

    `Scene.typed` draws a caret per text that stays for the whole cycle; a session with several lines needs
    a single one that walks from line to line.
    """
    c = s.c
    width = s.width(value, size, 400, "mono")
    start = {"opacity": 0, "transform": "translate(0,0)"}
    typed = f"translate({width:.2f}px,0)"
    move = s.track(
        [
            (0, start, "steps(1,end)"),
            (t0, {"opacity": 1, "transform": "translate(0,0)"}, f"steps({max(1, len(value))},end)"),
            (end, {"opacity": 1, "transform": typed}, "steps(1,end)"),
            (end + hold, {"opacity": 0, "transform": typed}, "steps(1,end)"),
            (s.cycle, start),
        ],
        base={"opacity": 0},
    )
    blink = s.loop({0: {"opacity": 1}, 50: {"opacity": 1}, 51: {"opacity": 0}, 100: {"opacity": 0}}, 1.1)
    return s.g(s.rect(x + 1, y - size * 0.86, size * 0.52, size * 1.08, 1, c.term_fg, cls=blink), cls=move)


def build(ctx: Ctx) -> Scene:
    t = ctx.pick(T)
    m = ctx.mobile
    cycle = 20.0 if m else 24.0
    s = Scene(ctx, 0, title=t.title, desc=t.desc, cycle=cycle)
    c, w = s.c, s.w
    out = cycle - 0.7
    head, top = s.heading(t.eyebrow, t.heading)
    s.add(head)

    # --- the session: real commands, in the order the guide teaches ---------------------------
    inv, pho = f"/{t.docs}/{t.invoices}", f"/{t.photos}"
    src = "" if m else f"~/{t.downloads}/"
    script: list[tuple[list[str], str]] = [(["bento guide"], "guide")]
    if not m:
        script.append((["bento tree --no-files"], "tree"))
        script.append(([f"bento upload {src}{t.pdf} \\", f"--to {inv} --dry-run --json"], "plan"))
    script.append(([f"bento upload {src}{t.pdf} \\", f"--to {inv} --json"], "pdf"))
    if m:
        script.append(([f"bento upload {t.jpg} \\", f"--to {pho} --json"], "jpg"))
    else:
        script.append(([f"bento upload {src}{t.jpg} --to {pho} --json"], "jpg"))
    tree_rows = [(0, t.docs), (1, t.invoices), (0, t.photos)]

    # --- measures -----------------------------------------------------------------------------
    pad = 14 if m else 16
    mono, mono_out, lh, block_gap = (11, 11, 17, 6) if m else (12, 11.5, 17, 6)
    cps = 22.0 if m else 26.0
    ch = s.width("0", mono, 400, "mono")
    b_w = w if m else 330
    a_w = w if m else w - b_w - GAP
    inner = b_w - pad * 2
    q_size, q_lh = (13, 19) if m else (13.5, 20)
    quote = s.wrap(f"“{t.quote}”", q_size, inner - 26)
    quote_h = len(quote) * q_lh + 18
    works = s.wrap(t.works, 12, inner - 4)
    b1_h = 42 + quote_h + 24 + (len(works) - 1) * 17 + pad - 2
    row_h = 34.0
    b2_h = 42 + 3 * row_h + pad
    lines = sum(len(cmd) + (len(tree_rows) if kind == "tree" else 1) for cmd, kind in script)
    term_h = 56 + (lines - 1) * lh + (len(script) - 1) * block_gap + 15
    a_h = term_h + 28

    if m:
        b1 = (0, top, w, b1_h)
        a = (0, top + b1_h + GAP, w, a_h)
        b2 = (0, a[1] + a_h + GAP, w, b2_h)
        facts_y = b2[1] + b2_h + GAP
    else:
        a_h = max(a_h, b1_h + GAP + b2_h)
        term_h = a_h - 28
        b2_h = a_h - b1_h - GAP
        row_h = (b2_h - 42 - pad) / 3
        a = (0, top, a_w, a_h)
        b1 = (a_w + GAP, top, b_w, b1_h)
        b2 = (a_w + GAP, top + b1_h + GAP, b_w, b2_h)
        facts_y = top + a_h + GAP

    def label(x: float, y: float, icon: str, value: str) -> str:
        mark = s.icon(icon, x + pad + 1, y + 16, 14, c.muted, sw=1.5)
        return mark + s.text(x + pad + 22, y + 27.5, value, 12, 500, c.muted)

    # --- B1: you ask --------------------------------------------------------------------------
    bx, by, _, _ = b1
    bubble = [s.card(bx + pad, by + 42, inner, quote_h)]
    for i, line in enumerate(quote):
        bubble.append(s.text(bx + pad + 13, by + 42 + 24 + i * q_lh, line, q_size, 400, c.ink))
    note = "".join(
        s.text(bx + pad + 2, by + 42 + quote_h + 22 + i * 17, line, 12, 400, c.muted) for i, line in enumerate(works)
    )
    s.add(
        s.comp(*b1),
        label(bx, by, "message-square", t.ask),
        s.g(*bubble, cls=s.show(0.3, dy=5, dur=0.5)),
        note,
    )

    # --- A: the terminal ----------------------------------------------------------------------
    ax, ay, _, _ = a
    tx, ty, tw = ax + 14, ay + 14, a_w - 28
    x0, ly = tx + 16, ty + 56.0
    session: list[str] = []
    marks: dict[str, float] = {}
    clock = 1.4
    for index, (cmd, kind) in enumerate(script):
        final = index == len(script) - 1
        prompt = s.text(x0, ly, "$", mono, 400, c.term_accent, font="mono")
        session.append(s.g(prompt, cls=s.show(clock - 0.3, dy=0, dur=0.2)))
        for i, line in enumerate(cmd):
            x = x0 + ch * (2 if i == 0 else 4)
            typed, end = s.typed(x, ly, line, clock, cps=cps, size=mono, out=cycle - 0.2, caret=False)
            hold = 0.02 if i < len(cmd) - 1 else (out - end if final else 0.4)
            session += [typed, _caret(s, x, ly, line, clock, end, mono, hold)]
            clock, ly = end + 0.05, ly + lh
        shown = clock + 0.35
        marks[kind] = shown
        replies: list[str] = []
        if kind == "guide":
            replies.append(s.text(x0, ly, GUIDE_HEAD, mono_out, 400, c.term_muted, font="mono"))
        elif kind == "tree":
            for depth, name in tree_rows:
                x = x0 + depth * ch * 4
                elbow = s.path(f"M{x + 3:.1f} {ly - 11:.1f}V{ly - 4:.1f}H{x + 12:.1f}", None, c.term_muted, 1)
                replies.append(elbow + s.text(x + 18, ly, f"{name}/", mono_out, 400, c.term_muted, font="mono"))
                ly += lh
            ly -= lh
        elif kind == "plan":
            replies.append(s.text(x0, ly, PLAN, mono_out, 400, c.term_muted, font="mono"))
        else:
            reply = DONE_SHORT if m else DONE
            replies.append(
                s.check(x0 + 5, ly - 4, 12, c.term_ok, 1.7)
                + s.text(x0 + 17, ly, reply, mono_out, 400, c.term_muted, font="mono")
            )
        for i, reply in enumerate(replies):
            session.append(s.g(reply, cls=s.show(shown + i * 0.12, dy=3, dur=0.3)))
        clock = shown + (1.3 if kind == "tree" else 1.0)
        ly += lh + block_gap
    gone = {"opacity": 0}
    fade = s.track([(0, {"opacity": 1}), (out, {"opacity": 1}, "ease-in"), (out + 0.4, gone), (cycle, gone)])
    s.add(s.comp(*a), s.terminal(tx, ty, tw, term_h, "bento"), s.g(*session, cls=fade))

    # --- B2: everything in its place ----------------------------------------------------------
    bx, by, _, _ = b2
    cx, cy0 = bx + pad, by + 42
    chip_size = 11 if m else 11.5
    files = {1: (t.pdf, "file-text", c.pdf, c.pdf_soft, "pdf"), 2: (t.jpg, "image", c.image, c.image_soft, "jpg")}
    tray = [s.comp(*b2), label(bx, by, "layout-grid", t.place), s.card(cx, cy0, inner, 3 * row_h)]
    for i, (depth, name) in enumerate(tree_rows):
        cy = cy0 + row_h * (i + 0.5)
        if i:
            tray.append(s.line(cx + 12, cy0 + row_h * i, cx + inner - 12, cy0 + row_h * i, c.line))
        fx = cx + 13 + depth * 16
        row = s.icon("folder", fx, cy - 8, 16, c.folder, sw=1.7) + s.text(fx + 24, cy + 4.5, name, 13, 500)
        if depth:
            row += s.path(f"M{fx - 12:.1f} {cy - row_h / 2 + 5:.1f}V{cy:.1f}H{fx - 5:.1f}", None, c.line_strong, 1.2)
        tray.append(s.g(row, cls=s.show(marks["tree"] + i * 0.12, dy=4, dur=0.4)) if "tree" in marks else row)
        if i not in files:
            continue
        file_name, icon, tone, soft, kind = files[i]
        chip_w = 8 + 13 + 6 + s.width(file_name, chip_size, 400, "mono") + 9
        chip_x = cx + inner - 34 - chip_w
        chip = (
            s.rect(chip_x, cy - 11, chip_w, 22, 7, soft)
            + s.icon(icon, chip_x + 8, cy - 6.5, 13, tone, sw=1.5)
            + s.text(chip_x + 27, cy + 4, file_name, chip_size, 400, c.ink, font="mono")
        )
        landed = marks[kind]
        tray.append(s.g(chip, cls=s.show(landed, dx=-40, dy=0, dur=0.7)))
        tray.append(s.g(s.check(cx + inner - 18, cy, 13, c.success, 1.8), cls=s.show(landed + 0.75, dy=0, dur=0.3)))
    s.add(*tray)

    # --- facts --------------------------------------------------------------------------------
    facts = list(zip(FACT_ICONS, (t.f1, t.f2, t.f3, t.f4), strict=True))
    parts: list[str] = []
    if m:
        col_w = (w - pad * 2 - 12) / 2
        wrapped = [s.wrap(text, 12, col_w - 2, 500) for _, text in facts]
        y = facts_y + pad
        for r in range(2):
            for col in range(2):
                icon, _ = facts[r * 2 + col]
                x = pad + col * (col_w + 12)
                parts.append(s.icon(icon, x + 1, y, 16, c.accent_ink, sw=1.6))
                for i, line in enumerate(wrapped[r * 2 + col]):
                    parts.append(s.text(x + 1, y + 35 + i * 16, line, 12, 500))
            y += 24 + max(len(wrapped[r * 2]), len(wrapped[r * 2 + 1])) * 16 + (14 if r == 0 else 0)
        facts_h = y + pad - facts_y
    else:
        side, gutter = 22, 18
        col_w = (w - side * 2 - gutter * 3) / 4
        wrapped = [s.wrap(text, 12.5, col_w - 28, 500) for _, text in facts]
        facts_h = max(76, 42 + max(len(lines_) for lines_ in wrapped) * 17)
        for i, (icon, _) in enumerate(facts):
            x = side + i * (col_w + gutter)
            first = facts_y + (facts_h - len(wrapped[i]) * 17) / 2 + 12.5
            parts.append(s.icon(icon, x, facts_y + facts_h / 2 - 8.5, 17, c.accent_ink, sw=1.6))
            for k, line in enumerate(wrapped[i]):
                parts.append(s.text(x + 28, first + k * 17, line, 12.5, 500))
    s.add(s.comp(0, facts_y, w, facts_h), *parts)

    s.h = facts_y + facts_h + PAD
    return s


SCENES = {"agents": build}
