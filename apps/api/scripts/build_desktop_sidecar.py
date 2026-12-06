from __future__ import annotations

import argparse
from pathlib import Path

import PyInstaller.__main__


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--workpath", type=Path, default=None)
    parser.add_argument("--no-clean", action="store_true")
    arguments = parser.parse_args()
    api_root = Path(__file__).resolve().parents[1]
    output = arguments.output.resolve()
    workpath = arguments.workpath.resolve() if arguments.workpath else output / ".pyinstaller-work"
    pyinstaller_args = [
        str(api_root / "packaging" / "bento-sidecar.spec"),
        "--noconfirm",
    ]
    if not arguments.no_clean:
        pyinstaller_args.append("--clean")
    pyinstaller_args.extend(["--distpath", str(output), "--workpath", str(workpath)])
    PyInstaller.__main__.run(pyinstaller_args)


if __name__ == "__main__":
    main()
