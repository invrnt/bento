# Product: Jobs

## Scope

Jobs run progressive background work without blocking the UI.

## Required Behavior

- Persistent SQLite queue.
- Controlled worker concurrency.
- Claim next job.
- Complete job.
- Fail job with error.
- Retry with backoff.
- List jobs in the API and in Activity › Technical details (`design/activity.md`).
- Retry failed job through API.
- Admin reindex endpoint; the UI only runs the missing-only repair (Ajustes › Búsqueda), `--all` is CLI-only.
- Visible status indicator in UI, driven by the work summary headline.

## Job Types

- `thumbnail`
- `metadata`
- `text_extract` (document text without OCR: text files, PDF text layers)
- `ocr`
- `embedding`
- `pdf_thumbnail`
- `video_thumbnail`
- `reindex`
- `telegram_import`
- `journal_export`
- `model_download`, `reembed` (smart search)
- `pack_thumbnails`
- `account_reload`, `inbox_import`, `remote_upload`, `backup_scan`, `backup_upload`, `trash_purge`, `cache_evict`,
  `sync_snapshot` (Telegram vault and sync)

## Statuses

- `queued`
- `running`
- `succeeded`
- `failed`
- `retrying`

## Ownership

Backend queue maintainer: SQLite data.
Worker dispatch maintainer: ingestion and media for media handlers; OCR and indexing, and embeddings, for their handlers.
Frontend maintainer: Activity and settings UI.
