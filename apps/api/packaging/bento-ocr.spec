# Standalone downloadable OCR addon (`bento-ocr`, PyInstaller onedir).
# Built by `scripts/build-ocr-addon.sh` with `--extra ocr --extra desktop` so the base app stays slim.
import sys
from pathlib import Path

from PyInstaller.utils.hooks import collect_data_files

api_root = Path(SPEC).resolve().parent.parent
source_root = api_root / "src"

datas = collect_data_files("rapidocr")
hiddenimports = [
    "rapidocr.inference_engine.onnxruntime.main",
    "rapidocr.inference_engine.onnxruntime.provider_config",
]
# Never strip: numpy's bundled OpenBLAS (libscipy_openblas*.so) breaks with "ELF load command address/offset
# not page-aligned" when stripped, which made every OCR job fail in 0.1.0.
_strip = False

analysis = Analysis(
    [str(source_root / "bento" / "interfaces" / "ocr_helper" / "__main__.py")],
    pathex=[str(source_root)],
    binaries=[],
    datas=datas,
    hiddenimports=hiddenimports,
    hookspath=[],
    runtime_hooks=[],
    excludes=["pytest", "tkinter", "_tkinter", "unittest", "pydoc", "doctest", "fastapi", "uvicorn", "sqlalchemy", "telethon"],
    noarchive=False,
)
pyz = PYZ(analysis.pure)
executable = EXE(
    pyz,
    analysis.scripts,
    [],
    exclude_binaries=True,
    name="bento-ocr",
    debug=False,
    bootloader_ignore_signals=False,
    strip=_strip,
    upx=False,
    console=True,
)
bundle = COLLECT(
    executable,
    analysis.binaries,
    analysis.datas,
    strip=_strip,
    upx=False,
    name="bento-ocr",
)
