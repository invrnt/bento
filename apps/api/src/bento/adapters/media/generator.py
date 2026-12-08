from __future__ import annotations

import asyncio
import base64
import contextlib
import hashlib
import json
import subprocess
from pathlib import Path
from typing import Any

from bento.adapters.child_processes import child_environment, resolve_executable
from bento.adapters.media.image_formats import open_formats
from bento.adapters.media.thumbhash import MAX_SIDE as THUMBHASH_MAX_SIDE
from bento.adapters.media.thumbhash import rgba_to_thumbhash
from bento.domain.assets import Asset, AssetKind
from bento.domain.errors import UnsupportedMediaTypeError
from bento.domain.storage import BlobKind
from bento.ports.media import GeneratedMediaFile

MICRO_THUMB_MAX_SIDE = 256
PREVIEW_IMAGE_MAX_SIDE = 1600
PREVIEW_VIDEO_MAX_SIDE = 1024
WEBP_MICRO_QUALITY = 65
WEBP_PREVIEW_QUALITY = 78
WEBP_VIDEO_PREVIEW_QUALITY = 75
JPEG_MICRO_QUALITY = 72
JPEG_PREVIEW_QUALITY = 80
# Pre-optimization PDF render scale (pdfium points to pixels); pages are scaled down so the longest side fits
# PREVIEW_IMAGE_MAX_SIDE, so a 200-inch page no longer renders a multi-gigabyte bitmap.
PDF_MAX_RENDER_SCALE = 2.0
# JPEG DCT-domain decode keeps at least this multiple of the largest output side, like `Image.thumbnail`'s default
# `reducing_gap`, so thumbnails and previews look the same while a 100-megapixel JPEG decodes at up to 1/8 scale.
JPEG_DRAFT_REDUCING_GAP = 2
# ffmpeg/ffprobe wall-clock limit: a hostile or truncated stream must not pin the worker forever.
MEDIA_TOOL_TIMEOUT_S = 300.0


def _webp_supported() -> bool:
    try:
        from PIL import features

        return bool(features.check("webp"))
    except ImportError:
        return False


def _save_image(
    image: Any, target_dir: Path, label: str, *, webp: bool, webp_quality: int, jpeg_quality: int
) -> tuple[Path, str, str]:
    rgb = image.convert("RGB")
    if webp:
        output = target_dir / f"{label}.webp"
        rgb.save(output, format="WEBP", quality=webp_quality, method=4)
        return output, "image/webp", "webp"
    output = target_dir / f"{label}.jpg"
    rgb.save(output, format="JPEG", quality=jpeg_quality, optimize=True)
    return output, "image/jpeg", "jpg"


class LocalMediaGenerator:
    def __init__(self, cache_dir: Path | str) -> None:
        self._cache_dir = Path(cache_dir)

    async def generate(self, asset: Asset, source_path: Path) -> tuple[GeneratedMediaFile, ...]:
        if asset.kind == AssetKind.IMAGE:
            return await asyncio.to_thread(self._generate_image, asset, source_path)
        if asset.kind == AssetKind.PDF:
            return await asyncio.to_thread(self._generate_pdf, asset, source_path)
        if asset.kind == AssetKind.VIDEO:
            return await asyncio.to_thread(self._generate_video, asset, source_path)
        raise UnsupportedMediaTypeError(asset.metadata.mime_type)

    async def cleanup(self, generated_files: tuple[GeneratedMediaFile, ...]) -> None:
        await asyncio.to_thread(self._cleanup, generated_files)

    def _cleanup(self, generated_files: tuple[GeneratedMediaFile, ...]) -> None:
        parents: set[Path] = set()
        for generated in generated_files:
            try:
                generated.path.unlink(missing_ok=True)
            except OSError:
                continue
            parents.add(generated.path.parent)
        for parent in parents:
            with contextlib.suppress(OSError):
                parent.rmdir()

    def _generate_image(self, asset: Asset, source_path: Path) -> tuple[GeneratedMediaFile, ...]:
        try:
            from PIL import Image, ImageOps
        except ImportError as exc:
            raise RuntimeError("Pillow is required for image thumbnails") from exc

        target_dir = self._asset_cache_dir(asset.id)
        webp = _webp_supported()
        generated: list[GeneratedMediaFile] = []
        with Image.open(source_path, formats=open_formats()) as opened:
            if opened.format == "JPEG":
                draft_side = PREVIEW_IMAGE_MAX_SIDE * JPEG_DRAFT_REDUCING_GAP
                opened.draft(None, (draft_side, draft_side))  # keeps both sides >= draft_side; EXIF untouched
            image = ImageOps.exif_transpose(opened)
            specs = (
                ("thumb-sm", MICRO_THUMB_MAX_SIDE, BlobKind.THUMBNAIL, WEBP_MICRO_QUALITY, JPEG_MICRO_QUALITY),
                ("preview", PREVIEW_IMAGE_MAX_SIDE, BlobKind.PREVIEW, WEBP_PREVIEW_QUALITY, JPEG_PREVIEW_QUALITY),
            )
            for label, max_side, kind, webp_q, jpeg_q in specs:
                copy = image.copy()
                copy.thumbnail((max_side, max_side))
                thumbhash = thumbhash_of_image(copy) if kind == BlobKind.THUMBNAIL else None
                output, mime_type, ext = _save_image(
                    copy, target_dir, label, webp=webp, webp_quality=webp_q, jpeg_quality=jpeg_q
                )
                width, height = copy.size
                generated.append(
                    _generated_file(
                        path=output,
                        kind=kind,
                        filename=f"{asset.id}-{label}.{ext}",
                        mime_type=mime_type,
                        width=width,
                        height=height,
                        thumbhash=thumbhash,
                    )
                )
        return tuple(generated)

    def _generate_pdf(self, asset: Asset, source_path: Path) -> tuple[GeneratedMediaFile, ...]:
        try:
            import pypdfium2 as pdfium
            from PIL import Image
        except ImportError as exc:
            raise RuntimeError("pypdfium2 and Pillow are required for PDF thumbnails") from exc

        target_dir = self._asset_cache_dir(asset.id)
        webp = _webp_supported()
        document = pdfium.PdfDocument(str(source_path))
        try:
            if len(document) < 1:
                raise UnsupportedMediaTypeError(asset.metadata.mime_type)
            page = document[0]
            bitmap = page.render(scale=pdf_render_scale(page.get_size()))
            pil_image: Image.Image = bitmap.to_pil()
            preview_img = pil_image.copy()
            preview_img.thumbnail((PREVIEW_IMAGE_MAX_SIDE, PREVIEW_IMAGE_MAX_SIDE))
            preview, preview_mime, preview_ext = _save_image(
                preview_img,
                target_dir,
                "pdf-preview",
                webp=webp,
                webp_quality=WEBP_PREVIEW_QUALITY,
                jpeg_quality=JPEG_PREVIEW_QUALITY,
            )
            thumb_img = preview_img.copy()
            thumb_img.thumbnail((MICRO_THUMB_MAX_SIDE, MICRO_THUMB_MAX_SIDE))
            thumbhash = thumbhash_of_image(thumb_img)
            thumb, thumb_mime, thumb_ext = _save_image(
                thumb_img,
                target_dir,
                "pdf-thumb",
                webp=webp,
                webp_quality=WEBP_MICRO_QUALITY,
                jpeg_quality=JPEG_MICRO_QUALITY,
            )
            thumb_size = thumb_img.size
            preview_size = preview_img.size
        finally:
            document.close()
        return (
            _generated_file(
                path=thumb,
                kind=BlobKind.THUMBNAIL,
                filename=f"{asset.id}-pdf-thumb.{thumb_ext}",
                mime_type=thumb_mime,
                width=thumb_size[0],
                height=thumb_size[1],
                thumbhash=thumbhash,
            ),
            _generated_file(
                path=preview,
                kind=BlobKind.PREVIEW,
                filename=f"{asset.id}-pdf-preview.{preview_ext}",
                mime_type=preview_mime,
                width=preview_size[0],
                height=preview_size[1],
            ),
        )

    def _generate_video(self, asset: Asset, source_path: Path) -> tuple[GeneratedMediaFile, ...]:
        ffmpeg = resolve_executable("ffmpeg")
        ffprobe = resolve_executable("ffprobe")
        if ffmpeg is None or ffprobe is None:
            raise RuntimeError("ffmpeg and ffprobe are required for video thumbnails")

        target_dir = self._asset_cache_dir(asset.id)
        frame_path = target_dir / "video-frame.jpg"
        duration = _video_duration_seconds(ffprobe, source_path, target_dir)
        timestamp = min(1.0, duration * 0.1) if duration and duration > 0 else 0.0
        command = [
            ffmpeg,
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-ss",
            f"{timestamp:.3f}",
            "-i",
            str(source_path),
            "-frames:v",
            "1",
            "-vf",
            f"scale='min({PREVIEW_VIDEO_MAX_SIDE},iw)':-2",
            "-y",
            str(frame_path),
        ]
        completed = _run_tool("ffmpeg", command, target_dir)
        if completed.returncode != 0:
            raise RuntimeError(_safe_process_error("ffmpeg", completed.stderr))
        try:
            from PIL import Image
        except ImportError:
            return (
                _generated_file(
                    path=frame_path,
                    kind=BlobKind.THUMBNAIL,
                    filename=f"{asset.id}-video-thumb.jpg",
                    mime_type="image/jpeg",
                    width=None,
                    height=None,
                    thumbhash=thumbhash_of_file(frame_path),
                ),
            )
        webp = _webp_supported()
        with Image.open(frame_path, formats=("JPEG", "PNG", "WEBP")) as opened:
            opened.load()
            preview_img = opened.copy()
            preview_img.thumbnail((PREVIEW_VIDEO_MAX_SIDE, PREVIEW_VIDEO_MAX_SIDE))
            preview, preview_mime, preview_ext = _save_image(
                preview_img,
                target_dir,
                "video-preview",
                webp=webp,
                webp_quality=WEBP_VIDEO_PREVIEW_QUALITY,
                jpeg_quality=JPEG_PREVIEW_QUALITY,
            )
            thumb_img = preview_img.copy()
            thumb_img.thumbnail((MICRO_THUMB_MAX_SIDE, MICRO_THUMB_MAX_SIDE))
            thumbhash = thumbhash_of_image(thumb_img)
            thumb, thumb_mime, thumb_ext = _save_image(
                thumb_img,
                target_dir,
                "video-thumb-sm",
                webp=webp,
                webp_quality=WEBP_MICRO_QUALITY,
                jpeg_quality=JPEG_MICRO_QUALITY,
            )
            thumb_size = thumb_img.size
            preview_size = preview_img.size
        frame_path.unlink(missing_ok=True)
        return (
            _generated_file(
                path=thumb,
                kind=BlobKind.THUMBNAIL,
                filename=f"{asset.id}-video-thumb-sm.{thumb_ext}",
                mime_type=thumb_mime,
                width=thumb_size[0],
                height=thumb_size[1],
                thumbhash=thumbhash,
            ),
            _generated_file(
                path=preview,
                kind=BlobKind.PREVIEW,
                filename=f"{asset.id}-video-preview.{preview_ext}",
                mime_type=preview_mime,
                width=preview_size[0],
                height=preview_size[1],
            ),
        )

    def _asset_cache_dir(self, asset_id: str) -> Path:
        target_dir = self._cache_dir / asset_id
        target_dir.mkdir(parents=True, exist_ok=True)
        return target_dir


def pdf_render_scale(page_size: tuple[float, float]) -> float:
    """pdfium scale that renders the page's longest side at most PREVIEW_IMAGE_MAX_SIDE px, never above 2x."""
    longest = max(page_size)
    if longest <= 0:
        return PDF_MAX_RENDER_SCALE
    return min(PDF_MAX_RENDER_SCALE, PREVIEW_IMAGE_MAX_SIDE / longest)


def _run_tool(
    tool: str, command: list[str], working_directory: Path, *, timeout_s: float = MEDIA_TOOL_TIMEOUT_S
) -> subprocess.CompletedProcess[str]:
    """Run with an allowlisted environment and a Bento-owned working directory (no DLL planting).

    Past `timeout_s` the child is killed and a RuntimeError fails the job like any other tool failure."""
    try:
        return subprocess.run(
            command,
            check=False,
            capture_output=True,
            text=True,
            env=child_environment(),
            cwd=working_directory,
            stdin=subprocess.DEVNULL,
            timeout=timeout_s,
        )
    except subprocess.TimeoutExpired:
        raise RuntimeError(f"{tool} timed out after {timeout_s:g} s") from None


def _video_duration_seconds(ffprobe: str, source_path: Path, working_directory: Path) -> float | None:
    command = [
        ffprobe,
        "-v",
        "error",
        "-show_entries",
        "format=duration",
        "-of",
        "json",
        str(source_path),
    ]
    completed = _run_tool("ffprobe", command, working_directory)
    if completed.returncode != 0:
        return None
    try:
        duration = json.loads(completed.stdout).get("format", {}).get("duration")
        return float(duration) if duration is not None else None
    except (TypeError, ValueError, json.JSONDecodeError):
        return None


def _generated_file(
    *,
    path: Path,
    kind: BlobKind,
    filename: str,
    mime_type: str,
    width: int | None,
    height: int | None,
    thumbhash: str | None = None,
) -> GeneratedMediaFile:
    return GeneratedMediaFile(
        path=path,
        kind=kind,
        filename=filename,
        mime_type=mime_type,
        size_bytes=path.stat().st_size,
        sha256=_sha256(path),
        width=width,
        height=height,
        thumbhash=thumbhash,
    )


def thumbhash_of_image(image: Any) -> str | None:
    """Base64 ThumbHash of a Pillow image, computed on its ≤ 100 px downscale; None when it cannot be encoded."""
    try:
        small = image.copy()
        small.thumbnail((THUMBHASH_MAX_SIDE, THUMBHASH_MAX_SIDE))
        rgba = small.convert("RGBA")
        width, height = rgba.size
        return base64.b64encode(rgba_to_thumbhash(width, height, rgba.tobytes())).decode("ascii")
    except Exception:  # noqa: BLE001 - a placeholder is optional, never fail the thumbnail for it
        return None


def thumbhash_of_file(path: Path) -> str | None:
    """`thumbhash_of_image` of a generated JPEG thumbnail (Pillow required)."""
    try:
        from PIL import Image

        with Image.open(path, formats=("JPEG", "PNG", "WEBP")) as image:
            image.load()
            return thumbhash_of_image(image)
    except Exception:  # noqa: BLE001 - Pillow missing or unreadable output
        return None


def transcode_micro_webp(path: Path) -> tuple[bytes, int, int, Any] | None:
    """Re-encode an existing thumbnail file to a compact 256 px WebP Q=65 payload for `.tpack` packing."""
    if not _webp_supported():
        return None
    try:
        import io

        from PIL import Image, ImageOps

        from bento.domain.thumbnail_pack import PackFormat

        with Image.open(path, formats=("JPEG", "PNG", "WEBP")) as opened:
            image = ImageOps.exif_transpose(opened)
            image.thumbnail((MICRO_THUMB_MAX_SIDE, MICRO_THUMB_MAX_SIDE))
            rgb = image.convert("RGB")
            buf = io.BytesIO()
            rgb.save(buf, format="WEBP", quality=WEBP_MICRO_QUALITY, method=4)
            width, height = rgb.size
            return buf.getvalue(), width, height, PackFormat.WEBP
    except Exception:  # noqa: BLE001 - transcoding is an optimization; fall back to original bytes
        return None


def _sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while chunk := handle.read(1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def _safe_process_error(command: str, stderr: str) -> str:
    summary = " ".join(stderr.split())[:200]
    return f"{command} failed: {summary}" if summary else f"{command} failed"
