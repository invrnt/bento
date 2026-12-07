"""Drawing and motion kit for the README scenes.

A scene is one self-contained SVG that GitHub shows as an image: no scripts, no external
resources, fonts embedded as subsets, motion in CSS only. Everything is drawn in CSS pixels
at the size GitHub renders it (838 px wide on desktop, 324 px on a phone), so a 14 px label
here is a 14 px label on the page. Contracts and constraints: docs/design/readme.md.
"""

from __future__ import annotations

import json
from base64 import b64encode
from dataclasses import dataclass
from functools import cache
from html import escape
from io import BytesIO
from math import cos, radians, sin
from pathlib import Path
from types import SimpleNamespace

from fontTools.subset import Options, Subsetter
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
SITE_FONTS = ROOT / "apps/site/src/assets/fonts"

DESKTOP_W = 838  # README column on github.com at >= 1280 px
MOBILE_W = 324  # README column on a 390 px phone
GAP = 8  # ma: the space between compartments
PAD = GAP / 2  # every scene keeps half a gap above and below, so stacked scenes sit one gap apart
EASE = "cubic-bezier(.2,.7,.2,1)"

# Brand tokens, copied from apps/web/src/styles/tokens.css as oklch (light, dark).
TOKENS: dict[str, tuple[tuple[float, ...], tuple[float, ...]]] = {
    "tray": ((0.962, 0.006, 80), (0.165, 0.014, 268)),
    "surface": ((0.993, 0.002, 80), (0.2, 0.015, 268)),
    "raised": ((1, 0, 0), (0.235, 0.016, 268)),
    "subtle": ((0.972, 0.005, 80), (0.225, 0.015, 268)),
    "sunken": ((0.945, 0.007, 80), (0.175, 0.014, 268)),
    "line": ((0.905, 0.007, 80), (0.285, 0.016, 268)),
    "line_strong": ((0.86, 0.009, 80), (0.35, 0.018, 268)),
    "ink": ((0.235, 0.012, 70), (0.955, 0.005, 268)),
    "muted": ((0.49, 0.013, 70), (0.735, 0.014, 268)),
    "faint": ((0.58, 0.012, 70), (0.6, 0.015, 268)),
    "ink_inverse": ((0.98, 0.003, 80), (0.18, 0.015, 268)),
    "accent": ((0.515, 0.2, 268), (0.555, 0.19, 268)),
    "accent_soft": ((0.95, 0.028, 268), (0.3, 0.07, 268)),
    "accent_ink": ((0.47, 0.19, 268), (0.8, 0.11, 268)),
    "shu": ((0.635, 0.2, 38), (0.7, 0.18, 40)),
    "shu_soft": ((0.955, 0.03, 45), (0.3, 0.07, 38)),
    "shu_ink": ((0.54, 0.18, 36), (0.78, 0.13, 42)),
    "success": ((0.56, 0.13, 152), (0.74, 0.15, 152)),
    "success_soft": ((0.955, 0.035, 152), (0.29, 0.05, 152)),
    "success_ink": ((0.48, 0.115, 152), (0.8, 0.13, 152)),
    "warning": ((0.72, 0.15, 72), (0.82, 0.14, 80)),
    "warning_soft": ((0.962, 0.045, 85), (0.31, 0.055, 75)),
    "warning_ink": ((0.5, 0.11, 62), (0.85, 0.12, 82)),
    "danger": ((0.565, 0.2, 25), (0.585, 0.19, 25)),
    "danger_soft": ((0.958, 0.025, 20), (0.3, 0.07, 22)),
    "danger_ink": ((0.5, 0.19, 25), (0.78, 0.13, 22)),
    "folder": ((0.72, 0.15, 75), (0.8, 0.14, 80)),
    "folder_soft": ((0.955, 0.05, 85), (0.3, 0.06, 78)),
    "pdf": ((0.565, 0.2, 25), (0.74, 0.15, 22)),
    "pdf_soft": ((0.958, 0.025, 20), (0.3, 0.07, 22)),
    "doc": ((0.515, 0.2, 268), (0.75, 0.13, 268)),
    "doc_soft": ((0.95, 0.028, 268), (0.3, 0.07, 268)),
    "sheet": ((0.56, 0.13, 152), (0.74, 0.15, 152)),
    "sheet_soft": ((0.955, 0.035, 152), (0.29, 0.05, 152)),
    "slides": ((0.635, 0.2, 38), (0.74, 0.16, 42)),
    "slides_soft": ((0.955, 0.03, 45), (0.3, 0.07, 38)),
    "image": ((0.55, 0.17, 330), (0.75, 0.13, 330)),
    "image_soft": ((0.955, 0.03, 330), (0.3, 0.06, 330)),
    "video": ((0.58, 0.13, 225), (0.76, 0.11, 225)),
    "video_soft": ((0.955, 0.03, 225), (0.3, 0.05, 225)),
    "audio": ((0.6, 0.17, 0), (0.76, 0.13, 0)),
    "audio_soft": ((0.96, 0.025, 0), (0.3, 0.06, 0)),
    "archive": ((0.55, 0.07, 60), (0.74, 0.06, 65)),
    "archive_soft": ((0.95, 0.02, 70), (0.29, 0.025, 65)),
}

# GitHub's own interface colors, measured on the live repository page.
NATIVE = {
    "light": {"page": "#ffffff", "gh_fg": "#1f2328", "gh_muted": "#59636e", "gh_border": "#d1d9e0",
              "gh_code": "#f6f8fa", "gh_link": "#0969da"},
    "dark": {"page": "#0d1117", "gh_fg": "#f0f6fc", "gh_muted": "#9198a1", "gh_border": "#3d444d",
             "gh_code": "#151b23", "gh_link": "#4493f8"},
}  # fmt: skip


def oklch(lightness: float, chroma: float, hue: float) -> str:
    """Convert an oklch color to an sRGB hex string (clipped to gamut)."""
    a, b = chroma * cos(radians(hue)), chroma * sin(radians(hue))
    l_ = (lightness + 0.3963377774 * a + 0.2158037573 * b) ** 3
    m_ = (lightness - 0.1055613458 * a - 0.0638541728 * b) ** 3
    s_ = (lightness - 0.0894841775 * a - 1.2914855480 * b) ** 3
    linear = (
        4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_,
        -1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_,
        -0.0041960863 * l_ - 0.7034186147 * m_ + 1.7076147010 * s_,
    )
    channels = []
    for raw in linear:
        clipped = min(1.0, max(0.0, raw))
        encoded = 12.92 * clipped if clipped <= 0.0031308 else 1.055 * clipped ** (1 / 2.4) - 0.055
        channels.append(round(min(1.0, max(0.0, encoded)) * 255))
    return "#{:02x}{:02x}{:02x}".format(*channels)


@cache
def palette(theme: str) -> SimpleNamespace:
    """Colors for a theme. `neutral` is the dark lacquer used by controls that cannot follow GitHub's theme."""
    index = 0 if theme == "light" else 1
    colors = {name: oklch(*pair[index]) for name, pair in TOKENS.items()}
    colors.update(NATIVE["light" if theme == "light" else "dark"])
    # On GitHub's canvas the compartment is the tray by day and the surface by night.
    colors["comp"] = colors["tray"] if theme == "light" else colors["surface"]
    colors["card"] = colors["raised"]
    colors["well"] = colors["sunken"] if theme == "light" else oklch(0.155, 0.014, 268)
    colors["white"] = "#ffffff"
    # Terminals stay dark in both themes: sumi ink by day, the deepest indigo by night.
    colors["term"] = oklch(0.235, 0.012, 70) if theme == "light" else oklch(0.155, 0.014, 268)
    colors["term_line"] = oklch(0.33, 0.012, 70) if theme == "light" else oklch(0.285, 0.016, 268)
    colors["term_fg"] = oklch(0.955, 0.005, 268)
    colors["term_muted"] = oklch(0.72, 0.012, 80) if theme == "light" else oklch(0.66, 0.014, 268)
    colors["term_accent"] = oklch(0.8, 0.11, 268)
    colors["term_ok"] = oklch(0.78, 0.14, 152)
    colors["term_warn"] = oklch(0.84, 0.13, 80)
    # Lacquer: theme-neutral controls (drawer fronts, keys) that must read on white and on #0d1117.
    colors["lacquer"] = oklch(0.225, 0.016, 268)
    colors["lacquer_hi"] = oklch(0.28, 0.018, 268)
    colors["lacquer_line"] = oklch(0.38, 0.02, 268)
    colors["lacquer_fg"] = oklch(0.965, 0.004, 268)
    colors["lacquer_muted"] = oklch(0.76, 0.014, 268)
    colors["key"] = oklch(0.515, 0.2, 268)
    colors["key_fg"] = "#ffffff"
    return SimpleNamespace(**colors)


@dataclass(frozen=True)
class Ctx:
    """One output variant of a scene."""

    lang: str  # "en" | "es"
    theme: str  # "light" | "dark" | "neutral"
    mobile: bool

    @property
    def w(self) -> int:
        return MOBILE_W if self.mobile else DESKTOP_W

    @property
    def c(self) -> SimpleNamespace:
        return palette(self.theme)

    def pick(self, table: dict[str, dict[str, str]]) -> SimpleNamespace:
        """Strings for this language: `t = ctx.pick({"en": {...}, "es": {...}})`."""
        return SimpleNamespace(**table[self.lang])

    def by(self, desktop, mobile):
        """Choose a value by layout."""
        return mobile if self.mobile else desktop


# --- Fonts ---------------------------------------------------------------------------------

FONT_FILES = {
    "ui": SITE_FONTS / "geist-latin-wght-normal.woff2",
    "mono": SITE_FONTS / "geist-mono-latin-wght-normal.woff2",
    "gh": HERE / "fonts/mona-sans-regular.woff2",
    "gh-bold": HERE / "fonts/mona-sans-semibold.woff2",
}
FAMILY = {"ui": "BentoGeist", "mono": "BentoGeistMono", "gh": "BentoMona"}
FALLBACK = {
    "ui": "system-ui,-apple-system,'Segoe UI',Helvetica,Arial,sans-serif",
    "mono": "ui-monospace,SFMono-Regular,Menlo,Consolas,monospace",
    "gh": "-apple-system,BlinkMacSystemFont,'Segoe UI','Noto Sans',Helvetica,Arial,sans-serif",
}
MONA_WIDTHS = json.loads((HERE / "fonts/mona-sans-widths.json").read_text())


@cache
def _advances(font: str, weight: int) -> dict[str, float]:
    face = instantiateVariableFont(TTFont(FONT_FILES[font]), {"wght": weight})
    upm, hmtx, cmap = face["head"].unitsPerEm, face["hmtx"], face.getBestCmap()
    return {chr(code): hmtx[glyph][0] / upm for code, glyph in cmap.items()}


def _weight_bucket(weight: int) -> int:
    return 400 if weight < 450 else 500 if weight < 550 else 600


def measure(value: str, size: float, weight: int = 400, font: str = "ui", spacing: float = 0) -> float:
    """Advance width of `value` in px. `spacing` is letter-spacing in em."""
    if font == "gh":
        table = MONA_WIDTHS["semibold" if weight >= 600 else "regular"]
    else:
        table = _advances(font, _weight_bucket(weight))
    return sum(table.get(ch, 0.6) for ch in value) * size + spacing * size * len(value)


def has_glyph(ch: str, font: str = "ui") -> bool:
    table = MONA_WIDTHS["regular"] if font == "gh" else _advances(font, 400)
    return ch in table


@cache
def _subset(file: Path, chars: str) -> str:
    face = TTFont(file, recalcTimestamp=False)  # keeps rebuilds byte-identical
    options = Options()
    options.flavor = "woff2"
    options.layout_features = ["kern", "liga", "calt"]
    options.name_IDs = [1, 2]
    options.notdef_outline = True
    subsetter = Subsetter(options)
    subsetter.populate(text=chars)
    subsetter.subset(face)
    face.flavor = "woff2"
    buffer = BytesIO()
    face.save(buffer)
    return b64encode(buffer.getvalue()).decode()


def _font_face(family: str, file: Path, chars: set[str], weight: str) -> str:
    data = _subset(file, "".join(sorted(chars)))
    return (
        f"@font-face{{font-family:{family};src:url(data:font/woff2;base64,{data}) format('woff2');"
        f"font-weight:{weight}}}"
    )


# --- Scene ---------------------------------------------------------------------------------

ICONS = json.loads((HERE / "icons.json").read_text())


def n(value: float) -> str:
    """Compact number for SVG attributes."""
    text = f"{value:.2f}".rstrip("0").rstrip(".")
    return "0" if text in ("-0", "") else text


def auto_tracking(size: float, font: str) -> float:
    if font != "ui":
        return 0
    return -0.022 if size >= 22 else -0.012 if size >= 16 else 0


class Scene:
    """Accumulates an SVG: body, defs, CSS and the glyphs each font must carry."""

    def __init__(self, ctx: Ctx, h: float, *, title: str, desc: str = "", cycle: float = 16.0, w: float | None = None):
        self.ctx = ctx
        self.c = ctx.c
        self.w = w or ctx.w
        self.h = h
        self.title = title
        self.desc = desc
        self.cycle = cycle
        self._body: list[str] = []
        self._defs: list[str] = []
        self._css: list[str] = []
        self._chars: dict[str, set[str]] = {"ui": set(), "mono": set(), "gh": set(), "gh-bold": set()}
        self._count = 0

    # -- plumbing

    def add(self, *parts: str) -> None:
        self._body.extend(parts)

    def uid(self, prefix: str = "k") -> str:
        self._count += 1
        return f"{prefix}{self._count}"

    def css(self, rule: str) -> None:
        self._css.append(rule)

    def defs(self, markup: str) -> None:
        self._defs.append(markup)

    # -- shapes

    def rect(self, x, y, w, h, r=0, fill=None, stroke=None, sw=1, cls="", extra="") -> str:
        attrs = f'x="{n(x)}" y="{n(y)}" width="{n(w)}" height="{n(h)}"'
        if r:
            attrs += f' rx="{n(r)}"'
        attrs += f' fill="{fill or "none"}"'
        if stroke:
            attrs += f' stroke="{stroke}" stroke-width="{n(sw)}"'
        if cls:
            attrs += f' class="{cls}"'
        return f"<rect {attrs} {extra}/>" if extra else f"<rect {attrs}/>"

    def comp(self, x, y, w, h, r=18, fill=None, stroke=None, cls="") -> str:
        """A compartment of the tray: the README's basic container. Never nest one inside another."""
        c = self.c
        return self.rect(x + 0.5, y + 0.5, w - 1, h - 1, r, fill or c.comp, stroke or c.line, 1, cls)

    def card(self, x, y, w, h, r=12, fill=None, stroke=None, cls="") -> str:
        """A raised surface inside a compartment (a window, a row, a field)."""
        c = self.c
        return self.rect(x + 0.5, y + 0.5, w - 1, h - 1, r, fill or c.card, stroke or c.line, 1, cls)

    def circle(self, cx, cy, r, fill=None, stroke=None, sw=1, cls="", extra="") -> str:
        attrs = f'cx="{n(cx)}" cy="{n(cy)}" r="{n(r)}" fill="{fill or "none"}"'
        if stroke:
            attrs += f' stroke="{stroke}" stroke-width="{n(sw)}"'
        if cls:
            attrs += f' class="{cls}"'
        return f"<circle {attrs} {extra}/>" if extra else f"<circle {attrs}/>"

    def line(self, x1, y1, x2, y2, stroke=None, sw=1, cls="", extra="") -> str:
        attrs = (
            f'd="M{n(x1)} {n(y1)}L{n(x2)} {n(y2)}" fill="none" stroke="{stroke or self.c.line}" stroke-width="{n(sw)}"'
        )
        if cls:
            attrs += f' class="{cls}"'
        return f'<path {attrs} stroke-linecap="round" {extra}/>'

    def path(self, d, fill=None, stroke=None, sw=1, cls="", extra="") -> str:
        attrs = f'd="{d}" fill="{fill or "none"}"'
        if stroke:
            attrs += f' stroke="{stroke}" stroke-width="{n(sw)}" stroke-linecap="round" stroke-linejoin="round"'
        if cls:
            attrs += f' class="{cls}"'
        return f"<path {attrs} {extra}/>" if extra else f"<path {attrs}/>"

    def g(self, *content: str, cls="", transform="", extra="") -> str:
        """Group. Animate groups (via `cls`), never elements that carry a `transform` attribute."""
        attrs = ""
        if cls:
            attrs += f' class="{cls}"'
        if transform:
            attrs += f' transform="{transform}"'
        if extra:
            attrs += f" {extra}"
        return f"<g{attrs}>{''.join(content)}</g>"

    def at(self, x, y, *content: str, cls="") -> str:
        """Group translated to (x, y), for content drawn around its own origin."""
        return self.g(*content, cls=cls, transform=f"translate({n(x)} {n(y)})")

    def clip(self, x, y, w, h, r=0) -> str:
        """Define a rounded clip; use as `extra='clip-path="url(#id)"'` on a group."""
        ident = self.uid("c")
        self.defs(f'<clipPath id="{ident}">{self.rect(x, y, w, h, r, "#000")}</clipPath>')
        return ident

    def gradient(self, start: str, end: str, angle: float = 90) -> str:
        """Linear gradient paint; returns `url(#id)`. 90 = top to bottom, 0 = left to right."""
        ident = self.uid("g")
        dx, dy = cos(radians(angle)), sin(radians(angle))
        self.defs(
            f'<linearGradient id="{ident}" x1="{n(0.5 - dx / 2)}" y1="{n(0.5 - dy / 2)}" x2="{n(0.5 + dx / 2)}" '
            f'y2="{n(0.5 + dy / 2)}"><stop stop-color="{start}"/><stop offset="1" stop-color="{end}"/></linearGradient>'
        )
        return f"url(#{ident})"

    # -- text

    def width(
        self, value: str, size: float, weight: int = 400, font: str = "ui", spacing: float | None = None
    ) -> float:
        tracking = auto_tracking(size, font) if spacing is None else spacing
        return measure(value, size, weight, font, tracking)

    def text(self, x, y, value, size=14, weight=400, fill=None, anchor="start", font="ui", spacing=None, cls="",
             extra="") -> str:  # fmt: skip
        """One line of text; `y` is the baseline. Fonts: "ui" (Geist), "mono" (Geist Mono), "gh" (GitHub's own).

        `spacing` is letter-spacing in em; by default titles tighten like the brand book says.
        Characters outside the embedded fonts (arrows, check marks, box drawing) must be drawn as icons.
        """
        value = str(value)
        bucket = "gh-bold" if font == "gh" and weight >= 600 else font
        self._chars[bucket].update(value)
        tracking = auto_tracking(size, font) if spacing is None else spacing
        attrs = f'x="{n(x)}" y="{n(y)}" font-size="{n(size)}" fill="{fill or self.c.ink}"'
        if weight != 400:
            attrs += f' font-weight="{weight}"'
        if anchor != "start":
            attrs += f' text-anchor="{anchor}"'
        if tracking:
            attrs += f' letter-spacing="{n(tracking * size)}"'
        classes = " ".join(part for part in ({"mono": "m", "gh": "n"}.get(font, ""), cls) if part)
        if classes:
            attrs += f' class="{classes}"'
        if extra:
            attrs += f" {extra}"
        return f"<text {attrs}>{escape(value)}</text>"

    def wrap(self, value: str, size: float, max_w: float, weight: int = 400, font: str = "ui") -> list[str]:
        """Break `value` into lines no wider than `max_w`. A newline forces a break."""
        lines: list[str] = []
        for paragraph in value.split("\n"):
            current = ""
            for word in paragraph.split():
                candidate = f"{current} {word}".strip()
                if current and self.width(candidate, size, weight, font) > max_w:
                    lines.append(current)
                    current = word
                else:
                    current = candidate
            lines.append(current)
        return lines

    def para(self, x, y, value, size=14, max_w=300, lh=None, weight=400, fill=None, anchor="start", font="ui",
             cls="") -> tuple[str, float]:  # fmt: skip
        """Wrapped text. `y` is the first baseline. Returns (markup, y of the baseline after the last line)."""
        lh = lh or round(size * 1.5)
        lines = self.wrap(value, size, max_w, weight, font)
        markup = "".join(
            self.text(x, y + i * lh, line, size, weight, fill or self.c.muted, anchor, font, cls=cls)
            for i, line in enumerate(lines)
        )
        return markup, y + len(lines) * lh

    def fit(self, value: str, size: float, room: float, weight: int = 400, font: str = "ui") -> str:
        """Truncate with an ellipsis so `value` fits in `room` px."""
        if self.width(value, size, weight, font) <= room:
            return value
        while value and self.width(value + "…", size, weight, font) > room:
            value = value[:-1]
        return value.rstrip() + "…"

    def heading(self, eyebrow: str, title: str, y: float = PAD) -> tuple[str, float]:
        """Section header drawn straight on the page: a mono eyebrow and a title.

        Every section scene starts with one. Returns (markup, y where the first compartment starts).
        """
        c, mobile = self.c, self.ctx.mobile
        size = 22 if mobile else 27
        eyebrow_y = y + (30 if mobile else 40)
        parts = [
            self.text(2, eyebrow_y, eyebrow.upper(), 11 if mobile else 11.5, 500, c.faint, font="mono", spacing=0.08)
        ]
        line_y = eyebrow_y + (29 if mobile else 35)
        for line in self.wrap(title, size, self.w - 8, 600):
            parts.append(self.text(1, line_y, line, size, 600))
            line_y += round(size * 1.2)
        return "".join(parts), line_y - round(size * 1.2) + (18 if mobile else 22)

    # -- brand pieces

    def icon(self, name: str, x, y, size=16, color=None, sw=1.6, cls="") -> str:
        """Lucide icon with its top-left corner at (x, y). `sw` is the stroke width in px."""
        scale = size / 24
        shapes = []
        for tag, attrs in ICONS[name]:
            shapes.append(f"<{tag} " + " ".join(f'{key}="{value}"' for key, value in attrs.items()) + "/>")
        klass = f' class="{cls}"' if cls else ""
        return (
            f'<g{klass} transform="translate({n(x)} {n(y)}) scale({n(scale)})" fill="none" '
            f'stroke="{color or self.c.muted}" stroke-width="{n(sw / scale)}" stroke-linecap="round" '
            f'stroke-linejoin="round">{"".join(shapes)}</g>'
        )

    def logo(self, x, y, size=32, ume=True, box=None, cell=None) -> str:
        """The Bento mark: a lacquered box, three compartments and, at most once per scene, the ume."""
        c = self.c
        scale = size / 32
        box = box or c.ink
        cell = cell or (c.comp if self.ctx.theme != "neutral" else c.lacquer)
        dot = f'<circle cx="22.25" cy="22" r="2.75" fill="{c.shu}"/>' if ume else ""
        return (
            f'<g transform="translate({n(x)} {n(y)}) scale({n(scale)})"><rect width="32" height="32" rx="9" fill="{box}"/>'
            f'<rect x="4.5" y="5" width="10.5" height="22" rx="3.5" fill="{cell}"/>'
            f'<rect x="17" y="5" width="10.5" height="10" rx="3.5" fill="{cell}"/>'
            f'<rect x="17" y="17" width="10.5" height="10" rx="3.5" fill="{cell}"/>{dot}</g>'
        )

    def chip(self, x, y, label, size=12, fg=None, bg=None, stroke=None, h=24, pad=10, icon=None, weight=500,
             font="ui") -> tuple[str, float]:  # fmt: skip
        """A pill with its top-left corner at (x, y). Returns (markup, width)."""
        c = self.c
        fg = fg or c.muted
        text_w = self.width(label, size, weight, font)
        icon_w = size + 5 if icon else 0
        w = pad * 2 + icon_w + text_w
        parts = [self.rect(x + 0.5, y + 0.5, w - 1, h - 1, h / 2, bg or c.card, stroke)]
        if icon:
            parts.append(self.icon(icon, x + pad, y + (h - size - 1) / 2, size + 1, fg))
        parts.append(self.text(x + pad + icon_w, y + h / 2 + size * 0.36, label, size, weight, fg, font=font))
        return "".join(parts), w

    def kbd(self, x, y, label, size=11) -> tuple[str, float]:
        """A keyboard key or code token in mono. Returns (markup, width)."""
        c = self.c
        w = self.width(label, size, 500, "mono") + 12
        return (
            self.rect(x + 0.5, y + 0.5, w - 1, 19, 6, c.card, c.line)
            + self.text(x + 6, y + 14, label, size, 500, c.muted, font="mono")
        ), w

    def photo(self, x, y, w, h, seed=0, r=8) -> str:
        """A stand-in photograph: sky, sun and two hills in the brand's food colors."""
        c = self.c
        skies = [(c.video_soft, c.video), (c.folder_soft, c.slides), (c.image_soft, c.image), (c.sheet_soft, c.sheet),
                 (c.audio_soft, c.audio), (c.doc_soft, c.doc)]  # fmt: skip
        sky, tone = skies[seed % len(skies)]
        ident = self.clip(x, y, w, h, r)
        sun_x = x + w * (0.28 + 0.44 * ((seed * 37) % 10) / 10)
        sun_y = y + h * (0.3 + 0.1 * ((seed * 13) % 3))
        peak = 0.35 + 0.3 * ((seed * 53) % 10) / 10
        far = (
            f"M{n(x)} {n(y + h * 0.78)}Q{n(x + w * peak)} {n(y + h * 0.42)} {n(x + w * (peak + 0.3))} {n(y + h * 0.7)}"
            f"T{n(x + w)} {n(y + h * 0.62)}V{n(y + h)}H{n(x)}Z"
        )
        near = (
            f"M{n(x)} {n(y + h * 0.9)}Q{n(x + w * (1 - peak))} {n(y + h * 0.6)} {n(x + w)} {n(y + h * 0.86)}"
            f"V{n(y + h)}H{n(x)}Z"
        )
        return self.g(
            self.rect(x, y, w, h, 0, sky),
            self.circle(sun_x, sun_y, min(w, h) * 0.11, tone, extra='opacity=".55"'),
            self.path(far, tone, extra='opacity=".45"'),
            self.path(near, tone, extra='opacity=".8"'),
            extra=f'clip-path="url(#{ident})"',
        )

    def check(self, cx, cy, size=14, color=None, sw=1.8) -> str:
        """A check mark centered at (cx, cy); the fonts carry no such glyph."""
        k = size / 14
        d = f"M{n(cx - 4.2 * k)} {n(cy + 0.3 * k)}l{n(2.8 * k)} {n(2.9 * k)} {n(5.6 * k)}-{n(6 * k)}"
        return self.path(d, None, color or self.c.success, sw)

    def arrow(self, x1, y1, x2, y2, color=None, sw=1.6, head=5) -> str:
        """A straight arrow from (x1, y1) to (x2, y2) with an open head."""
        from math import atan2

        angle = atan2(y2 - y1, x2 - x1)
        left = (x2 - head * cos(angle - 0.6), y2 - head * sin(angle - 0.6))
        right = (x2 - head * cos(angle + 0.6), y2 - head * sin(angle + 0.6))
        d = f"M{n(x1)} {n(y1)}L{n(x2)} {n(y2)}M{n(left[0])} {n(left[1])}L{n(x2)} {n(y2)}L{n(right[0])} {n(right[1])}"
        return self.path(d, None, color or self.c.faint, sw)

    def terminal(self, x, y, w, h, title="", r=12) -> str:
        """A terminal window (dark in both themes). Content starts at (x + 16, y + 52) in c.term_* colors."""
        c = self.c
        parts = [self.rect(x + 0.5, y + 0.5, w - 1, h - 1, r, c.term, c.term_line)]
        parts.extend(self.circle(x + 18 + i * 14, y + 17, 4, c.term_line) for i in range(3))
        if title:
            parts.append(self.text(x + w / 2, y + 21, title, 11.5, 500, c.term_muted, "middle", "mono"))
        parts.append(self.line(x + 1, y + 34, x + w - 1, y + 34, c.term_line))
        return "".join(parts)

    # -- motion

    def track(self, keys, *, ease=EASE, base=None, origin=None, dur=None, delay=0.0, once=False) -> str:
        """A CSS animation on the scene's shared timeline; returns the class to put on a group.

        `keys` is a list of `(seconds, {css-property: value})` or `(seconds, {...}, easing)`; the easing applies
        from that key to the next one. Times run from 0 to `self.cycle` (or `dur` for an independent loop) and the
        animation repeats forever, so make the first and last keys match. `base` is the style when motion is
        off (reduced motion, static previews): leave it empty when the element's drawn state is its final state,
        pass `{"opacity": 0}` for elements that only exist in passing. `origin="center"` makes scale and rotate
        turn around the element's own box.
        """
        total = dur or self.cycle
        name = self.uid()
        frames = []
        for key in sorted(keys, key=lambda item: item[0]):
            at, props = key[0], key[1]
            easing = key[2] if len(key) > 2 else ease
            body = ";".join(f"{prop}:{value}" for prop, value in props.items())
            frames.append((min(100.0, max(0.0, at / total * 100)), f"{body};animation-timing-function:{easing}"))
        if frames[0][0] > 0:
            frames.insert(0, (0.0, frames[0][1]))
        if frames[-1][0] < 100:
            frames.append((100.0, frames[-1][1]))
        steps = "".join(f"{n(pct) if pct % 1 == 0 else f'{pct:.3f}'.rstrip('0')}%{{{body}}}" for pct, body in frames)
        rule = f"animation:{name} {n(total)}s linear {n(delay)}s {'1 both' if once else 'infinite both'}"
        if origin:
            rule += f";transform-box:fill-box;transform-origin:{origin}"
        if base:
            rule += ";" + ";".join(f"{prop}:{value}" for prop, value in base.items())
        self.css(f"@keyframes {name}{{{steps}}}.{name}{{{rule}}}")
        return name

    def show(self, t: float, out: float | None = None, *, dy=6.0, dx=0.0, dur=0.5, still=True) -> str:
        """Fade-and-rise in at `t`, stay, fade out at `out` (default: just before the loop restarts).

        `still=False` hides the element when motion is off, for things that only exist in passing.
        """
        out = self.cycle - 0.7 if out is None else out
        hidden = {"opacity": 0, "transform": f"translate({n(dx)}px,{n(dy)}px)"}
        shown = {"opacity": 1, "transform": "translate(0,0)"}
        gone = {"opacity": 0, "transform": "translate(0,0)"}
        keys = [
            (0, hidden),
            (t, hidden),
            (t + dur, shown),
            (out, shown, "ease-in"),
            (out + 0.4, gone),
            (self.cycle, hidden),
        ]
        return self.track(keys, base=None if still else {"opacity": 0})

    def loop(self, frames: dict[float, dict], dur: float, *, ease="ease-in-out", delay=0.0, origin=None) -> str:
        """An independent ambient loop: `frames` maps percent (0-100) to css properties."""
        keys = [(pct / 100 * dur, props) for pct, props in sorted(frames.items())]
        return self.track(keys, ease=ease, dur=dur, delay=delay, origin=origin)

    def typed(self, x, y, value, t0, *, cps=32.0, size=13, fill=None, bg=None, weight=400, out=None, caret=True,
              font="mono") -> tuple[str, float]:  # fmt: skip
        """Text typed left to right starting at `t0`, erased at `out`. Needs the solid color behind it as `bg`.

        Returns (markup, time the typing ends). When motion is off the full text shows.
        """
        c = self.c
        out = self.cycle - 0.7 if out is None else out
        width = self.width(value, size, weight, font)
        end = t0 + len(value) / cps
        steps = f"steps({max(1, len(value))},end)"
        cover = self.track(
            [
                (0, {"transform": "translate(0,0)", "opacity": 1}, "steps(1,end)"),
                (t0, {"transform": "translate(0,0)", "opacity": 1}, steps),
                (end, {"transform": f"translate({n(width)}px,0)", "opacity": 1}, "steps(1,end)"),
                (out, {"transform": "translate(0,0)", "opacity": 1}, "steps(1,end)"),
                (self.cycle, {"transform": "translate(0,0)", "opacity": 1}),
            ],
            base={"opacity": 0},
        )
        parts = [self.text(x, y, value, size, weight, fill or c.term_fg, font=font)]
        shield = self.rect(x - 1, y - size * 1.05, width + 4, size * 1.5, 0, bg or c.term)
        bar = ""
        if caret:
            blink = self.loop({0: {"opacity": 1}, 50: {"opacity": 1}, 51: {"opacity": 0}, 100: {"opacity": 0}}, 1.1)
            bar = self.rect(x + 1, y - size * 0.86, size * 0.52, size * 1.08, 1, fill or c.term_fg, cls=blink)
        # Clipped to the line, so the sliding cover never paints outside the text it hides.
        clip = self.clip(x - 1, y - size * 1.05, width + size * 0.6 + 4, size * 1.5)
        parts.append(self.g(self.g(shield, bar, cls=cover), extra=f'clip-path="url(#{clip})"'))
        return "".join(parts), end

    def draw(self, d: str, t0: float, dur: float = 0.8, *, stroke=None, sw=1.5, out=None, extra="") -> str:
        """A path that draws itself from `t0` over `dur` seconds and stays until `out`."""
        out = self.cycle - 0.7 if out is None else out
        cls = self.track(
            [
                (0, {"stroke-dashoffset": 1}),
                (t0, {"stroke-dashoffset": 1}, "ease-in-out"),
                (t0 + dur, {"stroke-dashoffset": 0}),
                (out, {"stroke-dashoffset": 0, "opacity": 1}, "ease-in"),
                (out + 0.4, {"stroke-dashoffset": 0, "opacity": 0}),
                (self.cycle, {"stroke-dashoffset": 1, "opacity": 0}),
            ]
        )
        return (
            f'<path d="{d}" pathLength="1" fill="none" stroke="{stroke or self.c.line_strong}" stroke-width="{n(sw)}" '
            f'stroke-linecap="round" stroke-linejoin="round" stroke-dasharray="1" class="{cls}" {extra}/>'
        )

    # -- output

    def render(self) -> str:
        faces = []
        if self._chars["ui"]:
            faces.append(_font_face(FAMILY["ui"], FONT_FILES["ui"], self._chars["ui"], "100 900"))
        if self._chars["mono"]:
            faces.append(_font_face(FAMILY["mono"], FONT_FILES["mono"], self._chars["mono"], "100 900"))
        if self._chars["gh"]:
            faces.append(_font_face(FAMILY["gh"], FONT_FILES["gh"], self._chars["gh"], "400"))
        if self._chars["gh-bold"]:
            faces.append(_font_face(FAMILY["gh"], FONT_FILES["gh-bold"], self._chars["gh-bold"], "600"))
        style = "".join(faces)
        style += f"svg{{font-family:{FAMILY['ui']},{FALLBACK['ui']};text-rendering:geometricPrecision}}"
        if self._chars["mono"]:
            style += f".m{{font-family:{FAMILY['mono']},{FALLBACK['mono']}}}"
        if self._chars["gh"] or self._chars["gh-bold"]:
            style += f".n{{font-family:{FAMILY['gh']},{FALLBACK['gh']}}}"
        style += "".join(self._css)
        if self._css:
            style += "@media (prefers-reduced-motion:reduce){*{animation:none!important}}"
        defs = f"<defs>{''.join(self._defs)}</defs>" if self._defs else ""
        desc = f"<desc>{escape(self.desc)}</desc>" if self.desc else ""
        return (
            f'<svg xmlns="http://www.w3.org/2000/svg" width="{n(self.w)}" height="{n(self.h)}" '
            f'viewBox="0 0 {n(self.w)} {n(self.h)}" role="img">'
            f"<title>{escape(self.title)}</title>{desc}{defs}<style>{style}</style>{''.join(self._body)}</svg>\n"
        )
