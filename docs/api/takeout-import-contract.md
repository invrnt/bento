# Google Takeout Import Contract

Implementation contract for [`design/takeout-import.md`](../design/takeout-import.md). Errors follow
[`error-model.md`](error-model.md).

## Engine modules

| Layer | Module | Role |
| --- | --- | --- |
| domain | `bento-domain/src/takeout.rs` | Sidecar JSON model and parsing, media ↔ sidecar matching, album/year/trash folder classification, plan building. Pure, no IO. |
| domain | `bento-domain/src/takeout_import.rs` | The stored import and items, statuses and their transitions, counters, error codes. |
| ports | `bento-ports/src/takeout.rs` | `TakeoutArchivePort`: list entries of the sources, read a small entry, extract one entry to a path (cancellable), check one source, release the zips it keeps open. `TakeoutImportRepositoryPort`: persist imports, their plan and their items. |
| adapters | `bento-adapters/src/takeout/` | Folder and zip readers (multi-zip, path traversal and size guards). |
| adapters | `bento-adapters/src/repositories/takeout_imports.rs` | SQLite repository, tables `takeout_imports` and `takeout_import_items` (migration `0018_takeout_imports`; device-local, never synced). |
| application | `bento-application/src/takeout_import.rs` | Preview (keeps the last plan), start, plan, run a batch, pause, resume, retry failed, cancel; applies favorites and albums after ingest. |
| worker | `takeout_import` job type | Plans an import that is `planning`, or runs one batch (20 items) of the one that is `importing`, and re-enqueues itself while one plans or imports. |
| http | `routes_takeout.rs` | Routes below. |
| cli | `bento import takeout PATH… [--preview]`, `--status [ID]`, `--pause ID`, `--resume ID`, `--retry-failed ID`, `--cancel ID` | Preview (30 min timeout) + start + follow progress (polls every 2 s); `--preview` only previews. `--resume` and `--retry-failed` follow too. Exit 0 when a followed import ends `done`, 1 when it stops otherwise. |

Ingestion additions (`UploadedAssetFile`): `sidecar_taken_ms: Option<i64>` (capture source `sidecar`, ranked after file
metadata and before MediaStore/file name/mtime) and `sidecar_gps: Option<(f64, f64)>` (used only when the file has no
GPS). Asset source kind `takeout`.

## Entries

An entry is addressed by `(source_index, path)`: `source_index` is the position of the source in the import's `sources`
list, `path` is the `/`-separated path inside the zip or relative to the folder. Paths with `..`, absolute paths, NUL or
backslashes in zips are refused. Limits: sidecar/metadata JSON ≤ 1 MiB read; one media entry ≤ 20 GiB; at most
`MAX_ENTRIES` (`bento-domain/src/takeout.rs`) media and JSON entries per import (other files are neither listed nor
counted); a zip entry whose declared size does not match the bytes read fails that item (`content_unreadable`).

## Routes

All bodies are JSON. `paths` are absolute local paths (desktop/CLI) of `.zip` files or one folder; on Android they are
the `content://` URIs of the picked zips (see "Android" below).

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

`sources[].path` is the canonical path; repeated paths are dropped. `albums` is sorted by title; `key` is the album's
Takeout folder, which tells apart albums with the same title (`Trip`, `Trip(1)`) and is what the import makes one
Bento album per.

The engine keeps the plan of the last preview (at most 30 minutes): a start of the same zips (or documents), unchanged
since (same size and modification time), plans from it instead of reading them again. Folders are always planned
again.

Errors: `422 validation_failed` with `details.reason` in `not_absolute`, `not_found`, `not_a_takeout` (no Google Photos
folder found), `unreadable_zip`, `inside_data_dir` (the path is inside Bento's data directory, or contains it),
`too_many_entries`, `unsupported_source` (a `content://` URI where the engine cannot open documents: desktop and CLI); source reasons also carry `details.source_index`. A body without 1–200 non-empty paths is the
standard request validation `422` (`{"detail": [...]}`).

### `POST /api/imports/takeout`

Request `{ "paths": [...] }`. Checks the paths (the preview's path errors: `not_absolute`, `not_found`,
`inside_data_dir`, `unsupported_source`, `invalid_paths`), stores the import as `planning` and queues its job; the
response does not wait for the zips to be read. Response `202` with the import (below), `status` `planning`, `total`
0. The job plans it (from the last preview's plan when the sources did not change), stores the items and moves it to
`importing` (or `done` when the plan holds no media). A plan that cannot be made moves it to `failed` with `reason`
`not_a_takeout`, `not_found`, `unreadable_zip`, `too_many_entries`, `unsupported_source` or `planning_failed`. An
import a restart left `planning` is planned again. `409 conflict` (`details.reason = "import_running"`) while another
Takeout import is `planning` or `importing`.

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
  "reason": null,
  "errors": [{ "path": "Photos from 2020/broken.jpg", "error": "content_unreadable" }]
}
```

`status`: `planning`, `importing`, `paused` (by the person, or by the engine: see `reason`), `source_missing`, `done`,
`cancelled`, `failed`. `reason` says why the engine stopped it: `paused` with `storage_full` (Bento's disk is full) or
`storage_unavailable` (Bento's storage could not be written); `failed` with a planning reason (above). It is `null`
otherwise, also for a pause by the person, and is cleared by a resume.
`total` counts the plan's media files plus the trashed files left out, which count as `skipped` from the start, so
`imported + duplicates + failed + skipped` reaches `total` when the import is `done`. `duplicates`: the bytes were
already in Bento (sha256). `skipped`: trashed in Google Photos, or the bytes are in Bento's trash (a deliberate delete is
never brought back). `albums`: Bento albums this import made. `current`: the path (inside the Google Photos folder) of
the file being imported. Timestamps are UTC (`…Z`, microseconds when not zero). `sources[].available` says whether the
path still exists; a `content://` source is not opened to check (its provider might download it), so it reads `true`
unless the import is `source_missing`. `errors` holds at most the first 50 failed items, in plan order: `path` inside the Google Photos
folder, `error` an error code (`content_unreadable` for a truncated or unreadable entry, `too_many_attempts` for a file
taken three times without settling, ...). `404 not_found` for an unknown id. Reading an import that is `planning` or
`importing` while no `takeout_import` job waits or runs (it ran out of attempts, or a start lost it) queues one.

### `POST /api/imports/takeout/{import_id}/pause` · `/resume` · `/cancel`

Return the import. `pause` (from `importing`) takes effect between two files. `resume` (from `paused` or
`source_missing`) re-checks the sources: back to `importing` with a batch queued (and `reason` cleared), or
`source_missing` again; it answers `409 conflict` (`import_running`) while another import runs. `cancel` (from any
unfinished status) keeps what was already imported; the rest stays pending and is never imported. Invalid transitions
return `409 conflict` with `details.reason = "invalid_state"`. A pause or cancel while no import runs closes the zips
the engine kept open.

### `POST /api/imports/takeout/{import_id}/retry-failed`

Returns the import. From `importing`, `paused`, `source_missing` or `done`: the failed items go back to pending
(`failed` drops to 0, `errors` empties) and the import goes on like a resume (`importing`, or `source_missing` when a
source is gone; `finished_at` cleared). `409 conflict` with `invalid_state` from `planning`, `cancelled` or `failed`,
`nothing_to_retry` when no item failed, `import_running` while another import runs.

## Android

The zips are picked with the system document picker (`ACTION_OPEN_DOCUMENT`, several, `application/zip`) and named by
their `content://` URIs in `paths`; the app takes a persisted read grant on each. A path that starts with `content://`
is a document source (`TakeoutSourceRef::Document`, always a zip): it is kept as given (no canonicalization; repeats
dropped; a URI without an authority and a path, or with whitespace or control characters, is `not_found`) and stored
as the source's `path`. The archive reader opens it through `TakeoutDocumentOpener`, which on Android is the
`content_imports` bridge's `openDocument(uri)`: Kotlin checks the persisted read grant and returns a new detached fd,
the engine adopts it (`File`) and keeps the parsed archive in its pool until it is idle for a minute or no import
runs. Because the URI, not an
fd, is stored, a batch after a process restart reopens the zip without the picker. A refused or missing document
(grant revoked, file deleted) is `not_found`, so a running import stops as `source_missing`; a document that is not a
regular file (a streaming provider's pipe) is `unreadable_zip`. The `inside_data_dir` rule does not apply: the host
only opens documents the person granted through the picker, never the app's own files. The app gives the grants back
when the import ends. Where no opener is configured (desktop, CLI) `content://` paths fail with `unsupported_source`.

## Import rules

- Each file is extracted to a temporary file under `<data_dir>/cache/takeout/` (removed after the file, and the folder
  cleared on engine start), then ingested as a photo upload: photo layout with AUTO placement, asset source kind
  `takeout` (label `Google Photos`), `sidecar_taken_ms` and `sidecar_gps` from the sidecar, no file mtime.
- Favorites: `favorited` marks the asset favorite, also when it was already in Bento; a favorite is never removed.
- Albums: one Bento album per album title, made the first time a file of it is imported and remembered on the import
  (title → album id), so batches and resumes reuse it; if the person deleted it meanwhile, it is made again. Files
  already in Bento are added too. Albums made by other imports or by hand are never reused.
- Albums are keyed by their Takeout folder (`key`), named after the title: two Google albums with the same title stay
  two Bento albums. Adding a file writes and syncs only that album item (`created_at` = now), never the whole album.
- A failed favorite or album step is logged and leaves the file imported. A failed file is recorded (`failed`) and the
  import goes on; `retry-failed` brings failed files back. Not a file's fault, so the file goes back to pending
  (spending no attempt) and the import stops:
  - a source error (`validation_failed` from the archive port, for example the zip is gone), or a read error (`io`)
    after which the source cannot be opened (an unplugged disk): `source_missing`;
  - Bento's own storage failing (`storage_unavailable`: the temporary file or the upload could not be written, or the
    error says the disk is full): `paused` with `reason` `storage_full` or `storage_unavailable`.
- Each time a batch takes a file it counts an attempt. A crash during a file leaves it `importing`; the next batch
  takes it again, and the third time it is still open it fails with `too_many_attempts` instead (a file that crashes
  the engine does not crash it forever). A file whose asset was made by an earlier attempt (the engine stopped before
  it settled) counts as imported, not as a duplicate.
- Extraction checks a cancel flag between 256 KiB buffers: when the job is stopped mid-file (Android's bounded runs,
  shutdown) the copy stops and its temporary file is removed.

## Events and activity

The `/api/events` stream carries topics, never data: every file an import settles (and every status change) moves the
`imports` topic, which the stream checks once per second, so clients refetch `GET /api/imports/takeout/{id}` when it
changes. Clients that do not listen poll that route every 2 s while the dialog is open.

The `takeout_import` job (payload `{"import_id"}`, priority 5, 5 attempts) runs one batch of the import that is
`importing` or plans the one that is `planning` (the oldest first, should two run after a lost race), then queues the
next while any import plans or imports; when none does, the zips are closed. It belongs to the Activity group
`uploads`, so the global pause holds it too. On engine start, in every worker mode (Android drains too), the temporary
folder is cleared and an import left `planning` or `importing` without a waiting job gets one. Its Actividad label is
"Importando desde Google Fotos" / "Importing from Google Photos".
