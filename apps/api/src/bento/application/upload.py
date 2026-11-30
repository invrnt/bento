from __future__ import annotations

from collections.abc import Awaitable, Callable
from dataclasses import dataclass, replace
from datetime import UTC, datetime
from typing import TYPE_CHECKING

from bento.application.photo_placement import PhotoPlacementService
from bento.domain.asset_sources import AssetSource, AssetSourceKind
from bento.domain.assets import (
    Asset,
    AssetKind,
    AssetMetadata,
    AssetMode,
    AssetOrigin,
    ProcessingState,
    infer_asset_kind,
    infer_asset_mode,
    supports_ocr,
)
from bento.domain.errors import DuplicateAssetError, FolderNotFoundError, UploadTooLargeError
from bento.domain.indexing import supports_text_extraction
from bento.domain.jobs import TEXT_EXTRACT_PRIORITY, JobPriority, JobType
from bento.domain.manifest import ManifestEntityType, ManifestEventType
from bento.domain.media_buckets import BucketKind
from bento.domain.photo_layout import Placement, unique_filename
from bento.domain.photo_time import CaptureTime
from bento.domain.storage import BlobKind, BlobRef
from bento.ports.blob_store import BlobStorePort
from bento.ports.jobs import JobQueuePort
from bento.ports.manifest import ManifestJournalPort
from bento.ports.repositories import (
    AssetRepositoryPort,
    AssetSourceRepositoryPort,
    ClockPort,
    FolderRepositoryPort,
)

if TYPE_CHECKING:
    # Runtime import would cycle: `application.ingestion` imports this module.
    from bento.application.ingestion.metadata import MediaFacts


@dataclass(frozen=True, slots=True)
class UploadAssetCommand:
    source_ref: str
    original_filename: str
    mime_type: str
    size_bytes: int
    sha256: str
    folder_id: str | None = None
    mode: AssetMode | None = None
    capture: CaptureTime | None = None
    facts: MediaFacts | None = None
    exif: dict[str, object] | None = None
    allow_duplicate: bool = True
    ocr_enabled: bool = True
    embeddings_enabled: bool = True
    max_size_bytes: int | None = None
    folder_resolver: Callable[[AssetMode], Awaitable[str | None]] | None = None
    """Drive-mode folder backup (`Respaldo/<source>/...`): chooses the folder from the inferred mode; called only
    for new assets. A folder it returns is Bento's choice (AUTO); `None` falls back to the photo layout rule."""
    origin: AssetOrigin = AssetOrigin.DEVICE
    """Files obtained from Telegram are never sent to OCR or embeddings (Telegram API terms)."""
    source: AssetSource | None = None
    """Where the file came from; recorded after ingest (also on duplicates). `asset_id` and `added_at` are filled
    here; an empty `device_id` means this device (see `source_hint`)."""
    placement: Placement | None = None
    """`None` = by rule: `folder_id` given -> MANUAL there; photo mode without folder -> AUTO layout."""


@dataclass(frozen=True, slots=True)
class UploadAssetResult:
    asset: Asset
    blob_ref: BlobRef | None
    duplicate: bool


LOCAL_DEVICE_ID = "local"
"""Device id recorded on sources while this device has no vault device id (local-only)."""
_BACKUP_SOURCE_KINDS = frozenset({AssetSourceKind.PHONE_FOLDER, AssetSourceKind.FOLDER_BACKUP})
_PLACEHOLDER_AT = datetime(1970, 1, 1, tzinfo=UTC)

DeviceIdResolver = Callable[[], Awaitable[str | None]]


def source_hint(
    kind: AssetSourceKind,
    *,
    label: str | None = None,
    bucket_kind: BucketKind | None = None,
    device_id: str = "",
) -> AssetSource:
    """An `AssetSource` for `UploadAssetCommand.source` before the asset exists (ids/time filled on ingest)."""
    return AssetSource(
        asset_id="",
        device_id=device_id,
        kind=kind,
        label=label,
        bucket_kind=bucket_kind,
        added_at=_PLACEHOLDER_AT,
    )


class UploadAssetUseCase:
    def __init__(
        self,
        *,
        assets: AssetRepositoryPort,
        folders: FolderRepositoryPort,
        blob_store: BlobStorePort,
        jobs: JobQueuePort,
        manifest: ManifestJournalPort,
        clock: ClockPort,
        placement: PhotoPlacementService | None = None,
        sources: AssetSourceRepositoryPort | None = None,
        device_id: DeviceIdResolver | None = None,
    ) -> None:
        self._assets = assets
        self._folders = folders
        self._blob_store = blob_store
        self._jobs = jobs
        self._manifest = manifest
        self._clock = clock
        self._placement = placement
        self._sources = sources
        self._device_id = device_id

    async def execute(self, command: UploadAssetCommand) -> UploadAssetResult:
        if command.max_size_bytes is not None and command.size_bytes > command.max_size_bytes:
            raise UploadTooLargeError(command.size_bytes, command.max_size_bytes)

        existing = await self._assets.get_by_sha256_any(command.sha256)
        if existing is not None:
            return await self._duplicate(existing, command)

        kind = infer_asset_kind(command.mime_type)
        mode = command.mode or infer_asset_mode(kind)
        folder_id, placement = await self._target(command, mode)

        now = self._clock.now()
        asset_id = await self._assets.next_id()
        metadata = _metadata(command)
        blob_ref = await self._blob_store.store(
            command.source_ref,
            asset_id=asset_id,
            kind=BlobKind.ORIGINAL,
            metadata=metadata,
        )
        initial_state = ProcessingState.THUMBNAIL_PENDING if _can_generate_media(kind) else ProcessingState.BLOB_STORED
        asset = Asset(
            id=asset_id,
            kind=kind,
            mode=mode,
            folder_id=folder_id,
            filename=command.original_filename,
            metadata=metadata,
            processing_state=ProcessingState.BLOB_STORED,
            favorite=False,
            created_at=now,
            updated_at=now,
            origin=command.origin,
            placement=placement,
        )
        placed = asset
        if folder_id is None and self._placement is not None:
            placed = await self._placement.place_new(asset)
        if placed is asset:
            placed = asset.rename(unique_filename(asset.filename, await self._assets.names_in_folder(folder_id)), now)
        asset = placed
        if initial_state != asset.processing_state:
            asset = asset.transition_to(initial_state, now)
        index_text = command.ocr_enabled and asset.ai_indexing_allowed and supports_ocr(kind)
        embed = command.embeddings_enabled and asset.ai_indexing_allowed
        # Text the file already contains is read whatever OCR says (cheap, no rendering, no model).
        extract_text = asset.ai_indexing_allowed and supports_text_extraction(metadata.mime_type)
        if not (_can_generate_media(kind) or index_text or embed or extract_text):
            # Nothing else will touch it: it is as ready as it gets, like the copies peers receive.
            asset = asset.finish_processing(now)
        await self._assets.add(asset)
        await self._manifest.append(
            type=ManifestEventType.ASSET_CREATED,
            entity_type=ManifestEntityType.ASSET,
            entity_id=asset.id,
            payload={"filename": asset.filename, "kind": asset.kind.value},
        )
        await self._manifest.append(
            type=ManifestEventType.BLOB_STORED,
            entity_type=ManifestEntityType.BLOB,
            entity_id=blob_ref.id,
            payload={"asset_id": asset.id, "kind": blob_ref.kind.value},
        )
        if _can_generate_media(kind):
            await self._jobs.enqueue(
                type=JobType.THUMBNAIL,
                priority=int(JobPriority.THUMBNAIL),
                payload={"asset_id": asset.id},
                asset_id=asset.id,
            )
        if extract_text:
            await self._jobs.enqueue(
                type=JobType.TEXT_EXTRACT,
                priority=TEXT_EXTRACT_PRIORITY,
                payload={"asset_id": asset.id},
                asset_id=asset.id,
            )
        if index_text:
            await self._jobs.enqueue(
                type=JobType.OCR,
                priority=int(JobPriority.OCR),
                payload={"asset_id": asset.id},
                asset_id=asset.id,
            )
        if embed:
            await self._jobs.enqueue(
                type=JobType.EMBEDDING,
                priority=int(JobPriority.EMBEDDING),
                payload={"asset_id": asset.id},
                asset_id=asset.id,
            )
        await self._record_source(asset, command.source)
        return UploadAssetResult(asset=asset, blob_ref=blob_ref, duplicate=False)

    async def _target(self, command: UploadAssetCommand, mode: AssetMode) -> tuple[str | None, Placement]:
        """Folder and placement of a new asset; `None` folder with AUTO in photo mode means the date layout."""
        if command.folder_id is not None:
            await self._require_folder(command.folder_id)
            return command.folder_id, command.placement or Placement.MANUAL
        if command.folder_resolver is not None:
            resolved = await command.folder_resolver(mode)
            if resolved is not None:
                await self._require_folder(resolved)
                return resolved, command.placement or Placement.AUTO
        return None, command.placement or Placement.AUTO

    async def _require_folder(self, folder_id: str) -> None:
        if await self._folders.get(folder_id) is None:
            raise FolderNotFoundError(folder_id)

    async def _duplicate(self, existing: Asset, command: UploadAssetCommand) -> UploadAssetResult:
        if not existing.is_deleted:
            if not command.allow_duplicate:
                raise DuplicateAssetError(command.sha256)
            await self._record_source(existing, command.source)
            return UploadAssetResult(asset=existing, blob_ref=None, duplicate=True)
        if command.source is not None and command.source.kind in _BACKUP_SOURCE_KINDS:
            # Backups never bring back what the person deleted, and never store it twice.
            await self._record_source(existing, command.source)
            return UploadAssetResult(asset=existing, blob_ref=None, duplicate=True)
        restored = await self._restore(existing)
        await self._record_source(restored, command.source)
        return UploadAssetResult(asset=restored, blob_ref=None, duplicate=True)

    async def _restore(self, asset: Asset) -> Asset:
        """Bring a trashed asset back (as the trash restore does): its folder if still there, else re-placed."""
        now = self._clock.now()
        restored = replace(asset, deleted_at=None, updated_at=now)
        if restored.folder_id is not None and await self._folders.get(restored.folder_id) is None:
            restored = replace(restored, folder_id=None)
        if restored.folder_id is None and self._placement is not None:
            restored = await self._placement.place_new(restored)
        await self._assets.save(restored)
        await self._manifest.append(
            type=ManifestEventType.ASSET_UPDATED,
            entity_type=ManifestEntityType.ASSET,
            entity_id=restored.id,
            payload={"restored": True, "folder_id": restored.folder_id, "filename": restored.filename},
        )
        return restored

    async def _record_source(self, asset: Asset, source: AssetSource | None) -> None:
        if source is None or self._sources is None:
            return
        device_id = source.device_id
        if not device_id:
            device_id = (await self._device_id() if self._device_id is not None else None) or LOCAL_DEVICE_ID
        await self._sources.add(replace(source, asset_id=asset.id, device_id=device_id, added_at=self._clock.now()))


def _metadata(command: UploadAssetCommand) -> AssetMetadata:
    facts = command.facts
    metadata = AssetMetadata(
        original_filename=command.original_filename,
        mime_type=command.mime_type,
        size_bytes=command.size_bytes,
        sha256=command.sha256,
        exif=command.exif,
        width=facts.width if facts else None,
        height=facts.height if facts else None,
        duration_ms=facts.duration_ms if facts else None,
        gps_lat=facts.gps_lat if facts else None,
        gps_lon=facts.gps_lon if facts else None,
        camera_make=facts.camera_make if facts else None,
        camera_model=facts.camera_model if facts else None,
        media_subtype=facts.media_subtype if facts else None,
        motion_video_bytes=facts.motion_video_bytes if facts else None,
    )
    return metadata.with_capture(command.capture) if command.capture is not None else metadata


def _can_generate_media(kind: AssetKind) -> bool:
    return kind in {AssetKind.IMAGE, AssetKind.PDF, AssetKind.VIDEO}
