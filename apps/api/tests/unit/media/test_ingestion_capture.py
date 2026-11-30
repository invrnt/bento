from __future__ import annotations

import asyncio
from datetime import UTC, datetime
from pathlib import Path

from bento.application.ingestion import AssetIngestionService, UploadedAssetFile
from bento.application.ingestion.metadata import UNSET_UPLOADED_AT, ExtractedUploadMetadata
from bento.application.upload import UploadAssetCommand
from bento.domain.asset_sources import AssetSource, AssetSourceKind
from bento.domain.assets import MediaSubtype
from bento.domain.media_buckets import BucketKind
from bento.domain.photo_layout import Placement
from bento.domain.photo_time import CaptureEvidence, CaptureSource

NOW = datetime(2024, 6, 1, 12, 0, tzinfo=UTC)


class _Clock:
    def now(self) -> datetime:
        return NOW


class _Zone:
    def current_zone(self) -> str | None:
        return "America/Bogota"


class _Upload:
    def __init__(self) -> None:
        self.commands: list[UploadAssetCommand] = []

    async def execute(self, command: UploadAssetCommand):  # noqa: ANN201 - test double
        self.commands.append(command)

        class _Result:
            blob_ref = None

        return _Result()


class _Extractor:
    def __init__(self, metadata: ExtractedUploadMetadata) -> None:
        self.metadata = metadata

    async def extract(self, source_path: Path, *, original_filename: str, declared_mime_type: str | None):  # noqa: ANN201
        return self.metadata


class _BlobRefs:
    async def add(self, blob_ref) -> None: ...  # noqa: ANN001

    async def latest_for_asset(self, asset_id, kind):  # noqa: ANN001, ANN201
        return None


def _metadata(mime_type: str = "image/jpeg", **fields: object) -> ExtractedUploadMetadata:
    evidence = fields.pop("evidence", CaptureEvidence(filename="IMG_1.jpg", uploaded_at=UNSET_UPLOADED_AT))
    return ExtractedUploadMetadata(
        filename="IMG_1.jpg",
        mime_type=mime_type,
        size_bytes=10,
        sha256="a" * 64,
        exif=None,
        evidence=evidence,  # type: ignore[arg-type]
        **fields,  # type: ignore[arg-type]
    )


def _ingest(metadata: ExtractedUploadMetadata, file: UploadedAssetFile, *, zone: bool = True) -> UploadAssetCommand:
    upload = _Upload()
    service = AssetIngestionService(
        upload=upload,  # type: ignore[arg-type]
        blob_refs=_BlobRefs(),
        metadata_extractor=_Extractor(metadata),
        clock=_Clock(),
        time_zone=_Zone() if zone else None,
    )
    asyncio.run(service.upload_file(file))
    return upload.commands[0]


def _file(**fields: object) -> UploadedAssetFile:
    return UploadedAssetFile(source_path=Path("x.jpg"), original_filename="IMG_1.jpg", **fields)  # type: ignore[arg-type]


def test_exif_local_time_is_resolved_in_the_device_zone() -> None:
    evidence = CaptureEvidence(filename="a.jpg", uploaded_at=UNSET_UPLOADED_AT, exif_datetime_original="2024:03:05 10:11:12")
    command = _ingest(_metadata(evidence=evidence, media_subtype=MediaSubtype.PHOTO), _file())
    assert command.capture is not None
    assert command.capture.source == CaptureSource.EXIF_ZONE
    assert command.capture.offset_min == -300
    assert command.capture.taken_at == datetime(2024, 3, 5, 15, 11, 12, tzinfo=UTC)


def test_mediastore_instant_and_upload_time_reach_the_resolver() -> None:
    evidence = CaptureEvidence(filename="a.jpg", uploaded_at=UNSET_UPLOADED_AT, exif_datetime_original="2024:03:05 10:11:12")
    taken_ms = int(datetime(2024, 3, 5, 13, 11, 12, tzinfo=UTC).timestamp() * 1000)
    command = _ingest(_metadata(evidence=evidence), _file(mediastore_taken_ms=taken_ms))
    assert command.capture is not None and command.capture.source == CaptureSource.EXIF_MEDIASTORE
    assert command.capture.offset_min == -180
    fallback = _ingest(_metadata(), _file(), zone=False)
    assert fallback.capture is not None and fallback.capture.source in {CaptureSource.FILENAME, CaptureSource.UPLOAD}
    no_name = _ingest(
        _metadata(evidence=CaptureEvidence(filename="photo.jpg", uploaded_at=UNSET_UPLOADED_AT)), _file(), zone=False
    )
    assert no_name.capture is not None and no_name.capture.source == CaptureSource.UPLOAD
    assert no_name.capture.taken_at == NOW


def test_phone_facts_fill_gaps_and_source_and_placement_pass_through() -> None:
    source = AssetSource(
        asset_id="",
        device_id="dev_1",
        kind=AssetSourceKind.PHONE_FOLDER,
        label="Screenshots",
        bucket_kind=BucketKind.SCREENSHOTS,
        added_at=NOW,
    )
    command = _ingest(
        _metadata(media_subtype=MediaSubtype.PHOTO, camera_make="Google"),
        _file(width=1080, height=2400, source=source, placement=Placement.AUTO),
    )
    assert command.facts is not None
    assert (command.facts.width, command.facts.height, command.facts.camera_make) == (1080, 2400, "Google")
    assert command.facts.media_subtype == MediaSubtype.SCREENSHOT
    assert command.source == source and command.placement == Placement.AUTO
    own = _ingest(_metadata(width=40, height=30), _file(width=1080, height=2400))
    assert own.facts is not None and (own.facts.width, own.facts.height) == (40, 30)


def test_documents_carry_no_capture_or_facts() -> None:
    command = _ingest(_metadata("application/pdf"), _file())
    assert command.capture is None and command.facts is None
