# Peer Device Indexing Contract

Desktop devices may index assets synced from other devices using previews and enriched metadata, never originals, and
never Telegram-sourced files (Telegram API terms).

## Goals & Hard Invariants

1. **Telegram ToS compliance (fail-closed)**:
   - Local assets (`asset.origin is not None`): allowed **only** when `asset.origin is AssetOrigin.DEVICE` (`telegram_inbox` and `telegram_import` are NEVER allowed).
   - Remote/peer assets (`asset.origin is None`): allowed **only** when `index_peer_assets` is enabled (`False` on Android) **and** `asset_sources` for that asset contains at least one non-Telegram device source (`phone_folder`, `folder_backup`, `upload`, `share`). Assets with zero `asset_sources` or only `telegram` are ALWAYS skipped.
2. **Preview-only download guarantee (ZERO original downloads)**:
   - Peer image OCR (`origin is None`, `kind == AssetKind.IMAGE`) uses **`BlobKind.PREVIEW`** exclusively, materialized through `BlobSourceMaterializerPort` (cached LRU + lease).
   - If `BlobKind.PREVIEW` is missing (not synced yet or absent), peer OCR skips cleanly without error and NEVER falls back to `BlobKind.ORIGINAL`.
   - `TextExtractionService` (`text_extract`) and PDF OCR remain strictly local-device-only (`asset.origin is AssetOrigin.DEVICE`) so originals are never downloaded.
   - Peer embeddings (`SpaceEmbeddingProviderPort`) read SQLite text (`asset_text` / synced OCR) + enriched metadata: **0 blob downloads** in a text-only space.
   - When the active space supports images (the optional visual search `mmproj`), peer image embeddings also embed the **`BlobKind.PREVIEW`** pixels (thumbnail only when the asset has no preview), materialized through `BlobSourceMaterializerPort` exactly like peer OCR: never the original. A transient download error (`StorageUnavailableError`) re-raises for retry; any other fetch failure keeps the text chunks and skips the image vector.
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

## Shared Types & Ports

Paths are under `apps/engine/crates/`. Signatures keep the original Python notation; the Rust names mirror them
(the engine kept the module paths and names of the Python backend it was ported from).

### `bento-domain/src/indexing.rs`
- `PEER_INDEXABLE_SOURCE_KINDS: frozenset[AssetSourceKind]` = `{PHONE_FOLDER, FOLDER_BACKUP, UPLOAD, SHARE, TAKEOUT}`
- `can_index_asset(asset: Asset, source_kinds: Iterable[AssetSourceKind] = (), *, allow_peer_assets: bool = False) -> bool`
- `@dataclass(frozen=True, slots=True) class AssetIndexingMetadata`:
  - `folder_name: str | None = None`
  - `album_titles: tuple[str, ...] = ()`
  - `source_labels: tuple[str, ...] = ()`
  - `source_bucket_kinds: tuple[str, ...] = ()`
- `format_asset_metadata_text(asset: Asset, context: AssetIndexingMetadata | None = None) -> str`

### `bento-ports/src/indexing.rs`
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
- `live_index_peer_assets(settings: &Settings) -> LiveSetting<bool>` in `bento-infrastructure/src/settings.rs`.
- Migration `0012_peer_indexing_ocr_checked` (revises `0011_photo_backup`): creates device-local table `asset_ocr_checks(asset_id PK FK->assets.id ON DELETE CASCADE, checked_at)`. Never added to `bento-adapters/src/sync/mapping.rs`. (`purge_asset` in `sync/apply.rs` deletes its `asset_ocr_checks` row too.) The Rust engine applies it in `bento-adapters/src/db/migrations.rs` (`apply_0012`).

## Where it lives

- Domain and settings: `bento-domain/src/indexing.rs`, `bento-domain/src/settings_registry.rs`, `bento-infrastructure/src/settings.rs`, migration `0012_peer_indexing_ocr_checked` (`bento-adapters/src/db/migrations.rs`).
- Adapters: `bento-adapters/src/{repositories/asset_sources,ocr/sqlite_pages,embeddings/sqlite_text,sync/apply}.rs`.
- Application: `bento-application/src/indexing/{ocr,embedding,reindex,peer_sync}.rs`, `bento-application/src/smart_search/reembed.rs`.
- Wiring and HTTP: `bento-worker/src/{main,sync_loop}.rs`, `bento-http/src/routes_settings.rs`.
- Web: `apps/web/src/features/settings/SmartSearchSection.tsx` and the onboarding i18n dictionaries.
- Tests: the `mod tests` of `bento-domain/src/indexing.rs`, `bento-adapters/src/db/migrations_tests.rs`, `bento-application/src/indexing/{peer_ocr_embedding_tests,reindex_peer_tests}.rs`, `bento-application/src/smart_search/reembed_peer_tests.rs`, `bento-infrastructure/tests/sync_peer_indexing.rs`, `bento-http/tests/sync_peer_indexing_toggle.rs`, `apps/web/src/test/settings/smart-search-peer.test.tsx`.
