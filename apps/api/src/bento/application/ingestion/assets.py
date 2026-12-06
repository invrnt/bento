from __future__ import annotations

from collections.abc import Awaitable, Callable
from dataclasses import dataclass, replace
from datetime import datetime
from pathlib import Path
from typing import TYPE_CHECKING, Protocol

from bento.application.ingestion.metadata import ExtractedUploadMetadata, MediaFacts
from bento.application.upload import UploadAssetCommand, UploadAssetResult, UploadAssetUseCase
from bento.domain.asset_sources import AssetSource
from bento.domain.assets import Asset, AssetMode, AssetOrigin, MediaSubtype
from bento.domain.errors import AssetNotFoundError, UnsupportedMediaTypeError
from bento.domain.manifest import ManifestEntityType, ManifestEventType
from bento.domain.media_buckets import BucketKind
from bento.domain.photo_layout import Placement
from bento.domain.photo_time import CaptureTime, resolve_capture_time
from bento.domain.storage import BlobKind, BlobRef
from bento.ports.manifest import ManifestJournalPort
from bento.ports.repositories import AssetRepositoryPort, ClockPort

if TYPE_CHECKING:
    from bento.ports.device import TimeZonePort


class BlobRefCatalogPort(Protocol):
    async def add(self, blob_ref: BlobRef) -> None: ...

    async def latest_for_asset(self, asset_id: str, kind: BlobKind) -> BlobRef | None: ...


class RemoteUploadSchedulerPort(Protocol):
    async def schedule(self, blob_ref: BlobRef) -> bool:
        """Enqueue the background encrypted upload of a locally stored blob when the vault is ready."""
        ...


class UploadMetadataExtractorPort(Protocol):
    async def extract(
        self,
        source_path: Path,
        *,
        original_filename: str,
        declared_mime_type: str | None,
    ) -> ExtractedUploadMetadata: ...


@dataclass(frozen=True, slots=True)
class IndexingPolicy:
    """Which index jobs new uploads queue, decided by the configured providers.

    Scheduling conditions (thumbnails first, OCR waiting for charging on Android) belong to the job scheduler;
    files obtained from Telegram are never indexed whatever this says (`Asset.ai_indexing_allowed`).
    """

    ocr: bool = False
    embeddings: bool = False

    @classmethod
    def from_providers(cls, *, ocr_provider: str, embeddings_provider: str) -> IndexingPolicy:
        return cls(ocr=ocr_provider != "disabled", embeddings=embeddings_provider != "disabled")


class IndexingPolicySourcePort(Protocol):
    """The policy as in effect at each upload (smart search can be turned on or off while the process runs)."""

    def current(self) -> IndexingPolicy: ...


@dataclass(frozen=True, slots=True)
class LiveIndexingPolicy:
    """`IndexingPolicySourcePort` over provider readers, called once per upload (they must be cheap)."""

    ocr_provider: Callable[[], str]
    embeddings_provider: Callable[[], str]

    def current(self) -> IndexingPolicy:
        return IndexingPolicy.from_providers(
            ocr_provider=self.ocr_provider(), embeddings_provider=self.embeddings_provider()
        )


@dataclass(frozen=True, slots=True)
class UploadedAssetFile:
    source_path: Path
    original_filename: str
    declared_mime_type: str | None = None
    folder_id: str | None = None
    mode: AssetMode | None = None
    allow_duplicate: bool = True
    folder_resolver: Callable[[AssetMode], Awaitable[str | None]] | None = None
    origin: AssetOrigin = AssetOrigin.DEVICE
    # Evidence known to the source, not the file: MediaStore `DATE_TAKEN` (epoch ms) and the file's mtime.
    mediastore_taken_ms: int | None = None
    file_mtime: datetime | None = None
    # MediaStore/bridge facts; used only when the file itself has none.
    width: int | None = None
    height: int | None = None
    duration_ms: int | None = None
    source: AssetSource | None = None
    """Where the file came from; written after ingest with the resulting asset id."""
    placement: Placement | None = None
    """None: decided by rule (folder given -> MANUAL, photo mode without folder -> AUTO layout)."""


@dataclass(frozen=True, slots=True)
class AssetFile:
    asset: Asset
    blob_ref: BlobRef


class AssetIngestionService:
    def __init__(
        self,
        *,
        upload: UploadAssetUseCase,
        blob_refs: BlobRefCatalogPort,
        metadata_extractor: UploadMetadataExtractorPort,
        clock: ClockPort,
        remote_uploads: RemoteUploadSchedulerPort | None = None,
        indexing: IndexingPolicy | IndexingPolicySourcePort | None = None,
        time_zone: TimeZonePort | None = None,
    ) -> None:
        self._upload = upload
        self._clock = clock
        self._time_zone = time_zone
        self._indexing: IndexingPolicy | IndexingPolicySourcePort = indexing or IndexingPolicy()
        self._blob_refs = blob_refs
        self._metadata_extractor = metadata_extractor
        self._remote_uploads = remote_uploads

    async def upload_file(self, file: UploadedAssetFile) -> UploadAssetResult:
        metadata = await self._metadata_extractor.extract(
            file.source_path,
            original_filename=file.original_filename,
            declared_mime_type=file.declared_mime_type,
        )
        indexing = self._indexing if isinstance(self._indexing, IndexingPolicy) else self._indexing.current()
        result = await self._upload.execute(
            UploadAssetCommand(
                source_ref=str(file.source_path),
                original_filename=metadata.filename,
                mime_type=metadata.mime_type,
                size_bytes=metadata.size_bytes,
                sha256=metadata.sha256,
                folder_id=file.folder_id,
                mode=file.mode,
                exif=metadata.exif,
                capture=self._capture(metadata, file),
                facts=_facts(metadata, file),
                source=file.source,
                placement=file.placement,
                allow_duplicate=file.allow_duplicate,
                ocr_enabled=indexing.ocr,
                embeddings_enabled=indexing.embeddings,
                folder_resolver=file.folder_resolver,
                origin=file.origin,
            )
        )
        if result.blob_ref is not None:
            await self._blob_refs.add(result.blob_ref)
            if self._remote_uploads is not None:
                await self._remote_uploads.schedule(result.blob_ref)
        return result

    def _capture(self, metadata: ExtractedUploadMetadata, file: UploadedAssetFile) -> CaptureTime | None:
        if not metadata.mime_type.startswith(_MEDIA_PREFIXES):
            return None
        evidence = replace(
            metadata.evidence,
            uploaded_at=self._clock.now(),
            zone=self._time_zone.current_zone() if self._time_zone is not None else None,
            mediastore_taken_ms=file.mediastore_taken_ms,
            file_mtime=file.file_mtime,
        )
        return resolve_capture_time(evidence)


_MEDIA_PREFIXES = ("image/", "video/")


def _facts(metadata: ExtractedUploadMetadata, file: UploadedAssetFile) -> MediaFacts | None:
    if not metadata.mime_type.startswith(_MEDIA_PREFIXES):
        return None
    facts = metadata.facts()
    if (
        (facts.width is None or facts.height is None)
        and file.width
        and file.height
        and file.width > 0
        and file.height > 0
    ):
        facts = replace(facts, width=file.width, height=file.height)
    if facts.duration_ms is None and file.duration_ms is not None and file.duration_ms > 0:
        facts = replace(facts, duration_ms=file.duration_ms)
    bucket_kind = file.source.bucket_kind if file.source is not None else None
    if bucket_kind == BucketKind.SCREENSHOTS and facts.media_subtype in {MediaSubtype.PHOTO, MediaSubtype.BURST}:
        facts = replace(facts, media_subtype=MediaSubtype.SCREENSHOT)
    elif bucket_kind == BucketKind.SCREEN_RECORDINGS and facts.media_subtype == MediaSubtype.VIDEO:
        facts = replace(facts, media_subtype=MediaSubtype.SCREEN_RECORDING)
    return facts


class AssetFileQueryService:
    def __init__(
        self,
        *,
        assets: AssetRepositoryPort,
        blob_refs: BlobRefCatalogPort,
        manifest: ManifestJournalPort,
        clock: ClockPort,
    ) -> None:
        self._assets = assets
        self._blob_refs = blob_refs
        self._manifest = manifest
        self._clock = clock

    async def get_asset(self, asset_id: str) -> Asset:
        asset = await self._assets.get(asset_id)
        if asset is None:
            raise AssetNotFoundError(asset_id)
        return asset

    async def delete_asset(self, asset_id: str) -> Asset:
        asset = await self.get_asset(asset_id)
        updated = asset.mark_deleted(self._clock.now())
        await self._assets.save(updated)
        await self._manifest.append(
            type=ManifestEventType.ASSET_DELETED,
            entity_type=ManifestEntityType.ASSET,
            entity_id=updated.id,
            payload={},
        )
        return updated

    async def original_file(self, asset_id: str) -> AssetFile:
        asset = await self.get_asset(asset_id)
        blob_ref = await self._require_blob(asset.id, BlobKind.ORIGINAL)
        return AssetFile(asset=asset, blob_ref=blob_ref)

    async def thumbnail_file(self, asset_id: str) -> AssetFile:
        asset = await self.get_asset(asset_id)
        blob_ref = await self._require_blob(asset.id, BlobKind.THUMBNAIL)
        return AssetFile(asset=asset, blob_ref=blob_ref)

    async def preview_file(self, asset_id: str) -> AssetFile:
        asset = await self.get_asset(asset_id)
        if asset.kind.value not in {"image", "pdf", "video"}:
            raise UnsupportedMediaTypeError(asset.metadata.mime_type)
        blob_ref = await self._require_blob(asset.id, BlobKind.PREVIEW)
        return AssetFile(asset=asset, blob_ref=blob_ref)

    async def _require_blob(self, asset_id: str, kind: BlobKind) -> BlobRef:
        blob_ref = await self._blob_refs.latest_for_asset(asset_id, kind)
        if blob_ref is None:
            raise AssetNotFoundError(asset_id)
        return blob_ref
