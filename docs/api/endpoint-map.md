# API Endpoint Map

All routes are under `/api`. Source of truth: the routers in `apps/engine/crates/bento-http/src/routes*.rs` (merged in
`routes.rs`, served from `main.rs`) and the HTTP contract `apps/engine/contracts/openapi.json`.

## Health And Settings

- `GET /api/health`: returns service health and DB reachability.
- `GET /api/version`: returns app version/build info.
- `GET /api/settings`: returns storage/OCR/embedding/job configuration status safe for UI.
- `GET /api/settings/schema`: typed editable field metadata, source, constraints, sensitivity, and restart scope.
- `GET /api/settings/values`: effective non-secret values plus revision and configured/missing markers for secrets.
- `POST /api/settings/validate`: validates a draft and returns field errors, warnings, optional probe results, and restart plan without persisting.
- `PATCH /api/settings/values`: atomically persists allowed non-secret changes using the current revision; never accepts or returns plaintext secrets.
- `POST /api/settings/import/preview`: parses a user-selected legacy `.env` payload into a redacted preview; desktop bridge performs file selection.
- `GET /api/settings/export`: exports non-secret portable configuration.
- `GET /api/desktop/readiness`: desktop sidecar readiness (not in the OpenAPI schema).

## Assets And Upload

- `POST /api/assets/upload`: multipart upload, optional `folder_id`, returns asset.
- `POST /api/assets/upload-local`: JSON `{path, folder_id?}`, the engine reads a local file in place (desktop), returns asset.
- `GET /api/assets/{asset_id}`: asset detail.
- `GET /api/assets/{asset_id}/download`: original file download (attachment).
- `GET|HEAD /api/assets/{asset_id}/content`: decrypted original streamed inline with `Range` support (`telegram-first-endpoints.md`).
- `GET|HEAD /api/assets/{asset_id}/motion`: the MP4 trailing a Motion Photo's original, range-capable; `404` otherwise.
- `GET|HEAD /api/assets/{asset_id}/playback`: a video's playback copy (720p H.264 MP4, `video/mp4`, inline as
  `<stem>.playback.mp4`), with `Range` and the same headers as `/content`. A copy that is not on this device always
  streams by ranges through the stream chunk cache, never fetched whole. `404 playback_unavailable` without a copy.
  `AssetResponse.playback_url` points here when the copy exists (`architecture/video-playback-copies.md` §5).
- `GET /api/assets/{asset_id}/thumbnail`: best available thumbnail; `?size=256|512|1024` returns the nearest stored size not smaller than requested (else the largest) with `ETag` (thumbnail id), `Cache-Control: private, max-age=31536000, immutable`, and `304` on `If-None-Match`.
- `PUT /api/assets/{asset_id}/offline`: `202 {asset_id, pinned, downloading}`; keeps the original on this device, excluded from cache eviction (downloads it first when only remote). `DELETE` unpins.
- `GET /api/assets/{asset_id}/preview`: preview image/video/document render when available.
- `DELETE /api/assets/{asset_id}`: moves the asset to the trash.
- `POST /api/assets/lookup`: `{sha256: [hex64]}` (<= 500) -> existing non-deleted assets and their Drive paths (CLI dedupe; see `cli-endpoints.md`).

## Drive

- `GET /api/drive/items?folder_id=&sort=&order=&cursor=&limit=`: folder children and assets (assets carry
  `remote_state` and the local states).
- `POST /api/drive/folders`: create folder.
- `PATCH /api/drive/folders/{folder_id}`: rename/update folder.
- `DELETE /api/drive/folders/{folder_id}`: moves the folder to the trash.
- `PUT /api/drive/folders/{folder_id}/pin`: body optional `{position: number}` -> `FolderResponse`; without a
  position the folder goes after the last pinned one (an already pinned folder keeps its place). Trashed or missing
  folders: `404 folder_not_found`. `DELETE` unpins (`pin_position: null`).
- `GET /api/drive/quick-access?recent_limit=8&starred_limit=8&space=` (each limit clamped to 1..50; `space` as
  `/drive/items`) -> `{pinned: [{folder, item_count}], recent: [AssetResponse], starred: [AssetResponse]}`: live pinned folders by
  `pin_position`; live `mode=drive` assets by `updated_at` desc (`starred`: `favorite` only), with `remote_state`
  and local states like `/drive/items`.
- `FolderResponse` carries `pin_position: number | null` (null = not pinned). Pins are per device for now: they
  join Sync once every supported release tolerates unknown sync fields (`docs/architecture/telegram-first.md`).
- `PATCH /api/drive/items/{asset_id}`: rename/update asset.
- `POST /api/drive/items/{asset_id}/move`: move asset.
- `GET /api/drive/resolve?path=`: resolve a Drive path or `id:` ref to root/folder/asset with breadcrumbs (`404 path_not_found`, `409 path_ambiguous`).
- `POST /api/drive/folders/ensure`: `{path}` mkdir -p; reuses the oldest same-name sibling, never duplicates.
- `GET /api/drive/tree?path=&depth=&include_assets=&max_nodes=`: bounded subtree (folders first, name-sorted).
- `POST /api/drive/paths`: `{ids}` (<= 500) -> canonical paths plus `missing`.
- `POST /api/drive/upload-plan`: `{paths, gitignores}` (picked files as POSIX paths relative to the pick, and the
  contents of picked `.gitignore` files by path) -> `{kept, skipped: [{path, reason, files}]}`: indexes of `paths` a
  folder upload sends, and the outermost folders or files it leaves out (`reason`: `version_control`, `dependencies`,
  `python_environment`, `build_output`, `cache`, `gitignore`). Rules: `bento_domain::dev_content`, shared with the
  folder backup scanner.

Path semantics, limits, and the headless `BENTO_API_TOKEN` / desktop `BENTO_DESKTOP_CLI_TOKEN` authentication are specified in `cli-endpoints.md`.

## Photos

- `GET /api/photos/timeline`: grouped photo/video timeline; keyset `cursor` (`k.…` only) and `limit`; items add `width`, `height` (largest stored thumbnail), `duration_ms`, `remote_state` (`local_only|uploading|remote|failed`), `thumbnail_etag`.
- `GET /api/photos/timeline/index`: `{months: [{month: "YYYY-MM", count, first_cursor}]}` (UTC months) for the fast scroller.
- `POST /api/photos/selection`: server-side selection (day, month, whole `filter`) usable by `POST /api/photos/bulk` for 10 minutes.
- `POST /api/photos/bulk`: applies an `action` to a selection and/or `asset_ids`; returns `count`.
- `GET /api/photos/memories?today=`: "Hace N años" days from earlier years.
- `GET /api/photos/{asset_id}`: photo/video detail with `sources` and `previous_version_id`.
- `PATCH /api/photos/{asset_id}/date`: edit capture time (`taken_local` + `offset_min`); the original is never rewritten.
- `POST /api/photos/{asset_id}/rotate`: display-only rotation (synced).
- `POST /api/photos/{asset_id}/favorite`: `{favorite}` sets or clears the favorite.
- `GET /api/photos/albums`: list albums.
- `POST /api/photos/albums`: create album.
- `GET|PATCH|DELETE /api/photos/albums/{album_id}`: album detail, rename/cover, delete (photos stay in the library).
- `POST /api/photos/albums/{album_id}/items`: add asset to album.
- `DELETE /api/photos/albums/{album_id}/items/{asset_id}`: remove asset from album.

## Search

- `GET /api/search`: global or scoped search (`search-contract.md`).
- `GET /api/smart-search`, `POST /api/smart-search/{activate|pause|resume|retry|cancel|update|use-now}`, `DELETE /api/smart-search/model`, `GET /api/smart-search/license`: smart-search model lifecycle and status (`smart-search-contract.md`).

## Jobs And Admin

- `GET /api/jobs`: list jobs and statuses.
- `POST /api/jobs/{job_id}/retry`: retry failed job.
- `POST /api/admin/reindex`: enqueue a repair (idempotent per scope in the Rust engine).
- `GET /api/admin/reindex/estimate`, `POST /api/admin/reindex/{repair_id}/cancel`: repair estimate and cancel (Rust engine).
- `GET /api/work/summary`, `POST /api/work/pause`, `POST /api/work/resume`: Activity (Rust engine; `jobs-events-contract.md`).
- `POST /api/admin/storage/reclaim`: with Telegram connected, clears temporary files and evicts cached originals already uploaded (never thumbnails, pinned, pending or recently read files); returns `{freed_bytes, deleted_files, retained_bytes, retained_files, skipped_recent_files}`.

## Activity, Trash And Live Updates

- `GET /api/activity`: `{summary, uploads, downloads, attention}` (attention items in `telegram-first-endpoints.md`).
- `GET /api/trash?cursor=&limit=`, `POST /api/trash/restore`, `POST /api/trash/purge`, `POST /api/trash/empty`: trash (`telegram-first-endpoints.md`).
- `GET /api/events?topics=&max_seconds=`: Server-Sent Events (`ready`, then `change` with topics `library|jobs|imports|sync`) (`jobs-events-contract.md`).

## Account, Vault, Sync, Devices And Pairing

Contracts in `telegram-first-endpoints.md`.

- `GET /api/account`, `POST /api/account/login/{qr|phone|code|password}`, `POST /api/account/logout`, `GET /api/account/avatar`: Telegram sign-in (MTProto).
- `GET|POST /api/vault`, `POST /api/vault/unlock`, `POST /api/vault/recovery-code`, `POST /api/vault/recovery-code/confirm`, `POST /api/vault/recovery-code/verify`: vault and recovery kit.
- `GET /api/sync/status`, `POST /api/sync/now`: sync state and manual sync.
- `GET /api/devices`, `PATCH|DELETE /api/devices/{device_id}`, `GET /api/devices/{device_id}/removal-preview`, `POST /api/devices/{device_id}/acknowledge`: devices.
- `POST /api/pairing/{host|join|show-code|add-device|request}`, `GET|DELETE /api/pairing/{pairing_id}`, `POST /api/pairing/{pairing_id}/{approve|confirm|reject}`, `GET /api/pairing/requests`, `POST /api/pairing/requests/{request_id}/{review|approve|reject}`: pairing.

## Runtime Addons

- `GET /api/addons`: `{items}` status of the optional `ocr` and `llama-server` runtimes.
- `POST /api/addons/{addon_id}/install`: starts a background download (mandatory SHA-256 check); returns the status.
- `DELETE /api/addons/{addon_id}`: removes a downloaded addon. Details: `addons-contract.md`.

## Storage And Backup

- `GET /api/storage/local`: `{cache_bytes, cache_files, pinned_bytes, pinned_count, cache_limit_bytes, thumbs_bytes}`.
- `GET|POST /api/backup/sources`, `PATCH|DELETE /api/backup/sources/{source_id}`, `POST /api/backup/sources/{source_id}/scan`: folder sources; `POST` also takes `{kind: "media_store", bucket_id, label?, since_ms?}` (Android). Sources report `kind`, `bucket_id` and `bucket_kind`; photo-mode media lands in the `Fotos/<YYYY>/<YYYY-MM mes>` layout (`photo-backup-contract.md`).
- `POST /api/backup/import-once`: uploads a folder once without watching it; the source goes away when done.
- `GET /api/backup/suggestions`: folders, or on Android MediaStore buckets: `{items: [{path, label, kind, bucket_id, bucket_kind, count, size_bytes, recommended, is_new}]}`.
- `POST /api/backup/suggestions/ack`: marks every listed folder as no longer new.
- `GET|PATCH /api/backup/policy`, `POST /api/backup/power`: backup rules and power state (`photo-backup-contract.md`).
- `GET /api/backup/status`: `{pending, waiting: {offline, thermal, battery, charging, wifi}, uploaded_today, last_backup_at, partial_access, location_access}`.
- `POST /api/backup/run-now`: `202 {accepted, pending}`; lifts the Wi-Fi rule for uploads queued so far.
- `GET /api/backup/free-up-space/preview?source_id=`: phone originals uploaded and verified (remote copy confirmed, sha256 matches): `{items: [{asset_id, media_id, size_bytes}], total_bytes, count}`.
- `POST /api/backup/free-up-space/confirm`: `{media_ids}` deleted by the system delete request -> `{freed}`; assets and thumbnails stay.

## Android

- `POST /api/android/imports`: `{items: [{fd_handle, display_name?, mime_type?, size_bytes?}], folder_id?, album_id?}` -> `202 {import_id, done, counts, items: [{client_index, asset_id, status, error}]}`.
- `GET /api/android/imports/{import_id}`: progress of one import (`pending|importing|done|duplicate|failed` per item).
- `POST /api/android/imports/{import_id}/dismiss`: `204`; hides the `import_failed` Activity item of a finished import.
- Engine entrypoints (`bento-ffi`, `apps/engine/crates/bento-ffi/src/engine.rs`), device conditions, notifier events, and the remote fake cloud: `android-endpoints.md`.
- Schema: `apps/engine/contracts/openapi.json`, re-rendered deterministically by `bento-http/src/export_openapi.rs`; the Android snapshot is refreshed with `./gradlew :core:api:updateOpenApiSnapshot` and Android DTOs are generated from it.

## Telegram

Telegram is reached through the user's own account (MTProto); there is no Bot API webhook.

- `GET /api/telegram/chats?query=&limit=`: chats to share to or import from.
- `POST /api/assets/{asset_id}/share/telegram`: `{chat_id, caption?}` sends the file to a chat.
- `GET /api/telegram/import/media?chat_id=&cursor=&kind=`: media in a chat.
- `POST /api/telegram/import`: `{chat_id, message_ids?, all?}` queues an import job.

## Development Only

- `POST /api/dev/fake-telegram/approve-login`: approves the pending fake QR login; `404` unless `STORAGE_BACKEND=fake` and `ENVIRONMENT` is not `production` (not in the OpenAPI schema).

## Pagination

List endpoints use `limit` and `cursor` where result sets can grow.
