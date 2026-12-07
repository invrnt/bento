#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.12"
# dependencies = ["fonttools>=4.50", "brotli>=1.1"]
# ///
"""Build the README: its SVG scenes and the two Markdown files that arrange them.

    uv run scripts/readme/build.py                 # everything
    uv run scripts/readme/build.py --only hero     # one scene module, no Markdown
    uv run scripts/readme/build.py --png /tmp/out  # also rasterize stills with rsvg-convert (previews)
    uv run scripts/readme/build.py --check         # fail if the committed output is stale

Output is deterministic. Design, contracts and GitHub constraints: docs/design/readme.md.
"""

from __future__ import annotations

import argparse
import importlib
import shutil
import subprocess
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from kit import FAMILY, FONT_FILES, ROOT, Ctx  # noqa: E402
from page import render_readme  # noqa: E402

ASSETS = ROOT / "docs/assets/readme"
LANGS = ("en", "es")
README = {"en": ROOT / "README.md", "es": ROOT / "README.es.md"}

# Scene modules in scripts/readme/scenes. Each exports THEMED (bool) and SCENES: {name: build(ctx) -> Scene}.
MODULES = ("hero", "controls", "install", "panels_desktop", "panels_more", "how", "privacy", "features", "agents",
           "limits", "contribute")  # fmt: skip


def variants(themed: bool):
    themes = ("light", "dark") if themed else ("neutral",)
    for lang in LANGS:
        for theme in themes:
            for mobile in (False, True):
                yield Ctx(lang=lang, theme=theme, mobile=mobile)


def file_name(name: str, ctx: Ctx) -> str:
    theme = "" if ctx.theme == "neutral" else f"-{ctx.theme}"
    return f"{name}-{ctx.lang}{theme}{'-m' if ctx.mobile else ''}.svg"


def validate(name: str, svg: str) -> None:
    """Scenes must be well-formed and closed to the outside world, or GitHub will not animate or show them."""
    root = ET.fromstring(svg)  # noqa: S314 - our own output
    lowered = svg.lower()
    for banned in ("<script", "<foreignobject", "<image", "href=", "@import", "url(http"):
        if banned in lowered:
            raise SystemExit(f"{name}: scenes cannot contain {banned!r}")
    if not root.get("viewBox"):
        raise SystemExit(f"{name}: missing viewBox")


def build_scenes(only: set[str] | None) -> dict[str, str]:
    outputs: dict[str, str] = {}
    for module_name in MODULES:
        if only and module_name not in only:
            continue
        module = importlib.import_module(f"scenes.{module_name}")
        for name, builder in module.SCENES.items():
            for ctx in variants(module.THEMED):
                svg = builder(ctx).render()
                target = file_name(name, ctx)
                validate(target, svg)
                outputs[target] = svg
    return outputs


def rasterize(outputs: dict[str, str], directory: Path) -> None:
    """Static previews with librsvg: motion off, so every scene shows its resting state."""
    from fontTools.ttLib import TTFont

    rsvg = shutil.which("rsvg-convert")
    if not rsvg:
        raise SystemExit("--png needs rsvg-convert (librsvg)")
    fonts = directory / ".fonts"
    fonts.mkdir(parents=True, exist_ok=True)
    for key, family in (
        ("ui", FAMILY["ui"]),
        ("mono", FAMILY["mono"]),
        ("gh", FAMILY["gh"]),
        ("gh-bold", FAMILY["gh"]),
    ):
        face = TTFont(FONT_FILES[key])
        face.flavor = None
        for record in face["name"].names:
            if record.nameID in (1, 16):
                record.string = family
            elif record.nameID in (4, 6):
                record.string = f"{family}-{key}"
        face.save(fonts / f"{key}.ttf")
    conf = directory / ".fonts.conf"
    conf.write_text(
        f'<?xml version="1.0"?><!DOCTYPE fontconfig SYSTEM "fonts.dtd"><fontconfig><dir>{fonts}</dir>'
        f"<dir>/usr/share/fonts</dir><cachedir>{directory / '.fontcache'}</cachedir></fontconfig>"
    )
    for name, svg in outputs.items():
        source = directory / name
        source.write_text(svg)
        subprocess.run(
            [rsvg, "-z", "2", "-o", str(source.with_suffix(".png")), str(source)],
            check=True,
            env={"FONTCONFIG_FILE": str(conf), "PATH": "/usr/bin:/bin"},
        )
        source.unlink()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--only", nargs="*", help="scene modules to build (skips the Markdown)")
    parser.add_argument("--png", type=Path, help="also write PNG previews of the resting state to this directory")
    parser.add_argument("--no-write", action="store_true", help="with --png: do not touch docs/assets/readme")
    parser.add_argument("--check", action="store_true", help="exit 1 if committed files differ from a fresh build")
    args = parser.parse_args()

    only = set(args.only) if args.only else None
    outputs = build_scenes(only)
    files: dict[Path, str] = {ASSETS / name: svg for name, svg in outputs.items()}
    if not only:
        for lang in LANGS:
            files[README[lang]] = render_readme(lang)

    if args.check:
        stale = [
            str(path.relative_to(ROOT)) for path, text in files.items() if not path.exists() or path.read_text() != text
        ]
        extra = [str(p.relative_to(ROOT)) for p in sorted(ASSETS.glob("*.svg")) if not only and p not in files]
        if stale or extra:
            sys.stderr.write("README is stale; run `uv run scripts/readme/build.py`.\n")
            sys.stderr.write("".join(f"  {name}\n" for name in stale + extra))
            raise SystemExit(1)
        return

    if args.png:
        args.png.mkdir(parents=True, exist_ok=True)
        rasterize(outputs, args.png)
    if not args.no_write:
        ASSETS.mkdir(parents=True, exist_ok=True)
        if not only:
            for old in ASSETS.glob("*.svg"):
                if old not in files:
                    old.unlink()
        for path, text in files.items():
            path.write_text(text)
    total = sum(len(svg) for svg in outputs.values())
    sys.stdout.write(f"{len(outputs)} scenes, {total / 1024:.0f} KB\n")


if __name__ == "__main__":
    main()
