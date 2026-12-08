from __future__ import annotations

import asyncio
import json
import stat
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest
from PIL import Image
from tests.fakes.images import write_psd

from bento.adapters.ocr.image_input import HELPER_UNSUPPORTED_EXIT_CODE, ensure_ocr_image_format, load_ocr_image
from bento.adapters.ocr.rapid import RapidOCRAdapter
from bento.domain.errors import UnsupportedMediaTypeError
from bento.interfaces.ocr_helper.__main__ import main as ocr_helper_main


def _jpeg_with_orientation(path: Path, size: tuple[int, int], orientation: int) -> Path:
    exif = Image.Exif()
    exif[0x0112] = orientation
    Image.new("RGB", size, (200, 30, 30)).save(path, format="JPEG", exif=exif.tobytes())
    return path


def test_load_ocr_image_keeps_full_resolution_and_applies_exif_orientation(tmp_path: Path) -> None:
    image = load_ocr_image(_jpeg_with_orientation(tmp_path / "scan.jpg", (3000, 1000), orientation=6))

    assert image.size == (1000, 3000)  # rotated, never downscaled
    assert image.mode == "RGB"


def test_load_ocr_image_hands_rapidocr_a_mode_it_understands(tmp_path: Path) -> None:
    palette = tmp_path / "palette.png"
    Image.new("P", (6, 4), 3).save(palette)
    transparent = tmp_path / "transparent.png"
    Image.new("RGBA", (6, 4), (0, 0, 0, 0)).save(transparent)
    gray = tmp_path / "gray.png"
    Image.new("L", (6, 4), 128).save(gray)

    assert load_ocr_image(palette).mode == "RGB"
    assert load_ocr_image(transparent).mode == "RGBA"  # RapidOCR blends alpha onto a contrasting background
    assert load_ocr_image(gray).mode == "L"


def test_disallowed_formats_never_reach_their_parser(tmp_path: Path) -> None:
    psd = write_psd(tmp_path / "shared.png")  # the share sheet chooses the name and MIME type
    with Image.open(psd) as image:
        assert image.format == "PSD"

    with pytest.raises(UnsupportedMediaTypeError):
        load_ocr_image(psd)
    with pytest.raises(UnsupportedMediaTypeError):
        ensure_ocr_image_format(psd)


class _RecordingEngine:
    def __init__(self) -> None:
        self.inputs: list[Any] = []

    def __call__(self, image: Any) -> Any:
        self.inputs.append(image)

        class _Result:
            txts = ("Factura 2026",)
            scores = (0.97,)

        return _Result()


def test_rapid_adapter_passes_the_decoded_image_not_the_path(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    source = tmp_path / "receipt.png"
    Image.new("RGB", (40, 20), (255, 255, 255)).save(source)
    engine = _RecordingEngine()
    adapter = RapidOCRAdapter()
    monkeypatch.setattr(adapter, "_load_engine", lambda: engine)

    blocks = asyncio.run(adapter.extract_text("ast_1", str(source)))

    assert [block.text for block in blocks] == ["Factura 2026"]
    assert isinstance(engine.inputs[0], Image.Image)
    assert engine.inputs[0].size == (40, 20)


def test_rapid_adapter_rejects_a_disallowed_format(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    psd = write_psd(tmp_path / "shared.jpg")
    engine = _RecordingEngine()
    adapter = RapidOCRAdapter()
    monkeypatch.setattr(adapter, "_load_engine", lambda: engine)

    with pytest.raises(UnsupportedMediaTypeError):
        asyncio.run(adapter.extract_text("ast_1", str(psd)))
    assert engine.inputs == []


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX shell-script helper")
def test_rapid_adapter_checks_the_format_before_spawning_the_helper(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    marker = tmp_path / "spawned"
    helper = tmp_path / "bento-ocr"
    helper.write_text(f"#!{sys.executable}\nopen({str(marker)!r}, 'w').close()\nprint('{{}}')\n", encoding="utf-8")
    helper.chmod(helper.stat().st_mode | stat.S_IXUSR)
    adapter = RapidOCRAdapter(binary=helper)
    monkeypatch.setattr(adapter, "_load_engine", lambda: (_ for _ in ()).throw(ModuleNotFoundError("rapidocr")))

    with pytest.raises(UnsupportedMediaTypeError):
        asyncio.run(adapter.extract_text("ast_1", str(write_psd(tmp_path / "shared.png"))))
    assert not marker.exists()


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX shell-script helper")
def test_rapid_adapter_maps_the_helper_unsupported_exit_code(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    helper = tmp_path / "bento-ocr"
    helper.write_text(f"#!{sys.executable}\nraise SystemExit({HELPER_UNSUPPORTED_EXIT_CODE})\n", encoding="utf-8")
    helper.chmod(helper.stat().st_mode | stat.S_IXUSR)
    source = tmp_path / "ok.png"
    Image.new("RGB", (8, 8)).save(source)
    adapter = RapidOCRAdapter(binary=helper)
    monkeypatch.setattr(adapter, "_load_engine", lambda: (_ for _ in ()).throw(ModuleNotFoundError("rapidocr")))

    with pytest.raises(UnsupportedMediaTypeError):
        asyncio.run(adapter.extract_text("ast_1", str(source)))


def test_ocr_helper_refuses_a_disallowed_format(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    exit_code = ocr_helper_main([str(write_psd(tmp_path / "shared.png"))])

    assert exit_code == HELPER_UNSUPPORTED_EXIT_CODE
    assert json.loads(capsys.readouterr().out) == {"error": "unsupported_image", "lines": []}


def test_ocr_helper_input_decoding_imports_without_sqlalchemy() -> None:
    """The `bento-ocr` PyInstaller bundle excludes SQLAlchemy and FastAPI (`packaging/bento-ocr.spec`)."""
    code = (
        "import sys\n"
        "import bento.interfaces.ocr_helper.__main__\n"
        "import bento.adapters.ocr.image_input\n"
        "heavy = sorted(name for name in ('sqlalchemy', 'fastapi') if name in sys.modules)\n"
        "print(','.join(heavy))\n"
    )
    completed = subprocess.run(
        [sys.executable, "-c", code], capture_output=True, text=True, check=True, cwd=Path(__file__).parent
    )
    assert completed.stdout.strip() == ""
