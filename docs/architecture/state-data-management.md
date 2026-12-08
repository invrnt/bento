# State And Data Management

## SQLite Source Of Truth

Core tables (the full schema is in `apps/api/migrations`):

- `assets`
- `folders`
- `albums`
- `album_assets`
- `blob_refs`
- `thumbnails`
- `asset_text`
- `asset_embeddings`
- `pdf_pages`
- `ocr_blocks`
- `jobs`
- `manifest_events`
- `settings`
- `sync_outbox`, `sync_state`, `sync_field_clocks`, `sync_applied_batches`, `sync_purged` (replication, see
  [`telegram-first.md`](telegram-first.md))
- `blob_parts`, `upload_sessions`, `thumbnail_packs`, `thumbnail_pack_entries`

Use SQLAlchemy 2 models and Alembic migrations. Keep DB models in adapters/infrastructure; do not expose them as domain entities.

## Processing States

Assets move through these states:

- `created`
- `blob_stored`
- `metadata_extracted`
- `thumbnail_pending`
- `thumbnail_ready`
- `ocr_pending`
- `ocr_ready`
- `embedding_pending`
- `embedding_ready`
- `indexed`
- `failed_partial`
- `failed`

Partial failures must preserve usable asset access whenever the original blob is stored.

## Jobs

- Queue lives in SQLite.
- Workers claim jobs with locking fields: `locked_by`, `locked_at`, `attempts`, `max_attempts`.
- Default concurrency is `1`.
- Priority order: P0 blob/asset, P1 thumbnail, P2 enriched metadata, P3 OCR, P4 embedding.
- Retries use bounded exponential backoff and persist final error.
- A job left `running` by a worker that died (crash, OOM, native fault, the OS killing the process) is recovered at the
  next worker start (`release_abandoned`): requeued without spending an attempt, and its `abandoned` count goes up.
  At `MAX_ABANDONED_RUNS` (5) it fails with error `job_abandoned_repeatedly` instead, so a file that keeps killing the
  worker cannot stall the queue; a manual retry resets the count. Clean stops never count: graceful shutdown lets the
  current job finish, and a cancelled or out-of-budget job is handed back with `Job.release`.

## Search Indexes

- FTS5 indexes filename, OCR text, and textual metadata.
- sqlite-vec stores vector records or vector refs.
- Search combines FTS, vector, metadata, and recency scores.
- Search must degrade gracefully when vector or OCR providers are disabled.

## Manifest Journal

Each important change writes a `manifest_events` row, mirrored to `data/journal/manifest-events.jsonl`. The journal is
local; replication between devices goes through the sync outbox, not the manifest.

Events:

- `asset_created`
- `asset_updated`
- `asset_deleted`
- `folder_created`
- `folder_moved`
- `blob_stored`
- `thumbnail_created`
- `ocr_indexed`
- `embedding_indexed`

## Frontend State

- Server state is loaded by feature data hooks over the typed API client (`apps/web/src/api`); there is no TanStack
  Query.
- Use local component state for UI-only state such as selected items, active layout, dialogs, and context menus.
- Do not create a global client store unless a feature has cross-route UI state that the data hooks cannot represent.

## Configuration State

- SQLite stores versioned non-secret settings, their source metadata, and the last-known-good revision.
- A settings registry defines validation and restart scope; do not duplicate these rules in React or Electron.
- Secret values are held outside SQLite by the desktop secure store; SQLite may contain only opaque references and configured/missing state.
- Settings drafts are local form state. The settings data hooks own schema, effective values, validation results, and apply progress returned by API/desktop bridge.
- Applying settings uses optimistic concurrency. API and worker start from the same immutable effective snapshot for a revision.
