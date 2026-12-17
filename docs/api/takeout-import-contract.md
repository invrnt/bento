# Google Takeout Import Contract

Implementation contract for [`design/takeout-import.md`](../design/takeout-import.md). Errors follow
[`error-model.md`](error-model.md).

## Engine modules

| Layer | Module | Role |
| --- | --- | --- |
| domain | `bento-domain/src/takeout.rs` | Sidecar JSON model and parsing, media ↔ sidecar matching, album/year/trash folder classification, plan building. Pure, no IO. |
| ports | `bento-ports/src/takeout.rs` | `TakeoutArchivePort`: list entries of the sources, read a small entry, extract one entry to a path. `TakeoutImportRepositoryPort`: persist imports and their items. |
| adapters | `bento-adapters/src/takeout/` | Folder and zip readers (multi-zip, path traversal and size guards); SQLite repository (migration `0018_takeout_imports.sql`). |
| application | `bento-application/src/takeout_import.rs` | Preview, start, run a batch, cancel, resume; applies favorites and albums after ingest. |
| worker | `takeout_import` job type | Runs one batch (default 20 items) and re-enqueues itself until the plan is done. |
| http | `routes_takeout.rs` | Routes below. |
| cli | `bento import takeout` | Preview + start + follow progress. |

Ingestion additions (`UploadedAssetFile`): `sidecar_taken_ms: Option<i64>` (capture source `sidecar`, ranked after file
metadata and before MediaStore/file name/mtime) and `sidecar_gps: Option<(f64, f64)>` (used only when the file has no
GPS). Asset source kind `takeout`.

## Entries

An entry is addressed by `(source_index, path)`: `source_index` is the position of the source in the import's `sources`
list, `path` is the `/`-separated path inside the zip or relative to the folder. Paths with `..`, absolute paths, NUL or
backslashes in zips are refused. Limits: sidecar/metadata JSON ≤ 1 MiB read; one media entry ≤ 20 GiB; ≤ 500 000 entries
per import; a zip entry whose declared size does not match the bytes read fails that item (`content_unreadable`).

## Routes

All bodies are JSON. `paths` are absolute local paths (desktop/CLI) of `.zip` files or one folder; Android passes fd
handles through `bento-ffi` instead (same application service).

### `POST /api/imports/takeout/preview`

Request `{ "paths": ["/home/a/takeout-001.zip", "/home/a/takeout-002.zip"] }` (1–200 paths).

Response `200`:

```json
{
  "sources": [{ "path": "/home/a/takeout-001.zip", "kind": "zip", "entries": 18234 }],
  "photos": 8412,
  "videos": 1203,
  "total_bytes": 52311223344,
  "albums": [{ "title": "Vacaciones en Cartagena", "items": 214 }],
  "favorites": 312,
  "with_location": 6120,
  "without_sidecar": 14,
  "edited_copies": 88,
  "skipped_trash": 40
}
```

Errors: `422 validation_failed` with `details.reason` in `not_absolute`, `not_found`, `not_a_takeout` (no Google Photos
folder found), `unreadable_zip`, `inside_data_dir`, `too_many_entries`.

### `POST /api/imports/takeout`

Request `{ "paths": [...] }`. Plans again (the preview is not cached) and starts. Response `202` with the import (below).
`409 conflict` (`details.reason = "import_running"`) while another Takeout import is `planning` or `importing`.

### `GET /api/imports/takeout`

`{ "imports": [Import, ...] }`, newest first, at most 20.

### `GET /api/imports/takeout/{import_id}`

```json
{
  "id": "tki_…",
  "status": "importing",
  "sources": [{ "path": "/home/a/takeout-001.zip", "kind": "zip", "available": true }],
  "total": 9615,
  "imported": 4012,
  "duplicates": 1200,
  "failed": 3,
  "skipped": 40,
  "albums": 24,
  "current": "Photos from 2019/IMG_20190704_101112.jpg",
  "created_at": "2026-12-17T01:00:00Z",
  "updated_at": "2026-12-17T01:20:00Z",
  "finished_at": null,
  "errors": [{ "path": "Photos from 2020/broken.jpg", "error": "content_unreadable" }]
}
```

`status`: `planning`, `importing`, `paused` (person paused), `source_missing`, `done`, `cancelled`, `failed`.
`errors` holds at most the first 50 failed items. `404 not_found` for an unknown id.

### `POST /api/imports/takeout/{import_id}/pause` · `/resume` · `/cancel`

Return the import. `resume` re-checks the sources (status back to `importing`, or `source_missing` again). `cancel`
keeps what was already imported. Invalid transitions return `409 conflict` with `details.reason = "invalid_state"`.

## Events and activity

Progress changes publish the existing `/api/events` stream event `takeout_import` with the import as payload (throttled
to one per second); clients that do not listen poll `GET /api/imports/takeout/{id}` every 2 s while the dialog is open.
The job appears in Actividad as "Importando desde Google Fotos".
