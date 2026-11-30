"""Small media files built on the fly for metadata tests (nothing is downloaded or checked in)."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from PIL import ExifTags, Image

FAKE_MP4 = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom" + b"\x00\x00\x00\x08free" + b"\x00" * 64


@dataclass(frozen=True, slots=True)
class ExifSpec:
    make: str | None = None
    model: str | None = None
    orientation: int | None = None
    datetime_original: str | None = None
    offset_original: str | None = None
    subsec_original: str | None = None
    gps_lat: tuple[float, float, float] | None = None
    gps_lat_ref: str = "N"
    gps_lon: tuple[float, float, float] | None = None
    gps_lon_ref: str = "E"
    gps_date: str | None = None
    gps_time: tuple[float, float, float] | None = None


def build_exif(spec: ExifSpec) -> Image.Exif:
    exif = Image.Exif()
    if spec.make is not None:
        exif[ExifTags.Base.Make] = spec.make
    if spec.model is not None:
        exif[ExifTags.Base.Model] = spec.model
    if spec.orientation is not None:
        exif[ExifTags.Base.Orientation] = spec.orientation
    sub = exif.get_ifd(ExifTags.IFD.Exif)
    if spec.datetime_original is not None:
        sub[ExifTags.Base.DateTimeOriginal] = spec.datetime_original
    if spec.offset_original is not None:
        sub[ExifTags.Base.OffsetTimeOriginal] = spec.offset_original
    if spec.subsec_original is not None:
        sub[ExifTags.Base.SubsecTimeOriginal] = spec.subsec_original
    gps = exif.get_ifd(ExifTags.IFD.GPSInfo)
    if spec.gps_lat is not None and spec.gps_lon is not None:
        gps[ExifTags.GPS.GPSLatitudeRef] = spec.gps_lat_ref
        gps[ExifTags.GPS.GPSLatitude] = spec.gps_lat
        gps[ExifTags.GPS.GPSLongitudeRef] = spec.gps_lon_ref
        gps[ExifTags.GPS.GPSLongitude] = spec.gps_lon
    if spec.gps_date is not None:
        gps[ExifTags.GPS.GPSDateStamp] = spec.gps_date
    if spec.gps_time is not None:
        gps[ExifTags.GPS.GPSTimeStamp] = spec.gps_time
    return exif


def write_jpeg(path: Path, *, size: tuple[int, int] = (64, 48), exif: ExifSpec | None = None) -> Path:
    image = Image.new("RGB", size, (200, 120, 40))
    if exif is not None:
        image.save(path, format="JPEG", exif=build_exif(exif))
    else:
        image.save(path, format="JPEG")
    return path


def write_png(path: Path, *, size: tuple[int, int]) -> Path:
    Image.new("RGB", size, (10, 20, 30)).save(path, format="PNG")
    return path


def write_heic(path: Path, *, size: tuple[int, int] = (64, 48), exif: ExifSpec | None = None) -> Path:
    from pillow_heif import register_heif_opener

    register_heif_opener()
    image = Image.new("RGB", size, (40, 160, 90))
    if exif is not None:
        image.save(path, format="HEIF", exif=build_exif(exif).tobytes())
    else:
        image.save(path, format="HEIF")
    return path


def xmp_packet(body: str) -> bytes:
    return (
        '<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">'
        f"{body}</rdf:RDF></x:xmpmeta>"
    ).encode()


def google_motion_xmp(video_length: int) -> bytes:
    return xmp_packet(
        '<rdf:Description xmlns:GCamera="http://ns.google.com/photos/1.0/camera/" '
        'xmlns:Container="http://ns.google.com/photos/1.0/container/" '
        'xmlns:Item="http://ns.google.com/photos/1.0/container/item/" '
        'GCamera:MotionPhoto="1" GCamera:MotionPhotoVersion="1" GCamera:MotionPhotoPresentationTimestampUs="0">'
        "<Container:Directory><rdf:Seq>"
        '<rdf:li rdf:parseType="Resource"><Container:Item Item:Mime="image/jpeg" Item:Semantic="Primary" '
        'Item:Length="0" Item:Padding="0"/></rdf:li>'
        '<rdf:li rdf:parseType="Resource"><Container:Item Item:Mime="video/mp4" Item:Semantic="MotionPhoto" '
        f'Item:Length="{video_length}" Item:Padding="0"/></rdf:li>'
        "</rdf:Seq></Container:Directory></rdf:Description>"
    )


def micro_video_xmp(offset: int) -> bytes:
    return xmp_packet(
        '<rdf:Description xmlns:GCamera="http://ns.google.com/photos/1.0/camera/" '
        f'GCamera:MicroVideo="1" GCamera:MicroVideoVersion="1" GCamera:MicroVideoOffset="{offset}"/>'
    )


def insert_xmp(jpeg: bytes, xmp: bytes) -> bytes:
    """JPEG with an XMP APP1 segment right after SOI."""
    payload = b"http://ns.adobe.com/xap/1.0/\x00" + xmp
    segment = b"\xff\xe1" + (len(payload) + 2).to_bytes(2, "big") + payload
    return jpeg[:2] + segment + jpeg[2:]


def write_motion_photo(path: Path, *, layout: str, video: bytes = FAKE_MP4) -> Path:
    """`layout`: `container` (GCamera:MotionPhoto), `microvideo` (MVIMG), or `samsung` (MotionPhoto_Data)."""
    plain = path.with_suffix(".plain.jpg")
    write_jpeg(plain)
    jpeg = plain.read_bytes()
    plain.unlink()
    if layout == "container":
        data = insert_xmp(jpeg, google_motion_xmp(len(video))) + video
    elif layout == "microvideo":
        data = insert_xmp(jpeg, micro_video_xmp(len(video))) + video
    elif layout == "samsung":
        data = jpeg + b"MotionPhoto_Data" + video + b"SEFT\x00\x00\x00\x00"
    else:
        raise ValueError(layout)
    path.write_bytes(data)
    return path


def ftyp_header(major: bytes, *compatible: bytes) -> bytes:
    body = major + b"\x00\x00\x00\x00" + b"".join(compatible)
    return (len(body) + 8).to_bytes(4, "big") + b"ftyp" + body + b"\x00" * 32
