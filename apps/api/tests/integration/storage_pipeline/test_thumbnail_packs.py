"""End-to-end encrypted thumbnail pack (.tpack) build, sync, coalesced download, and slice serving."""

from __future__ import annotations

import asyncio
import json
from pathlib import Path

from PIL import Image
from sqlalchemy import select
from tests.integration.storage_pipeline.support import (
    RemoteSwitch,
    migrated_data_dir,
    pipeline_for,
    run,
    vault_remote_store,
)

from bento.adapters.db.engine import session_scope
from bento.adapters.db.models import BlobRefModel, SyncStateModel, ThumbnailPackEntryModel, ThumbnailPackModel
from bento.adapters.media import LocalMediaGenerator, SQLiteThumbnailCatalog
from bento.adapters.repositories.photo_details import SQLitePhotoDetails
from bento.adapters.sync import SQLiteSyncApplier, SQLiteSyncOutbox, install_change_capture
from bento.application.ingestion import UploadedAssetFile
from bento.application.media import MediaProcessingService
from bento.domain.storage import BlobKind, BlobRef


class CountingRemoteStore:
    """Wraps a real `TelegramVaultBlobStore` (over fake Telegram) and counts `download` calls."""

    def __init__(self, inner) -> None:  # type: ignore[no-untyped-def]
        self._inner = inner
        self.download_calls = 0

    def __getattr__(self, name: str):  # type: ignore[no-untyped-def]
        return getattr(self._inner, name)

    async def download(self, blob_ref: BlobRef, destination_path: Path | str) -> Path:
        self.download_calls += 1
        return await self._inner.download(blob_ref, destination_path)


def test_pack_build_sync_coalesced_single_download_and_slice_serving(tmp_path: Path) -> None:
    async def scenario() -> None:
        raw_store = await vault_remote_store(tmp_path)
        store_a = CountingRemoteStore(raw_store)
        data_a = migrated_data_dir(tmp_path / "device_a")
        components_a = pipeline_for(data_a, RemoteSwitch(store_a))
        install_change_capture(components_a.session_factory)
        with session_scope(components_a.session_factory) as session:
            session.add(
                SyncStateModel(
                    key="capture",
                    value=json.dumps({"vault_id": "vlt_pack", "device_id": "dev_a"}),
                    updated_at=components_a.clock.now(),
                )
            )

        media_a = MediaProcessingService(
            assets=components_a.assets,
            blob_refs=components_a.blob_refs,
            thumbnails=SQLiteThumbnailCatalog(
                components_a.session_factory, components_a.clock, components_a.blob_refs
            ),
            blob_store=components_a.local_store,
            materializer=components_a.materializer,
            generator=LocalMediaGenerator(data_a / "cache" / "gen"),
            manifest=components_a.manifest,
            clock=components_a.clock,
            remote_uploads=components_a.pipeline,
        )

        asset_ids: list[str] = []
        for idx in range(12):
            src = tmp_path / "incoming" / f"photo-{idx:02d}.jpg"
            src.parent.mkdir(parents=True, exist_ok=True)
            Image.new("RGB", (600, 450), (idx * 20 % 255, 110, 210)).save(src, format="JPEG", quality=90)
            uploaded = await components_a.ingestion.upload_file(
                UploadedAssetFile(source_path=src, original_filename=src.name)
            )
            await media_a.process_asset_media(uploaded.asset.id)
            asset_ids.append(uploaded.asset.id)

        packs_created = await components_a.pack_builder.pack_pending(force=True)
        assert packs_created == 1

        with session_scope(components_a.session_factory) as session:
            [pack_row] = list(session.scalars(select(ThumbnailPackModel)))
            assert pack_row.entry_count == 12
            pack_blob = session.get(BlobRefModel, pack_row.blob_ref_id)
            assert pack_blob is not None and pack_blob.kind == BlobKind.THUMBNAIL_PACK.value
            assert len(list(session.scalars(select(ThumbnailPackEntryModel)))) == 12

        # Collect synced ops from device A and apply them on a cold device B.
        outbox_a = SQLiteSyncOutbox(components_a.session_factory)
        entries_a = await outbox_a.pending(limit=1000)
        ops_a = tuple(item.operation for item in entries_a)
        assert any(op.entity.value == "thumbnail_pack" for op in ops_a)

        store_b = CountingRemoteStore(raw_store)
        data_b = migrated_data_dir(tmp_path / "device_b")
        components_b = pipeline_for(data_b, RemoteSwitch(store_b))
        applier_b = SQLiteSyncApplier(components_b.session_factory)
        await applier_b.apply_batch("batch_pack_1", 1, ops_a, sender="dev_a")

        # Device B reports non-null thumbnail_etag for all 12 assets from the pack alone.
        details_b = SQLitePhotoDetails(components_b.session_factory).details(asset_ids)
        assert all(details_b[asset_id].thumbnail_etag is not None for asset_id in asset_ids)

        # All 12 concurrent grid reads coalesce into ONE remote download and do not inflate TransferTracker.
        results = await asyncio.gather(*(components_b.pack_reader.read_thumbnail(aid) for aid in asset_ids))
        assert store_b.download_calls == 1
        assert components_b.content.tracker.snapshot().active == 0
        assert all(item is not None and len(item.data) > 20 and item.mime_type == "image/webp" for item in results)

        # Subsequent read hits the local cached .tpack slice with ZERO remote downloads.
        again = await components_b.pack_reader.read_thumbnail(asset_ids[0])
        assert again is not None and again.data == results[0].data  # type: ignore[union-attr]
        assert store_b.download_calls == 1

        # Cold device C prefetches the newest pack in 1 call before any grid request arrives.
        store_c = CountingRemoteStore(raw_store)
        data_c = migrated_data_dir(tmp_path / "device_c")
        components_c = pipeline_for(data_c, RemoteSwitch(store_c))
        await SQLiteSyncApplier(components_c.session_factory).apply_batch("batch_pack_1", 1, ops_a, sender="dev_a")
        assert await components_c.pack_reader.prefetch_newest() == 1
        assert store_c.download_calls == 1
        hit = await components_c.pack_reader.read_thumbnail(asset_ids[-1])
        assert hit is not None and store_c.download_calls == 1

    run(scenario())
