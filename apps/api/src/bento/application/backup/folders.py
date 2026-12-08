"""Worker work for folder sources: incremental scans, the upload batch loop, one-shot imports, Drive folders."""

from __future__ import annotations

import asyncio
from dataclasses import replace
from datetime import UTC, datetime
from pathlib import Path, PurePosixPath

from bento.application.backup.base import BackupServiceBase
from bento.application.backup.constants import (
    BACKUP_ROOT_FOLDER,
    BACKUP_UPLOAD_BATCH,
    MEDIA_SYNC_SOURCE_ID,
    STAGING_RETRY_SECONDS,
)
from bento.application.backup.models import ScanSummary
from bento.application.backup.rules import decide_file, folder_skip_reason, is_excluded
from bento.application.drive import CreateFolderCommand
from bento.application.ingestion.assets import UploadedAssetFile
from bento.application.work_budget import check_safe_boundary
from bento.domain.asset_sources import AssetSourceKind
from bento.domain.assets import AssetMode
from bento.domain.backup import BackupFile, BackupFileState, BackupPolicy, BackupSource, BackupSourceKind
from bento.domain.errors import DomainError
from bento.ports.backup import PathInfo, ScannedFile


class FolderBackupMixin(BackupServiceBase):
    async def scan_source(
        self,
        source_id: str,
        *,
        paths: tuple[str, ...] | None = None,
        retry_failed: bool = False,
        full: bool = False,
    ) -> ScanSummary:
        if (await self._policy.get()).effective_paused:
            return ScanSummary(skipped=True)
        if source_id == MEDIA_SYNC_SOURCE_ID:
            if self._media is None:
                return ScanSummary(skipped=True)
            return await self._scan_media(None, retry_failed=False, full=full)
        source = await self._sources.get(source_id)
        if source is None or not source.enabled:
            return ScanSummary(skipped=True)
        if source.kind == BackupSourceKind.MEDIA_STORE:
            return await self._scan_media(source, retry_failed=retry_failed, full=full)
        root = Path(source.path)
        try:
            info = await asyncio.to_thread(self._scanner.inspect, source.path)
        except ValueError:
            info = PathInfo(path=root, exists=False, is_dir=False, readable=False, is_root=False)
        if not (info.exists and info.is_dir and info.readable):
            await self._sources.save(replace(source, error_code="source_unavailable", updated_at=self._clock.now()))
            return ScanSummary(skipped=True)

        known = await self._files.snapshot(source_id)
        exclude = (self._data_dir.resolve(),)
        changed: list[BackupFile] = []
        vanished: list[str] = []
        vanished_prefixes: list[str] = []
        now = self._clock.now()

        def consider(item: ScannedFile) -> None:
            row = decide_file(
                source,
                known.get(item.relative_path),
                item,
                skip_reason=folder_skip_reason(source, item),
                retry_failed=retry_failed,
                now=now,
            )
            if row is not None:
                changed.append(row)

        if paths is None:
            scanned = sorted(
                await asyncio.to_thread(lambda: list(self._scanner.scan(root, exclude=exclude))),
                key=lambda item: (item.mtime_ns, item.relative_path),
                reverse=True,
            )
            for item in scanned:
                consider(item)
            seen = {item.relative_path for item in scanned}
            vanished = [relative for relative in known if relative not in seen]
        else:
            for absolute in paths:
                relative = self._scanner.relative(root, absolute)
                if relative is None or is_excluded(root / relative, exclude):
                    continue
                item = await asyncio.to_thread(self._scanner.stat, root, relative)
                if item is not None:
                    consider(item)
                elif await asyncio.to_thread(self._scanner.is_directory, root, relative):
                    for nested in await asyncio.to_thread(
                        lambda rel=relative: list(self._scanner.scan(root, start=rel, exclude=exclude))
                    ):
                        consider(nested)
                else:
                    vanished.append(relative)
                    vanished_prefixes.append(relative)

        if changed:
            await self._files.save_many(tuple(changed))
        removed = 0
        if vanished:
            removed = await self._files.delete_paths(source_id, tuple(vanished), prefixes=tuple(vanished_prefixes))
        source = replace(source, last_scan_at=now, error_code=None, updated_at=now)
        await self._sources.save(source)
        counts = await self._files.counts(source_id)
        if counts.get(BackupFileState.PENDING.value, 0) or counts.get(BackupFileState.UPLOADING.value, 0):
            await self.ensure_upload_job()
        else:
            await self._finish_one_shot(source, counts)
        return ScanSummary(queued=sum(1 for row in changed if row.state == BackupFileState.PENDING), removed=removed)

    async def upload_pending(self, *, limit: int = BACKUP_UPLOAD_BATCH) -> int:
        """Ingest a batch of pending files; re-enqueues itself while work remains."""
        if self._ingestion is None:
            raise RuntimeError("Backup ingestion is not configured")
        if (await self._policy.get()).effective_paused:
            return 0
        batch = await self._files.pending(limit=limit)
        sources = {source.id: source for source in await self._sources.list()}
        policy = await self._policy.get()
        processed = 0
        unsettled = 0
        failed = 0
        failed_sources: set[str] = set()
        touched: set[str] = set()
        staging_full = False
        for file in batch:
            source = sources.get(file.source_id)
            if source is None or not source.enabled:
                continue
            check_safe_boundary()  # bounded runs stop between files; the rest stays pending
            if await self._staging_full():
                staging_full = True
                break
            touched.add(source.id)
            outcome = await self._upload_one(source, file, policy)
            if outcome is None:
                unsettled += 1
                continue
            processed += 1
            if outcome == BackupFileState.FAILED:
                failed += 1
                failed_sources.add(source.id)
        for source_id in sorted(failed_sources):
            await self.park_failed_files(source_id)
        for source_id in sorted(touched):
            source = sources[source_id]
            if source.one_shot:
                await self._finish_one_shot(source, await self._files.counts(source_id))
        if batch and await self._files.pending(limit=1):
            if staging_full:
                delay = STAGING_RETRY_SECONDS
            else:
                delay = self._settle_seconds if unsettled and not processed else 0
            await self.ensure_upload_job(delay_seconds=delay)
        return processed

    async def _staging_full(self) -> bool:
        """Prepared originals wait in the local blob store until they reach Telegram: stop preparing more once they
        fill the staging budget (a share of free space), so a big first backup never copies the whole library.
        One file always fits when nothing is staged."""
        if self._staged is None or self._staging_budget is None:
            return False
        staged = await self._staged.staged_bytes()
        return staged > 0 and staged >= self._staging_budget()

    async def _finish_one_shot(self, source: BackupSource, counts: dict[str, int]) -> None:
        """A one-shot import is removed once scanned with nothing left to upload; failures keep it for retry."""
        if not source.one_shot or source.last_scan_at is None:
            return
        busy = sum(
            counts.get(state.value, 0)
            for state in (BackupFileState.PENDING, BackupFileState.UPLOADING, BackupFileState.FAILED)
        )
        if not busy:
            await self._sources.delete(source.id)

    async def _upload_one(self, source: BackupSource, file: BackupFile, policy: BackupPolicy) -> BackupFileState | None:
        """Resulting state, or None when the file is still being written and must wait."""
        assert self._ingestion is not None
        if source.kind == BackupSourceKind.MEDIA_STORE:
            return await self._upload_media(source, file, policy)
        root = Path(source.path)
        current = await asyncio.to_thread(self._scanner.stat, root, file.relative_path)
        if current is None:
            await self._files.delete_paths(source.id, (file.relative_path,))
            return BackupFileState.SKIPPED
        if self._wall_clock() - current.mtime_ns / 1_000_000_000 < self._settle_seconds:
            return None
        uploading = replace(
            file,
            size_bytes=current.size_bytes,
            mtime_ns=current.mtime_ns,
            state=BackupFileState.UPLOADING,
            error_code=None,
            updated_at=self._clock.now(),
        )
        await self._files.save_many((uploading,))
        relative = PurePosixPath(file.relative_path)
        try:
            known = None
            if self._assets is not None:
                sha256 = await asyncio.to_thread(self._scanner.sha256, root, file.relative_path)
                known = await self._assets.get_by_sha256_any(sha256)
            if known is not None:
                asset_id, sha256 = await self._link_known(known, AssetSourceKind.FOLDER_BACKUP, source)
            else:
                result = await self._ingestion.upload_file(
                    UploadedAssetFile(
                        source_path=root.joinpath(*relative.parts),
                        original_filename=relative.name,
                        allow_duplicate=True,
                        # Drive-mode files keep `Respaldo/<source>/<dirs>`; photos follow the date layout (AUTO).
                        folder_resolver=lambda mode: self._folder_for(source, relative.parent, mode),
                        file_mtime=datetime.fromtimestamp(current.mtime_ns / 1_000_000_000, tz=UTC),
                        source=await self._asset_source("", AssetSourceKind.FOLDER_BACKUP, source),
                        placement=None,
                    )
                )
                asset_id, sha256 = await self._ingested(result, AssetSourceKind.FOLDER_BACKUP, source)
        except DomainError as exc:
            await self._files.save_many((replace(uploading, state=BackupFileState.FAILED, error_code=exc.code[:64]),))
            return BackupFileState.FAILED
        except OSError:
            await self._files.save_many(
                (replace(uploading, state=BackupFileState.FAILED, error_code="source_unreadable"),)
            )
            return BackupFileState.FAILED
        # The row keeps the stat taken before ingestion, so a file edited meanwhile is picked up by the next scan.
        await self._files.save_many(
            (
                replace(
                    uploading,
                    state=BackupFileState.DONE,
                    sha256=sha256,
                    asset_id=asset_id,
                    updated_at=self._clock.now(),
                ),
            )
        )
        return BackupFileState.DONE

    async def _folder_for(self, source: BackupSource, relative_dir: PurePosixPath, mode: AssetMode) -> str | None:
        if mode == AssetMode.PHOTOS or self._folders is None or self._folder_creator is None:
            return None
        names = [BACKUP_ROOT_FOLDER, source.label, *(part for part in relative_dir.parts if part not in {"", "."})]
        parent_id: str | None = None
        for raw_name in names:
            name = raw_name.strip()[:255] or "_"
            existing = await self._folders.find_child(parent_id, name)
            if existing is None:
                existing = (
                    await self._folder_creator.create_folder(CreateFolderCommand(name=name, parent_id=parent_id))
                ).id
            parent_id = existing
        return parent_id
