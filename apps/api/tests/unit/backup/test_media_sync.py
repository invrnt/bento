"""Phone backup through `BackupService` with in-memory ports: classification, camera auto, start point,
videos, incremental generation diff with full reconcile, single-read dedupe, and D4 edits."""

from __future__ import annotations

import asyncio
import hashlib
import io
from dataclasses import dataclass, field, replace
from datetime import UTC, datetime, timedelta
from pathlib import Path
from types import SimpleNamespace
from typing import Any, BinaryIO

from bento.adapters.android.media_store import CAMERA_PLACEHOLDER_PATH, BridgeMediaLibrary, MediaStoreSuggestions
from bento.application.backup import MEDIA_SYNC_SOURCE_ID, SKIP_BEFORE_SINCE, SKIP_VIDEOS, BackupService
from bento.application.upload import UploadAssetResult
from bento.domain.asset_sources import AssetSource, AssetSourceKind
from bento.domain.backup import (
    BackupFile,
    BackupFileState,
    BackupPolicy,
    BackupSource,
    MediaAccess,
    MediaBucket,
    MediaItem,
)
from bento.domain.media_buckets import BucketKind
from bento.domain.photo_layout import Placement
from bento.ports.backup import MediaChanges, MediaReconcileState

NOW = datetime(2026, 11, 29, 12, tzinfo=UTC)


class Clock:
    def __init__(self) -> None:
        self.value = NOW

    def now(self) -> datetime:
        return self.value


class Sources:
    def __init__(self) -> None:
        self.items: dict[str, BackupSource] = {}

    async def list(self) -> tuple[BackupSource, ...]:
        return tuple(sorted(self.items.values(), key=lambda s: s.id))

    async def get(self, source_id: str) -> BackupSource | None:
        return self.items.get(source_id)

    async def save(self, source: BackupSource) -> None:
        self.items[source.id] = source

    async def delete(self, source_id: str) -> None:
        self.items.pop(source_id, None)


class Files:
    def __init__(self) -> None:
        self.rows: dict[tuple[str, str], BackupFile] = {}

    async def pending(self, *, limit: int = 50) -> tuple[BackupFile, ...]:
        rows = [r for r in self.rows.values() if r.state in (BackupFileState.PENDING, BackupFileState.UPLOADING)]
        return tuple(rows[:limit])

    async def counts(self, source_id: str) -> dict[str, int]:
        result = {state.value: 0 for state in BackupFileState}
        for row in self.rows.values():
            if row.source_id == source_id:
                result[row.state.value] += 1
        result["bytes_pending"] = 0
        return result

    async def snapshot(self, source_id: str) -> dict[str, BackupFile]:
        return {r.relative_path: r for r in self.rows.values() if r.source_id == source_id}

    async def save_many(self, files: tuple[BackupFile, ...]) -> None:
        for row in files:
            self.rows[(row.source_id, row.relative_path)] = row

    async def delete_paths(
        self, source_id: str, relative_paths: tuple[str, ...], *, prefixes: tuple[str, ...] = ()
    ) -> int:
        doomed = [key for key in self.rows if key[0] == source_id and key[1] in relative_paths]
        for key in doomed:
            del self.rows[key]
        return len(doomed)

    async def by_source_keys(self, source_ids: tuple[str, ...], keys: tuple[str, ...]) -> tuple[BackupFile, ...]:
        return tuple(r for r in self.rows.values() if r.source_id in source_ids and r.source_key in keys)

    async def delete_source_keys(self, source_ids: tuple[str, ...], keys: tuple[str, ...]) -> int:
        doomed = [
            key
            for key, r in self.rows.items()
            if r.source_id in source_ids and r.source_key in keys and r.state != BackupFileState.FREED
        ]
        for key in doomed:
            del self.rows[key]
        return len(doomed)

    async def requeue_failed(self, source_id: str, at: datetime) -> int:
        count = 0
        for key, row in list(self.rows.items()):
            if row.source_id == source_id and row.state == BackupFileState.FAILED:
                self.rows[key] = replace(row, state=BackupFileState.PENDING, error_code=None, updated_at=at)
                count += 1
        return count

    def by_key(self) -> dict[str, BackupFile]:
        return {r.source_key or "": r for r in self.rows.values()}


class Policy:
    def __init__(self) -> None:
        self.value = BackupPolicy()

    async def get(self) -> BackupPolicy:
        return self.value

    async def save(self, policy: BackupPolicy) -> None:
        self.value = policy


class Jobs:
    def __init__(self) -> None:
        self.enqueued: list[dict[str, Any]] = []

    async def enqueue(self, *, type: Any, priority: int, payload: dict[str, Any], max_attempts: int = 3) -> Any:
        self.enqueued.append({"type": type.value, **payload})
        return SimpleNamespace()

    async def save(self, job: Any) -> None:
        return None


class JobState:
    async def has_waiting(self, type: Any, *, source_id: str | None = None) -> bool:
        return False

    async def has_parked_retry(self, source_id: str) -> bool:
        return True

    async def scanning_source_ids(self) -> set[str]:
        return set()


class Cursor:
    def __init__(self) -> None:
        self.row: tuple[str, int] | None = None
        self.state = MediaReconcileState(last_full_at=None, access=None)

    async def get(self) -> tuple[str, int] | None:
        return self.row

    async def save(self, volume: str, generation: int, at: datetime) -> None:
        self.row = (volume, generation)

    async def clear(self) -> None:
        self.row = None

    async def reconcile_state(self) -> MediaReconcileState:
        return self.state

    async def mark_reconciled(self, at: datetime, access: str) -> None:
        self.state = MediaReconcileState(last_full_at=at, access=access)


@dataclass
class Library:
    """MediaLibraryPort over in-memory items; `media_changes` pages by generation like the Kotlin bridge."""

    buckets_meta: dict[str, tuple[str, str]] = field(default_factory=dict)
    items: dict[str, tuple[MediaItem, bytes]] = field(default_factory=dict)
    volume: str = "v1"
    generation: int = 0
    calls: list[str] = field(default_factory=list)
    access_state: MediaAccess = field(default_factory=lambda: MediaAccess(full=True, partial=False, location=True))

    def add(self, bucket: str, name: str, content: bytes, *, mime: str = "image/jpeg", taken_ms: int = 1_000) -> str:
        self.generation += 1
        media_id = str(100 + len(self.items) + 1)
        item = MediaItem(
            media_id=media_id,
            uri=f"content://media/external/images/media/{media_id}",
            bucket_id=bucket,
            display_name=name,
            mime_type=mime,
            size_bytes=len(content),
            generation=self.generation,
            date_taken_ms=taken_ms,
            relative_path=self.buckets_meta[bucket][1],
        )
        self.items[media_id] = (item, content)
        return media_id

    def edit(self, media_id: str, content: bytes) -> None:
        self.generation += 1
        item, _ = self.items[media_id]
        self.items[media_id] = (replace(item, generation=self.generation, size_bytes=len(content)), content)

    def access(self) -> MediaAccess:
        return self.access_state

    def buckets(self) -> tuple[MediaBucket, ...]:
        self.calls.append("buckets")
        return tuple(
            MediaBucket(
                bucket_id=bucket_id,
                name=name,
                relative_path=path,
                count=sum(1 for item, _ in self.items.values() if item.bucket_id == bucket_id),
                size_bytes=sum(len(c) for item, c in self.items.values() if item.bucket_id == bucket_id),
            )
            for bucket_id, (name, path) in self.buckets_meta.items()
        )

    def scan(self, bucket_id: str) -> Any:
        self.calls.append(f"scan:{bucket_id}")
        return iter([item for item, _ in self.items.values() if item.bucket_id == bucket_id])

    def changes(self, since_generation: int) -> MediaChanges:
        self.calls.append(f"changes:{since_generation}")
        changed = sorted(
            (item for item, _ in self.items.values() if item.generation > since_generation), key=lambda i: i.generation
        )
        page = tuple(changed[:2])
        top = max((item.generation for item in page), default=since_generation)
        return MediaChanges(generation=top, volume_version=self.volume, items=page)

    def existing(self, media_ids: tuple[str, ...]) -> frozenset[str]:
        return frozenset(media_id for media_id in media_ids if media_id in self.items)

    def open(self, item: MediaItem, *, require_original: bool) -> BinaryIO:
        self.calls.append(f"open:{item.media_id}")
        return io.BytesIO(self.items[item.media_id][1])


class Staging:
    def __init__(self, root: Path) -> None:
        self.root = root

    def stage_hashing(self, stream: BinaryIO, filename: str) -> tuple[Path, str]:
        data = stream.read()
        path = self.root / f"staged-{filename}"
        path.write_bytes(data)
        return path, hashlib.sha256(data).hexdigest()


async def _phone_device_id() -> str:
    return "dev_phone"


def _asset(asset_id: str, sha256: str, *, deleted: bool = False) -> Any:
    return SimpleNamespace(id=asset_id, is_deleted=deleted, metadata=SimpleNamespace(sha256=sha256))


class Assets:
    def __init__(self) -> None:
        self.by_id: dict[str, Any] = {}

    async def get(self, asset_id: str) -> Any:
        return self.by_id.get(asset_id)

    async def get_by_sha256_any(self, sha256: str) -> Any:
        matches = [a for a in self.by_id.values() if a.metadata.sha256 == sha256]
        return next((a for a in matches if not a.is_deleted), matches[0] if matches else None)


class Ingestion:
    def __init__(self, assets: Assets) -> None:
        self.assets = assets
        self.files: list[Any] = []

    async def upload_file(self, file: Any) -> UploadAssetResult:
        self.files.append(file)
        sha = hashlib.sha256(Path(file.source_path).read_bytes()).hexdigest()
        asset = _asset(f"asset_{len(self.files)}", sha)
        self.assets.by_id[asset.id] = asset
        return UploadAssetResult(asset=asset, blob_ref=None, duplicate=False)


class AssetSources:
    def __init__(self) -> None:
        self.added: list[AssetSource] = []

    async def add(self, source: AssetSource) -> None:
        self.added.append(source)


class Versions:
    def __init__(self, assets: Assets) -> None:
        self.assets = assets
        self.calls: list[tuple[str, str]] = []

    async def replace_with_edit(self, old: Any, new: Any) -> Any:
        self.calls.append((old.id, new.id))
        self.assets.by_id[old.id] = _asset(old.id, old.metadata.sha256, deleted=True)
        return new


@dataclass
class World:
    service: BackupService
    library: Library
    files: Files
    sources: Sources
    policy: Policy
    cursor: Cursor
    clock: Clock
    assets: Assets
    ingestion: Ingestion
    asset_sources: AssetSources
    versions: Versions
    jobs: Jobs


def _world(tmp_path: Path) -> World:
    library = Library()
    library.buckets_meta = {
        "cam": ("Camera", "DCIM/Camera/"),
        "wa": ("WhatsApp Images", "Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Images/"),
    }
    sources, files, policy, cursor, clock = Sources(), Files(), Policy(), Cursor(), Clock()
    assets = Assets()
    ingestion = Ingestion(assets)
    asset_sources = AssetSources()
    versions = Versions(assets)
    jobs = Jobs()
    counter = iter(range(1, 1000))
    service = BackupService(
        sources=sources,
        files=files,
        policy=policy,
        suggestions=MediaStoreSuggestions(library),  # type: ignore[arg-type]
        scanner=None,  # type: ignore[arg-type]
        jobs=jobs,  # type: ignore[arg-type]
        job_state=JobState(),
        clock=clock,
        data_dir=tmp_path,
        new_id=lambda: f"bsrc_{next(counter)}",
        ingestion=ingestion,
        media=library,
        media_staging=Staging(tmp_path),
        media_cursor=cursor,
        assets=assets,  # type: ignore[arg-type]
        asset_sources=asset_sources,  # type: ignore[arg-type]
        versions=versions,  # type: ignore[arg-type]
        device_id=_phone_device_id,
    )
    return World(
        service, library, files, sources, policy, cursor, clock, assets, ingestion, asset_sources, versions, jobs
    )


def test_camera_auto_creates_the_camera_source_and_backs_it_up_into_the_photo_layout(tmp_path: Path) -> None:
    w = _world(tmp_path)
    cam = w.library.add("cam", "PXL_1.jpg", b"one")
    w.library.add("wa", "IMG-WA1.jpg", b"meme")

    async def run() -> None:
        summary = await w.service.scan_source(MEDIA_SYNC_SOURCE_ID)
        assert summary.full and summary.queued == 1
        (source,) = await w.sources.list()
        assert (source.bucket_id, source.bucket_kind, source.label) == ("cam", BucketKind.CAMERA, "Camera")
        assert await w.service.upload_pending() == 1

    asyncio.run(run())
    (uploaded,) = w.ingestion.files
    assert uploaded.placement == Placement.AUTO and uploaded.folder_resolver is None
    assert uploaded.mediastore_taken_ms == 1_000
    assert uploaded.source.kind == AssetSourceKind.PHONE_FOLDER and uploaded.source.bucket_kind == BucketKind.CAMERA
    assert w.files.by_key()[cam].state == BackupFileState.DONE
    assert w.library.calls.count(f"open:{cam}") == 1  # single read: hashed while staged
    assert not list(tmp_path.glob("staged-*"))


def test_sync_scan_is_watched_only_while_camera_auto_has_no_phone_source(tmp_path: Path) -> None:
    w = _world(tmp_path)

    async def run() -> None:
        assert await w.service.media_sync_watch_needed()  # empty roll: watch for the first camera photo
        w.library.add("cam", "PXL_1.jpg", b"one")
        await w.service.scan_source(MEDIA_SYNC_SOURCE_ID)
        assert not await w.service.media_sync_watch_needed()  # the camera source is watched from now on

    asyncio.run(run())
    other = _world(tmp_path / "off")
    other.policy.value = BackupPolicy(camera_auto=False, include_videos=False)
    assert not asyncio.run(other.service.media_sync_watch_needed())


def test_incremental_scans_use_the_generation_cursor_and_full_reconcile_every_12_hours(tmp_path: Path) -> None:
    w = _world(tmp_path)
    w.library.add("cam", "a.jpg", b"a")

    async def run() -> None:
        await w.service.scan_source(MEDIA_SYNC_SOURCE_ID)
        assert w.cursor.row == ("v1", 1)
        w.library.calls.clear()
        for index in range(3):
            w.library.add("cam", f"n{index}.jpg", f"n{index}".encode())
        summary = await w.service.scan_source(MEDIA_SYNC_SOURCE_ID)
        assert not summary.full and summary.queued == 3
        assert not any(call.startswith("scan:") or call == "buckets" for call in w.library.calls)
        assert w.cursor.row == ("v1", 4)

        w.clock.value = NOW + timedelta(hours=12)
        assert (await w.service.scan_source(MEDIA_SYNC_SOURCE_ID)).full
        w.library.volume = "v2"
        assert (await w.service.scan_source(MEDIA_SYNC_SOURCE_ID)).full
        w.library.access_state = MediaAccess(full=False, partial=True, location=False)
        assert (await w.service.scan_source(MEDIA_SYNC_SOURCE_ID)).full
        assert not (await w.service.scan_source(MEDIA_SYNC_SOURCE_ID)).full

    asyncio.run(run())


def test_since_and_videos_record_skips_and_videos_come_back_when_turned_on(tmp_path: Path) -> None:
    w = _world(tmp_path)
    w.policy.value = BackupPolicy(camera_auto=False, include_videos=False)
    old = w.library.add("wa", "old.jpg", b"old", taken_ms=1_000)
    new = w.library.add("wa", "new.jpg", b"new", taken_ms=5_000)
    clip = w.library.add("wa", "clip.mp4", b"clip", mime="video/mp4", taken_ms=6_000)

    async def run() -> None:
        source = await w.service.add_media_source("wa", since_ms=3_000)
        assert source.bucket_kind == BucketKind.MESSAGING
        await w.service.scan_source(source.id)
        rows = w.files.by_key()
        assert (rows[old].state, rows[old].error_code) == (BackupFileState.SKIPPED, SKIP_BEFORE_SINCE)
        assert (rows[clip].state, rows[clip].error_code) == (BackupFileState.SKIPPED, SKIP_VIDEOS)
        assert rows[new].state == BackupFileState.PENDING
        progress = await w.service.get_source(source.id)
        assert (progress.files_total, progress.files_pending) == (1, 1)

        await w.service.update_policy(include_videos=True)
        assert w.cursor.row is None
        await w.service.scan_source(source.id)
        assert w.files.by_key()[clip].state == BackupFileState.PENDING
        assert w.files.by_key()[old].state == BackupFileState.SKIPPED

    asyncio.run(run())


def test_known_bytes_are_linked_live_gets_a_source_trashed_stays_trashed(tmp_path: Path) -> None:
    w = _world(tmp_path)
    live = w.library.add("cam", "live.jpg", b"live")
    trashed = w.library.add("cam", "trashed.jpg", b"trashed")
    w.assets.by_id["asset_live"] = _asset("asset_live", hashlib.sha256(b"live").hexdigest())
    w.assets.by_id["asset_trash"] = _asset("asset_trash", hashlib.sha256(b"trashed").hexdigest(), deleted=True)

    async def run() -> None:
        await w.service.scan_source(MEDIA_SYNC_SOURCE_ID)
        assert await w.service.upload_pending() == 2

    asyncio.run(run())
    assert w.ingestion.files == []
    rows = w.files.by_key()
    assert (rows[live].asset_id, rows[trashed].asset_id) == ("asset_live", "asset_trash")
    assert [(s.asset_id, s.device_id, s.kind, s.label) for s in w.asset_sources.added] == [
        ("asset_live", "dev_phone", AssetSourceKind.PHONE_FOLDER, "Camera")
    ]
    assert w.assets.by_id["asset_trash"].is_deleted


def test_in_place_phone_edit_replaces_the_previous_asset(tmp_path: Path) -> None:
    w = _world(tmp_path)
    photo = w.library.add("cam", "IMG_1.jpg", b"original")

    async def run() -> None:
        await w.service.scan_source(MEDIA_SYNC_SOURCE_ID)
        await w.service.upload_pending()
        first = w.files.by_key()[photo].asset_id
        w.library.edit(photo, b"edited")
        assert (await w.service.scan_source(MEDIA_SYNC_SOURCE_ID)).queued == 1
        await w.service.upload_pending()
        second = w.files.by_key()[photo].asset_id
        assert first != second
        assert w.versions.calls == [(first, second)]

    asyncio.run(run())


def test_suggestions_classify_recommend_camera_and_keep_an_empty_camera_row(tmp_path: Path) -> None:
    w = _world(tmp_path)
    w.library.buckets_meta["shots"] = ("Screenshots", "Pictures/Screenshots/")
    w.library.add("wa", "a.jpg", b"a")
    w.library.add("shots", "s.png", b"s")

    async def run() -> None:
        items = await w.service.suggestions()
        assert [(i.path, i.bucket_kind, i.recommended, i.count) for i in items] == [
            ("media_store:cam", BucketKind.CAMERA, True, 0),
            ("media_store:shots", BucketKind.SCREENSHOTS, False, 1),
            ("media_store:wa", BucketKind.MESSAGING, False, 1),
        ]

    asyncio.run(run())

    no_camera = Library(buckets_meta={"wa": ("WhatsApp Images", "WhatsApp/Media/WhatsApp Images/")})
    no_camera.add("wa", "a.jpg", b"a")
    placeholder = MediaStoreSuggestions(no_camera).suggestions()[0]  # type: ignore[arg-type]
    assert (placeholder.path, placeholder.bucket_id, placeholder.recommended) == (CAMERA_PLACEHOLDER_PATH, None, True)


def test_bridge_library_reads_media_changes_and_bucket_sizes() -> None:
    import json

    class Bridge:
        def buckets(self) -> str:
            return json.dumps(
                [
                    {
                        "bucket_id": "cam",
                        "name": "Camera",
                        "relative_path": "DCIM/Camera/",
                        "count": 2,
                        "video_count": 0,
                        "size_bytes": 99,
                    }
                ]
            )

        def media_changes(self, since: int) -> str:
            assert since == 7
            item = {
                "media_id": 9,
                "uri": "content://media/external/images/media/9",
                "bucket_id": "cam",
                "generation": 8,
            }
            return json.dumps({"generation": 8, "volume_version": "abc", "items": [item], "deleted_ids": []})

    library = BridgeMediaLibrary(Bridge())
    assert library.buckets()[0].size_bytes == 99
    page = library.changes(7)
    assert (page.generation, page.volume_version, [i.media_id for i in page.items]) == (8, "abc", ["9"])
