# Peer Device Indexing Contract (Option 1: Previews + Enriched Metadata)

Status: active implementation contract. Supersedes the blanket "peer assets are never indexed locally" assumption while **preserving** the strict Telegram API terms prohibition on Telegram-sourced files.

## Goals & Hard Invariants

1. **Telegram ToS compliance (fail-closed)**:
   - Local assets (`asset.origin is not None`): allowed **only** when `asset.origin is AssetOrigin.DEVICE` (`telegram_inbox` and `telegram_import` are NEVER allowed).
   - Remote/peer assets (`asset.origin is None`): allowed **only** when `index_peer_assets` is enabled (`False` on Android) **and** `asset_sources` for that asset contains at least one non-Telegram device source (`phone_folder`, `folder_backup`, `upload`, `share`). Assets with zero `asset_sources` or only `telegram` are ALWAYS skipped.
2. **Preview-only download guarantee (ZERO original downloads)**:
   - Peer image OCR (`origin is None`, `kind == AssetKind.IMAGE`) uses **`BlobKind.PREVIEW`** exclusively, materialized through `BlobSourceMaterializerPort` (cached LRU + lease).
   - If `BlobKind.PREVIEW` is missing (not synced yet or absent), peer OCR skips cleanly without error and NEVER falls back to `BlobKind.ORIGINAL`.
   - `TextExtractionService` (`text_extract`) and PDF OCR remain strictly local-device-only (`asset.origin is AssetOrigin.DEVICE`) so originals are never downloaded.
   - Peer embeddings (`SpaceEmbeddingProviderPort`) read SQLite text (`asset_text` / synced OCR) + enriched metadata only: **0 blob downloads**.
3. **No duplicate OCR / no multi-desktop ping-pong**:
   - An asset's OCR is considered already completed if ANY of:
     - `asset_ocr_checks` (`AssetOCRCheckModel`, migration `0012_peer_indexing_ocr_checked`, device-local, never synced) has a row for `asset_id`, OR
     - `sync_field_clocks` has `(entity='asset_index', entity_id=asset_id, field='ocr_text')` (peer already published OCR, even empty `""`), OR
     - `ocr_blocks` has at least one row for `asset_id`.
   - Peer OCR skips completed assets with 0 preview downloads.
   - When desktop OCR finishes on any asset (even 0 blocks), it marks `ocr_checked_at`, publishes `asset_index.ocr_text`, and—if non-empty text was extracted and embeddings are enabled—queues a deduplicated `JobType.EMBEDDING` job.
   - Transient download errors (`StorageUnavailableError`) on peer assets (`asset.origin is None`) re-raise for retry WITHOUT flipping `processing_state` to `FAILED_PARTIAL`.
4. **Enriched photo/asset metadata for embeddings**:
   - `format_asset_metadata_text(asset, context)` includes filename, original filename (if different), capture date (`taken_local` / `taken_at`), `media_subtype`, `camera_make` / `camera_model`, folder name, album titles, source labels/bucket kinds (e.g. "Screenshots", "WhatsApp Images"), compact EXIF values, and MIME type.

## Shared Types & Ports (Wave 0 — locked)

### `bento/domain/indexing.py`
- `PEER_INDEXABLE_SOURCE_KINDS: frozenset[AssetSourceKind]` = `{PHONE_FOLDER, FOLDER_BACKUP, UPLOAD, SHARE}`
- `can_index_asset(asset: Asset, source_kinds: Iterable[AssetSourceKind] = (), *, allow_peer_assets: bool = False) -> bool`
- `@dataclass(frozen=True, slots=True) class AssetIndexingMetadata`:
  - `folder_name: str | None = None`
  - `album_titles: tuple[str, ...] = ()`
  - `source_labels: tuple[str, ...] = ()`
  - `source_bucket_kinds: tuple[str, ...] = ()`
- `format_asset_metadata_text(asset: Asset, context: AssetIndexingMetadata | None = None) -> str`

### `bento/ports/indexing.py`
- `AssetSourceKindsPort`:
  - `async def kinds_for_assets(self, asset_ids: Sequence[str]) -> dict[str, frozenset[AssetSourceKind]]: ...`
- `OCRCompletionPort`:
  - `async def has_ocr_completed(self, asset_id: str) -> bool: ...`
  - `async def assets_with_ocr_completed(self, asset_ids: Sequence[str]) -> frozenset[str]: ...`
  - `async def mark_ocr_checked(self, asset_id: str, at: datetime) -> None: ...`
- `EmbeddingMetadataContextPort`:
  - `async def metadata_context_for_asset(self, asset_id: str) -> AssetIndexingMetadata: ...`
- `SyncIndexTriggerPort`:
  - `async def on_batch_applied(self, *, touched_assets: frozenset[str], preview_assets: frozenset[str], text_updated_assets: frozenset[str], embedded_assets: frozenset[str]) -> None: ...`
  - `async def on_snapshot_applied(self) -> None: ...`

### Settings & Migration
- `index_peer_assets`: `Type.BOOLEAN`, default `True`, group `"ai"`, `apply=Apply.LIVE`, env alias `BENTO_INDEX_PEER_ASSETS`.
- `PLATFORM_DEFAULTS["android"]["index_peer_assets"] = False`.
- `is_hidden("index_peer_assets", "android") == True`.
- `live_index_peer_assets(settings: Settings) -> Callable[[], bool]` in `bento/infrastructure/settings.py`.
- Migration `0012_peer_indexing_ocr_checked` (revises `0011_photo_backup`): creates device-local table `asset_ocr_checks(asset_id PK FK->assets.id ON DELETE CASCADE, checked_at)`. Never added to `adapters/sync/mapping.py`. (`_purge_asset` in `apply.py` deletes `AssetOCRCheckModel` too.)

## Wave Ownership Map (Disjoint File Ownership)

### Wave 1 — Backend Adapters & Application Indexing Services (parallel, 5 agents)
1. `adapters-indexing`:
   - `apps/api/src/bento/adapters/repositories/asset_sources.py` (add `kinds_for_assets`)
   - `apps/api/src/bento/adapters/ocr/sqlite_pages.py` (add `SQLiteOCRCompletionStore`)
   - `apps/api/src/bento/adapters/ocr/__init__.py` (export `SQLiteOCRCompletionStore`)
   - `apps/api/src/bento/adapters/embeddings/sqlite_text.py` (add `SQLiteEmbeddingMetadataContext`)
   - `apps/api/src/bento/adapters/embeddings/__init__.py` (export `SQLiteEmbeddingMetadataContext`)
2. `service-ocr`:
   - `apps/api/src/bento/application/indexing/ocr.py`
3. `service-embedding`:
   - `apps/api/src/bento/application/indexing/embedding.py`
4. `service-reindex-reembed`:
   - `apps/api/src/bento/application/indexing/reindex.py`
   - `apps/api/src/bento/application/smart_search/reembed.py`
5. `service-peer-sync-trigger`:
   - `apps/api/src/bento/application/indexing/peer_sync.py` (new: `SyncPeerIndexingTrigger`)

### Wave 2 — Sync Applier, Worker Wiring, HTTP Backfill, Web UI & i18n (parallel, 5 agents)
1. `sync-applier`:
   - `apps/api/src/bento/adapters/sync/apply.py`
   - `apps/api/src/bento/adapters/sync/__init__.py`
2. `worker-wiring`:
   - `apps/api/src/bento/interfaces/worker/main.py`
   - `apps/api/src/bento/interfaces/worker/sync_loop.py`
3. `http-settings-backfill`:
   - `apps/api/src/bento/interfaces/http/routes_settings.py`
4. `web-smart-search-ui`:
   - `apps/web/src/features/settings/SmartSearchSection.tsx`
5. `web-i18n`:
   - `apps/web/src/i18n/es/onboarding.ts`
   - `apps/web/src/i18n/en/onboarding.ts`

### Wave 3 — Tests (parallel, 5 agents)
1. `tests-domain-migration`:
   - `apps/api/tests/unit/test_peer_indexing_domain.py`
   - `apps/api/tests/integration/migrations/test_migration_0012.py`
2. `tests-ocr-embedding`:
   - `apps/api/tests/unit/indexing/test_peer_ocr_and_embedding.py`
3. `tests-reindex-reembed`:
   - `apps/api/tests/unit/search/test_peer_reindex_reembed.py`
4. `tests-sync-e2e`:
   - `apps/api/tests/integration/sync/test_peer_indexing_e2e.py`
5. `tests-web-ui`:
   - `apps/web/src/test/settings/smart-search-peer.test.tsx`
