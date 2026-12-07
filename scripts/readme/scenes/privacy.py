"""Privacy: what you see on your device versus what Telegram sees.

Two compartments face each other across a lock: readable files on the left, opaque encrypted parts on the
right, where only sizes and times survive. Below, four short facts. Every few seconds one file "travels":
its row lights up, a dot crosses the lock and the matching encrypted row reshuffles its name.
"""

from kit import GAP, PAD, Ctx, Scene

THEMED = True

T = {
    "en": {
        "title": "Privacy: what leaves your device is already encrypted.",
        "desc": "On your device you see file names, dates and places. After AES-256-GCM encryption, Telegram only "
        "sees unreadable parts with a size and a time. No accounts, no Bento servers storing your files, no "
        "analytics, no ads, and nothing is used to train AI.",
        "eyebrow": "Privacy",
        "heading": "What leaves your device is already encrypted",
        "device": "On your device",
        "device_note": "Readable only with the keys that your devices and your recovery kit hold.",
        "telegram": "What Telegram sees",
        "telegram_note": "Sizes, times and your device sessions. Never names, dates, places or content.",
        "here": "Encrypted here",
        "n1": "Beach at sunset.jpg",
        "m1": "12 Aug · Cartagena",
        "n2": "Rental contract.pdf",
        "m2": "3 pages · text recognized",
        "n3": "Passport.pdf",
        "m3": "Documents / Identity",
        "s1": "4.0 MB · 14:02",
        "s2": "1.2 MB · 14:02",
        "s3": "820 KB · 14:03",
        "f1": "No accounts and no Bento servers that store your files.",
        "f2": "No analytics, no ads.",
        "f3": "Nothing is used to train AI.",
        "f4": "What you choose to share in Telegram leaves unencrypted, and Bento tells you first.",
    },
    "es": {
        "title": "Privacidad: lo que sale de tu equipo ya va cifrado.",
        "desc": "En tu equipo ves nombres, fechas y lugares. Después del cifrado AES-256-GCM, Telegram solo ve "
        "partes ilegibles con un tamaño y una hora. Sin cuentas, sin servidores de Bento que guarden tus archivos, "
        "sin analíticas ni publicidad, y nada se usa para entrenar inteligencia artificial.",
        "eyebrow": "Privacidad",
        "heading": "Lo que sale de tu equipo ya va cifrado",
        "device": "En tu equipo",
        "device_note": "Solo se lee con las claves que tienen tus equipos y tu kit de recuperación.",
        "telegram": "Lo que ve Telegram",
        "telegram_note": "Tamaños, horas y las sesiones de tus equipos. Nunca nombres, fechas, lugares ni contenido.",
        "here": "Se cifra aquí",
        "n1": "Playa al atardecer.jpg",
        "m1": "12 ago · Cartagena",
        "n2": "Contrato de arriendo.pdf",
        "m2": "3 páginas · texto reconocido",
        "n3": "Pasaporte.pdf",
        "m3": "Documentos / Identidad",
        "s1": "4,0 MB · 14:02",
        "s2": "1,2 MB · 14:02",
        "s3": "820 KB · 14:03",
        "f1": "Sin cuentas ni servidores de Bento que guarden tus archivos.",
        "f2": "Sin analíticas ni publicidad.",
        "f3": "Nada se usa para entrenar inteligencia artificial.",
        "f4": "Lo que decides compartir por Telegram sale sin cifrar, y Bento te lo avisa antes.",
    },
}

CYCLE = 16.0
TRAVEL = (2.0, 6.8, 11.6)  # when each file starts its trip through the lock
ROW_H, ROW_GAP = 44, 8
CIPHER = (
    ("7f3a…c91e.part", "b20d…4e7a.part", "e61c…03bf.part", "59a8…d2f0.part"),
    ("0c4e…a7d2.part", "d915…6b3c.part", "3fa0…e84d.part", "86b7…1c59.part"),
    ("a81b…52f6.part", "4d6f…9a10.part", "f273…b0c8.part", "1e95…7ad4.part"),
)
FACT_ICONS = ("server", "eye-off", "sparkles", "share-2")


def build(ctx: Ctx) -> Scene:
    t = ctx.pick(T)
    m = ctx.mobile
    s = Scene(ctx, 0, title=t.title, desc=t.desc, cycle=CYCLE)
    c, w = s.c, s.w
    markup, top = s.heading(t.eyebrow, t.heading)
    s.add(markup)

    inner = 14 if m else 16
    title_size = 14 if m else 15
    note_lh = 17 if m else 18
    rows_off = 46  # from the compartment's top to its first row
    rows_h = 3 * ROW_H + 2 * ROW_GAP

    def comp_height(note: str, comp_w: float) -> float:
        lines = len(s.wrap(note, 12, comp_w - inner * 2 - 4))
        return rows_off + rows_h + 22 + (lines - 1) * note_lh + 16

    # --- layout -----------------------------------------------------------------------------
    if m:
        a_box = (0, top, w, comp_height(t.device_note, w))
        strip_y = top + a_box[3]
        b_box = (0, strip_y + 64, w, comp_height(t.telegram_note, w))
        lock_y = strip_y + 32
        row1_end = b_box[1] + b_box[3]
    else:
        side = 340
        h1 = max(comp_height(t.device_note, side), comp_height(t.telegram_note, side))
        a_box = (0, top, side, h1)
        b_box = (w - side, top, side, h1)
        lock_y = top + rows_off + ROW_H + ROW_GAP + ROW_H / 2  # level with the middle row
        row1_end = top + h1

    def row_box(box: tuple[float, float, float, float], i: int) -> tuple[float, float, float, float]:
        return box[0] + inner, box[1] + rows_off + i * (ROW_H + ROW_GAP), box[2] - inner * 2, ROW_H

    def pulse(t0: float, t1: float, fade: float = 0.4) -> str:
        """Class for something that only exists between `t0` and `t1`."""
        keys = [(0, {"opacity": 0}), (t0, {"opacity": 0}), (t0 + fade, {"opacity": 1}), (t1 - fade, {"opacity": 1}),
                (t1, {"opacity": 0}), (CYCLE, {"opacity": 0})]  # fmt: skip
        return s.track(keys, ease="ease-in-out", base={"opacity": 0})

    def step(on: float, off: float, *, inverse: bool = False) -> str:
        """Class that shows (or, inverted, hides) an element exactly between `on` and `off`, with no fade."""
        hold = "steps(1,end)"
        a, b = (1, 0) if inverse else (0, 1)
        keys = [(0, {"opacity": a}, hold), (on, {"opacity": b}, hold), (off, {"opacity": a}, hold),
                (CYCLE, {"opacity": a}, hold)]  # fmt: skip
        return s.track(keys, base=None if inverse else {"opacity": 0})

    def header(box: tuple[float, float, float, float], icon: str, title: str, note: str) -> list[str]:
        x, y, bw, _ = box
        parts = [
            s.comp(*box),
            s.icon(icon, x + inner + 2, y + 15, 17, c.accent_ink),
            s.text(x + inner + 27, y + 29, title, title_size, 600),
        ]
        note_y = y + rows_off + rows_h + 22
        parts.append(s.para(x + inner + 2, note_y, note, 12, bw - inner * 2 - 4, note_lh)[0])
        return parts

    # --- A: on your device ------------------------------------------------------------------
    part_a = header(a_box, "laptop", t.device, t.device_note)
    for i in range(3):
        x, y, rw, rh = row_box(a_box, i)
        part_a.append(s.card(x, y, rw, rh))
        if i == 0:
            part_a.append(s.photo(x + 7, y + 7, 30, 30, seed=1, r=7))
        else:
            part_a.append(s.rect(x + 7, y + 7, 30, 30, 7, c.pdf_soft))
            part_a.append(s.icon("file-text", x + 14, y + 14, 16, c.pdf))
        room = rw - 47 - 12
        part_a.append(s.text(x + 47, y + 19, s.fit(getattr(t, f"n{i + 1}"), 12.5, room, 500), 12.5, 500))
        part_a.append(s.text(x + 47, y + 35, s.fit(getattr(t, f"m{i + 1}"), 11.5, room), 11.5, 400, c.muted))
        glow = pulse(TRAVEL[i], TRAVEL[i] + 1.8)
        part_a.append(s.rect(x + 1, y + 1, rw - 2, rh - 2, 11.5, None, c.accent, 1.5, cls=glow))
    s.add(*part_a)

    # --- B: what Telegram sees --------------------------------------------------------------
    part_b = header(b_box, "send", t.telegram, t.telegram_note)
    for i in range(3):
        x, y, rw, rh = row_box(b_box, i)
        arrive = TRAVEL[i] + 1.9
        part_b.append(s.card(x, y, rw, rh))
        part_b.append(s.rect(x + 7, y + 7, 30, 30, 7, c.well))
        part_b.append(s.icon("lock", x + 15, y + 15, 14, c.faint))
        names = CIPHER[i]
        part_b.append(s.text(x + 47, y + 19, names[0], 11.5, 400, c.faint, font="mono",
                             cls=step(arrive, arrive + 0.45, inverse=True)))  # fmt: skip
        for k, name in enumerate(names[1:]):
            tick = step(arrive + k * 0.15, arrive + (k + 1) * 0.15)
            part_b.append(s.text(x + 47, y + 19, name, 11.5, 400, c.faint, font="mono", cls=tick))
        part_b.append(s.text(x + 47, y + 35, getattr(t, f"s{i + 1}"), 11.5, 400, c.muted, font="mono"))
        flash = pulse(arrive - 0.1, arrive + 1.5)
        part_b.append(s.rect(x + 1, y + 1, rw - 2, rh - 2, 11.5, None, c.faint, 1.5, cls=flash))
    s.add(*part_b)

    # --- the lock, on the page between both -------------------------------------------------
    chip, chip_w = s.chip(0, 0, "AES-256-GCM", 11, c.accent_ink, c.accent_soft, h=22, pad=9, font="mono")
    lock = []
    if m:
        unit = 44 + 8 + chip_w
        lock_x = (w - unit) / 2 + 22
        lock.append(s.at(lock_x + 30, lock_y - 11, chip))
        left, right = (10, lock_x - 28), (lock_x + 30 + chip_w + 6, w - 12)
    else:
        lock_x = w / 2
        lock.append(s.text(lock_x, lock_y - 34, t.here, 12, 500, c.muted, "middle"))
        lock.append(s.at(lock_x - chip_w / 2, lock_y + 32, chip))
        left, right = (a_box[2] + 6, lock_x - 28), (lock_x + 28, b_box[0] - 8)
    dash = 'stroke-dasharray="1 5"'
    lock.append(s.line(left[0], lock_y, left[1], lock_y, c.line_strong, 1.5, extra=dash))
    lock.append(s.line(right[0], lock_y, right[1] - 3, lock_y, c.line_strong, 1.5, extra=dash))
    head = f"M{right[1] - 4:.1f} {lock_y - 4:.1f}l4 4-4 4"
    lock.append(s.path(head, None, c.faint, 1.5))
    for (x1, x2), color, phase in ((left, c.accent, 0.0), (right, c.faint, 0.6)):
        for k in range(2):
            drift = s.loop(
                {0: {"transform": "translate(0,0)", "opacity": 0}, 25: {"opacity": 0.9}, 75: {"opacity": 0.9},
                 100: {"transform": f"translate({x2 - x1 - 4:.1f}px,0)", "opacity": 0}},
                2.4, ease="linear", delay=phase + k * 1.2,
            )  # fmt: skip
            lock.append(s.circle(x1 + 2, lock_y, 1.7, color, cls=drift))
    lock.append(s.circle(lock_x, lock_y, 22, c.accent_soft))
    lock.append(s.icon("lock", lock_x - 10, lock_y - 10, 20, c.accent_ink, 1.7))
    for t0 in TRAVEL:
        for (x1, x2), color, start in ((left, c.accent, t0 + 0.5), (right, c.faint, t0 + 1.3)):
            span = f"translate({x2 - x1 - 6:.1f}px,0)"
            cross = s.track(
                [
                    (0, {"opacity": 0, "transform": "translate(0,0)"}),
                    (start, {"opacity": 0, "transform": "translate(0,0)"}, "ease-in-out"),
                    (start + 0.12, {"opacity": 1, "transform": "translate(0,0)"}, "ease-in-out"),
                    (start + 0.6, {"opacity": 1, "transform": span}, "ease-out"),
                    (start + 0.75, {"opacity": 0, "transform": span}),
                    (CYCLE, {"opacity": 0, "transform": "translate(0,0)"}),
                ],
                base={"opacity": 0},
            )
            lock.append(s.circle(x1 + 3, lock_y, 3, color, cls=cross))
        ring = s.track(
            [
                (0, {"opacity": 0, "transform": "scale(1)"}),
                (t0 + 1.05, {"opacity": 0, "transform": "scale(1)"}, "ease-out"),
                (t0 + 1.25, {"opacity": 0.9, "transform": "scale(1.06)"}, "ease-out"),
                (t0 + 1.8, {"opacity": 0, "transform": "scale(1.3)"}),
                (CYCLE, {"opacity": 0, "transform": "scale(1)"}),
            ],
            base={"opacity": 0},
            origin="center",
        )
        lock.append(s.circle(lock_x, lock_y, 22, None, c.accent, 1.5, cls=ring))
    s.add(*lock)

    # --- facts ------------------------------------------------------------------------------
    facts = [getattr(t, f"f{i + 1}") for i in range(4)]
    fy = row1_end + GAP
    if m:
        size, lh, text_w = 12.5, 18, w - 46 - inner
        for i, fact in enumerate(facts):
            lines = s.wrap(fact, size, text_w, 500)
            fh = max(48, len(lines) * lh + 26)
            s.add(s.comp(0, fy, w, fh))
            parts = [s.icon(FACT_ICONS[i], inner + 2, fy + fh / 2 - 9, 18, c.accent_ink)]
            first = fy + (fh - len(lines) * lh) / 2 + 13
            parts += [s.text(46, first + k * lh, line, size, 500) for k, line in enumerate(lines)]
            s.add(s.g(*parts, cls=s.show(0.3 + i * 0.15, dy=6, dur=0.5)))
            fy += fh + GAP
        s.h = fy - GAP + PAD
    else:
        size, lh = 13, 19
        fw = (w - 3 * GAP) / 4
        wrapped = [s.wrap(fact, size, fw - inner * 2 - 2, 500) for fact in facts]
        fh = max(112, 58 + (max(len(lines) for lines in wrapped) - 1) * lh + 20)
        for i, lines in enumerate(wrapped):
            x = i * (fw + GAP)
            s.add(s.comp(x, fy, fw, fh))
            parts = [s.icon(FACT_ICONS[i], x + inner + 1, fy + 17, 20, c.accent_ink)]
            parts += [s.text(x + inner + 2, fy + 58 + k * lh, line, size, 500) for k, line in enumerate(lines)]
            s.add(s.g(*parts, cls=s.show(0.3 + i * 0.15, dy=6, dur=0.5)))
        s.h = fy + fh + PAD
    return s


SCENES = {"privacy": build}
