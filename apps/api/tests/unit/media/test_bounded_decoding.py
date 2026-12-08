"""Hostile media gets bounded resources; normal media renders exactly as before."""

from __future__ import annotations

import subprocess
import sys
import time
from pathlib import Path
from typing import Any

import pytest
from PIL import Image, JpegImagePlugin

from bento.adapters.media import generator
from bento.adapters.media.generator import (
    PREVIEW_IMAGE_MAX_SIDE,
    LocalMediaGenerator,
    _run_tool,
    _video_duration_seconds,
    pdf_render_scale,
)
from bento.domain.storage import BlobKind


class _Asset:
    id = "asset_bounded"

    class metadata:  # noqa: N801 - attribute-shaped stand-in for AssetMetadata
        mime_type = "application/pdf"


def test_pdf_render_scale_keeps_normal_pages_at_2x_and_bounds_huge_ones() -> None:
    assert pdf_render_scale((612, 792)) == 2.0  # US Letter renders exactly as before
    assert pdf_render_scale((595, 842)) == 1600 / 842  # A4 at 2x would be 1684 px, downscaled to 1600 anyway
    assert pdf_render_scale((14400, 14400)) * 14400 == pytest.approx(PREVIEW_IMAGE_MAX_SIDE)
    assert pdf_render_scale((0, 0)) == 2.0


def test_huge_pdf_page_renders_at_the_preview_size(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    pdfium = pytest.importorskip("pypdfium2")
    source = tmp_path / "poster.pdf"
    document = pdfium.PdfDocument.new()
    document.new_page(14400, 14400)  # 200 x 200 inches: 28800 px square (~3 GB) at the old fixed 2x
    document.save(str(source))
    document.close()
    scales: list[float] = []
    original_render = pdfium.PdfPage.render

    def recording_render(self: Any, *args: Any, **kwargs: Any) -> Any:
        scales.append(kwargs["scale"])
        return original_render(self, *args, **kwargs)

    monkeypatch.setattr(pdfium.PdfPage, "render", recording_render)

    outputs = LocalMediaGenerator(tmp_path / "cache")._generate_pdf(_Asset(), source)  # type: ignore[arg-type]

    assert scales[0] * 14400 <= PREVIEW_IMAGE_MAX_SIDE + 1
    assert [(item.kind, item.width, item.height) for item in outputs] == [
        (BlobKind.THUMBNAIL, 256, 256),
        (BlobKind.PREVIEW, 1600, 1600),
    ]


def test_jpeg_is_draft_decoded_with_orientation_and_output_size_unchanged(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    source = tmp_path / "photo.jpg"
    exif = Image.Exif()
    exif[0x0112] = 6  # rotate 90 degrees on display
    Image.new("RGB", (3400, 3300), (90, 140, 30)).save(source, format="JPEG", exif=exif.tobytes())
    decoded_sizes: list[tuple[int, int]] = []
    original_draft = JpegImagePlugin.JpegImageFile.draft

    def recording_draft(self: Any, mode: Any, size: Any) -> Any:
        result = original_draft(self, mode, size)
        decoded_sizes.append(self.size)
        return result

    monkeypatch.setattr(JpegImagePlugin.JpegImageFile, "draft", recording_draft)
    monkeypatch.setattr(generator, "JPEG_DRAFT_REDUCING_GAP", 1)  # small fixture, same code path as a 100 MP photo

    outputs = LocalMediaGenerator(tmp_path / "cache")._generate_image(_Asset(), source)  # type: ignore[arg-type]

    assert decoded_sizes[0] == (1700, 1650)  # decoded at 1/2 scale, still >= the preview side
    assert [(item.kind, item.width, item.height) for item in outputs] == [
        (BlobKind.THUMBNAIL, 248, 256),
        (BlobKind.PREVIEW, 1553, 1600),
    ]


def test_media_tool_timeout_kills_the_child_and_fails_the_job(tmp_path: Path) -> None:
    started = time.monotonic()
    with pytest.raises(RuntimeError, match="ffmpeg timed out"):
        _run_tool("ffmpeg", [sys.executable, "-c", "import time; time.sleep(30)"], tmp_path, timeout_s=0.5)
    assert time.monotonic() - started < 20


def test_ffprobe_timeout_fails_instead_of_hanging(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    def hanging_run(command: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        assert kwargs["timeout"] == generator.MEDIA_TOOL_TIMEOUT_S
        raise subprocess.TimeoutExpired(command, kwargs["timeout"])  # type: ignore[arg-type]

    monkeypatch.setattr(generator.subprocess, "run", hanging_run)

    with pytest.raises(RuntimeError, match="ffprobe timed out"):
        _video_duration_seconds("/usr/bin/ffprobe", tmp_path / "clip.mp4", tmp_path)


def test_ffmpeg_never_reads_stdin(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    commands: list[list[str]] = []

    def fake_run(command: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        commands.append(command)
        if Path(command[0]).name == "ffmpeg":
            Image.new("RGB", (64, 36)).save(command[-1], format="JPEG")
            return subprocess.CompletedProcess(command, 0, stdout="", stderr="")
        return subprocess.CompletedProcess(command, 0, stdout='{"format":{"duration":"4.0"}}', stderr="")

    monkeypatch.setattr(generator, "resolve_executable", lambda name: f"/usr/bin/{name}")
    monkeypatch.setattr(generator.subprocess, "run", fake_run)

    outputs = LocalMediaGenerator(tmp_path / "cache")._generate_video(_Asset(), tmp_path / "clip.mp4")  # type: ignore[arg-type]

    ffmpeg_command = next(command for command in commands if Path(command[0]).name == "ffmpeg")
    assert ffmpeg_command[1] == "-nostdin"
    assert len(outputs) == 2
