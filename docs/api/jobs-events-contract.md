# Jobs And Events Contract

## Job API

`GET /api/jobs` returns:

```json
{
  "items": [
    {
      "id": "job-id",
      "type": "ocr",
      "status": "failed",
      "priority": 3,
      "attempts": 2,
      "max_attempts": 3,
      "asset_id": "asset-id",
      "error": "safe error summary",
      "created_at": "2026-01-01T00:00:00Z",
      "updated_at": "2026-01-01T00:00:00Z"
    }
  ]
}
```

`error` is a safe free-text summary, except `job_abandoned_repeatedly`: the job was running each of the last 5 times
the worker died, so it was failed instead of requeued. Clients show a localized message for that code
(`jobs.error.abandonedRepeatedly`).

Job payloads of `remote_upload`, `sync_snapshot`, `pack_thumbnails`, `trash_purge` and `backup_upload` carry
`space_id` (the library space they act in, [`shared-spaces-contract.md`](shared-spaces-contract.md) § 2). A payload
without it (queued before migration 0015) belongs to the personal space.

`space_transfer` (`{"transfer_id", "idx", "space_id"}`, the target space) copies one file to another space
([contract § 7](shared-spaces-contract.md#7-copy-and-move-between-spaces)). At most as many attempts as an upload; an
error another attempt would only repeat (`disk_full` with no upload waiting, a space that ended) fails at once. Retrying
it reopens the transfer. Its priority is 8, after scans (5), backups (6) and uploads (0–3). For the device conditions it
is the upload of an original, or of a video. When the prepared originals fill their budget, or Telegram is out of reach,
the job is replaced by a new one with all its attempts, and every waiting `space_transfer` gets the same `run_after`.

`space_rekey` and `space_unmount` belong to shared spaces
([architecture](../architecture/shared-spaces.md#stage-35a-implementation-notes)). Both only wake the worker's
supervisor of shared spaces, so that a restart does not lose the work, and succeed without doing anything while
`BENTO_SPACES_ENABLED` is off. At most 5 attempts. Work still pending on the last one is
not a failure, since the supervisor goes on with it; an `unrecorded` re-key that still cannot be written down is.

- `space_rekey` (`{"space_id", "device_id", "unrecorded"?: true}`), one per mounted shared space after a device is
  removed from the personal vault: this person's keys there must change. With `unrecorded` the request could not be
  written down before, so the job does it.
- `space_unmount` (`{"space_id"}`), when the loop of a space that ended stops: delete what it left on this device.

`takeout_import` runs one batch of a Google Takeout import and queues the next while files remain (payload
`{"import_id"}`; [`takeout-import-contract.md`](takeout-import-contract.md)).

`POST /api/jobs/{job_id}/retry` requeues retryable failed jobs (a job failed as `job_abandoned_repeatedly` spent no
attempt, so it stays retryable).

`POST /api/admin/reindex` enqueues indexing work for existing assets (a repair). Rust engine: see §Repairs.

## Activity (Rust engine only)

The Activity screen (replaces "Jobs") reads real server-side totals, never
the page `GET /api/jobs` returns. The former Python backend did not serve these endpoints.

`GET /api/work/summary`, and `POST /api/work/pause` / `POST /api/work/resume` (which return the summary):

```json
{
  "paused": false,
  "headline": {"state": "working", "group": "smart_search", "eta_seconds": 3300},
  "groups": [
    {"id": "smart_search", "state": "active", "done": 412, "total": 2000, "rate_per_min": 30.0,
     "eta_seconds": 3300, "current_item": "IMG_2041.HEIC", "bytes_done": null, "bytes_total": null},
    {"id": "uploads", "state": "active", "done": 0, "total": 3, "rate_per_min": null, "eta_seconds": null,
     "current_item": "video.mp4", "bytes_done": 84000000, "bytes_total": 210000000}
  ],
  "up_to_date": ["downloads", "text_extraction", "thumbnails", "sync", "trash"],
  "attention": [
    {"job_id": "job_…", "group": "thumbnails", "file_name": "IMG_2041.HEIC", "asset_id": "asset_…",
     "error_code": "file_corrupt", "message": "cannot decode <path> bad header",
     "failed_at": "2026-12-08T23:30:00+00:00", "can_retry": false, "next_retry_at": null}
  ],
  "repair": {"id": "job_…", "scope": "missing_only", "state": "running", "done": 120, "total": 480}
}
```

- Groups (always all seven, in this order) map job types by purpose: `smart_search` (embedding, model_download, faces),
  `uploads` (remote_upload, backup_upload, backup_scan, takeout_import, space_transfer), `downloads` (telegram_import, inbox_import),
  `text_extraction` (ocr, text_extract), `thumbnails` (thumbnail, pdf_thumbnail, video_thumbnail, pack_thumbnails,
  video_playback, metadata), `sync` (sync_snapshot, journal_export, account_reload, space_rekey, space_unmount), `trash` (trash_purge, cache_evict). `reindex`
  and `reembed` only queue other jobs and count in no group.
- `total` = jobs still queued/running/retrying + jobs finished since the oldest of those was queued (at most 24 h
  back); `done` = the finished ones. For `smart_search` while the status is `indexing`, `done/total` is the smart
  search `indexing.done/total` (files with vectors in the space vs indexable files). Idle groups report `0/0` and are
  listed in `up_to_date`.
- `state`: `idle` (nothing outstanding), `paused` (global pause, except `sync` and `downloads`; or the smart search
  download paused), else `active`. `rate_per_min` counts successes over the last 10 minutes (from the oldest one in
  the window, at least one minute; `null` with fewer than 2); `eta_seconds` = (total − done) / rate.
- `current_item` and `file_name` are the asset's display file name, never a job id or a path. `bytes_done` /
  `bytes_total` come from the transfer meter (`GET /api/activity`) for `uploads`/`downloads`, else `null`.
- `headline.state`: `paused` when paused; else `working` with the active group that has the longest ETA; else
  `attention` when there are failures; else `idle`.
- `attention`: newest first (at most 50), jobs that failed for good or wait for an automatic retry after an error
  (`next_retry_at`), skipping ones superseded by a later job of the same type for the same file and files that are
  gone or in the trash. `can_retry` says whether `POST /api/jobs/{job_id}/retry` accepts it: every job that failed for good does, and the
  retry starts over with fresh attempts (`attempts` back to 0). `error_code` is one of
  `file_missing` (the file or its stored copy is gone), `disk_full` (this computer ran out of space: SQLite's
  "database or disk is full", os error 28 or 112), `file_corrupt` (it could not be decoded), `job_abandoned_repeatedly`,
  or `<group>_failed` (`smart_search_failed`, `uploads_failed`, `downloads_failed`, `text_extraction_failed`,
  `thumbnails_failed`, `sync_failed`, `trash_failed`); `message` is readable English with paths replaced by `<path>`.
- Pause is global and persisted on the device (`sync_state` key `work.paused`, survives restarts): the worker stops
  claiming every job except sync, downloads and the smart search model download (which has its own pause,
  `POST /api/smart-search/pause`). Running jobs finish. The low-battery deferral of indexing stays as it is.

### Repairs

- `POST /api/admin/reindex` with an optional body `{"scope": "missing_only" | "all"}` (no body: `all`, as before).
  Idempotent: when a repair with the same scope is queued or running (its `reindex` job, or jobs it queued), that one
  is returned with `created: false` and nothing is queued. Response
  `{"enqueued": 1|0, "job_ids": [repair_id], "repair_id": "job_…", "created": true|false}`. Every job a repair queues
  carries `payload.repair_id`. `missing_only` queues embeddings for files without vectors in the active space and OCR
  for files whose OCR has not completed (PDFs with a text layer count as completed); `all` queues text extraction, OCR
  and embeddings again.
- `GET /api/admin/reindex/estimate?scope=missing_only|all` (default `missing_only`) →
  `{"scope", "files", "estimated_seconds"}`: the files the repair would give work to now (with `missing_only`, the
  files missing a derived artifact) and its CPU time from the last hour's indexing throughput (2 s per job without
  data).
- `POST /api/admin/reindex/{repair_id}/cancel` → `{"cancelled_jobs": n}`: removes the repair's queued work (its
  `reindex` job if not started, and the queued/retrying jobs it queued); running jobs finish. `404 job_not_found` for
  an unknown id.
- CLI: `bento index repair [--all] [--yes]`, `bento index cancel` ([`docs/product/cli.md`](../product/cli.md)).

## Manifest Events

Event record:

```json
{
  "id": "event-id",
  "type": "asset_created",
  "entity_type": "asset",
  "entity_id": "asset-id",
  "payload": {},
  "created_at": "2026-01-01T00:00:00Z"
}
```

## Event Sinks

- SQLite `manifest_events`.
- Local JSONL mirror in `data/journal/manifest-events.jsonl`.

The manifest is local only; devices replicate through the sync protocol (`architecture/telegram-first.md`).

## Required Behavior

- Event write is part of successful use-case completion where practical.
- JSONL export can be async but must be idempotent.

## Change Stream

`GET /api/events` (Server-Sent Events) announces which topics changed (`library`, `jobs`, `imports`, `sync`, `spaces`) so clients refetch instead of polling (`library` also covers People: new faces, people and corrections); see `api/android-endpoints.md` § 11 Events. It carries no data and replays nothing. The `imports` topic covers Android content imports and Google Takeout imports (`GET /api/imports/takeout/{id}`).
