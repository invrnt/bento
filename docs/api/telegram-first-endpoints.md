# Telegram-First HTTP Contract

All routes live under `/api`, use the standard error model (`api/error-model.md`), and never accept or return plaintext Telegram sessions, keyrings, private keys, or wrapping keys. The only secret ever returned is a freshly generated recovery code, exactly once, in the response that created it.

QR payloads are returned as a matrix so the renderer draws them without third-party libraries or HTML injection:

```json
"qr": {"size": 29, "rows": ["1111111010...", "..."]}
```

Generate with `segno` (error correction `M`, no border; the UI adds the quiet zone).

## Request guard (headless mode)

Outside desktop mode every request must use a loopback `Host` (`127.0.0.1`, `localhost`, or `[::1]`, any port) or a host listed in `BENTO_ALLOWED_HOSTS` (comma-separated, read from the API process environment); anything else gets `400 host_not_allowed` (DNS rebinding). Every method other than GET/HEAD/OPTIONS must also carry `X-Bento-Client: web`, or it gets `403 csrf_header_missing`: browsers only let a page send that header after a CORS preflight, which the API grants solely to its web origins. The web client (`apps/web/src/api/client.ts`) sends it on every request; scripts must add it too (`curl -H 'X-Bento-Client: web' …`). Desktop mode keeps its exact-origin + bearer-token middleware instead; the header is accepted there and ignored.

## Account (Telegram sign-in)

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/account` | – | `AccountStatus` |
| POST | `/account/login/qr` | – | `AccountStatus` with `qr_url`, `qr`, `qr_expires_at`; refreshes an expired token |
| POST | `/account/login/phone` | `{phone}` | `AccountStatus` (`step=code_required`) |
| POST | `/account/login/code` | `{code}` | `AccountStatus` (`authorized` or `password_required`) |
| POST | `/account/login/password` | `{password}` | `AccountStatus` |
| POST | `/account/logout` | – | `AccountStatus` (`signed_out`); keeps local library, stops sync |
| GET | `/account/avatar` | – | small JPEG or 404 |

`AccountStatus`:

```json
{"step": "signed_out|qr_pending|code_required|password_required|authorized|failed",
 "account": {"user_id": 1, "display_name": "Ana", "username": "ana", "phone_masked": "+57 ••• ••• 12", "premium": false} | null,
 "qr_url": "tg://login?token=…" | null, "qr": QR | null, "qr_expires_at": "ISO" | null,
 "password_hint": "str" | null, "error": {"code": "…", "message": "…"} | null}
```

Error codes: `telegram_not_available` (no build credentials), `telegram_login_expired`, `telegram_code_invalid`, `telegram_password_invalid`, `telegram_flood_wait` (`details.retry_after_seconds`), `telegram_network`.

## Vault and recovery

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/vault` | – | `VaultStatus` |
| POST | `/vault` | – | `{vault: VaultStatus, recovery_code: "XXXX-…"}` creates the vault on the first device |
| POST | `/vault/unlock` | `{recovery_code}` | `VaultStatus` unlocks an existing vault on this device |
| POST | `/vault/recovery-code` | – | `{recovery_code}` rotates the recovery code (old one stops working) |
| POST | `/vault/recovery-code/confirm` | `{recovery_code}` | `VaultStatus` marks the kit as saved when the whole code opens the current kit (`recovery_code_invalid` for a typo the checksum catches, `recovery_code_mismatch` for another code) |
| POST | `/vault/recovery-code/verify` | `{recovery_code}` | `{valid: bool}` |

`VaultStatus`:

```json
{"state": "local_only|signed_out|no_vault|locked|bootstrapping|ready",
 "vault_id": "vlt_…" | null, "created_at": "ISO" | null,
 "recovery_kit_saved": false, "devices_count": 2,
 "usage": {"files": 1200, "bytes": 52428800000},
 "other_vaults": 0, "recovery_kit_stale": false, "reason": null}
```

`locked` means the account has a vault but this device has no keyring yet (show "aprobar desde otro dispositivo" or "usar kit de recuperación"). `reason` with `signed_out` is `session_closed` (this device was attached to a vault and lost its Telegram session; show a reconnect screen, not the first-run welcome) or `device_removed` (removed and signed out). `reason: "device_removed"` with `locked` means another device removed this one: the keys were dropped, the local library stays, and re-joining (pairing or kit) gives this device a new identity. `recovery_kit_stale: true` (with `recovery_kit_saved: false`) means the pinned header wraps an older key epoch: generate a new kit with `POST /vault/recovery-code`. `bootstrapping` means the snapshot/ops are being applied (`/sync/status` has progress). In `local_only`, `no_vault` and `signed_out`, `usage` counts the files in this device's library (what a new backup would upload); otherwise it is the cloud usage.

## Sync

| Method | Path | Response |
|---|---|---|
| GET | `/sync/status` | `{state: "disabled|idle|syncing|bootstrapping|offline|paused|waiting|error", pending_ops, last_push_at, last_pull_at, bootstrap: {done, total} | null, waiting_until: ISO | null, error: Error | null, spaces: [{space_id, state, pending_ops, last_pull_at, bootstrap, error}]}` (top-level fields describe the personal space; `spaces` lists every mounted space, today only `personal`) |
| | | A removed device reports `state: "paused"` with `error.code = "device_removed"` until it joins again. |
| | | A device clock more than 5 min off Telegram's reports `error: {code: "clock_skew", message, details: {direction: "ahead" \| "behind", skew_seconds}}` while `state` stays what the loop reports (`idle`, `syncing`, …); a loop error (offline, flood wait, failure) is reported instead while it lasts. |
| POST | `/sync/now` | `{accepted: true}` |

## Devices

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/devices` | `?include_removed` | `{items: [Device]}` |
| PATCH | `/devices/{id}` | `{name}` | `Device` |
| GET | `/devices/{id}/removal-preview` | – | `{recipients: [Device]}`: the active devices that would receive the new keys if `{id}` were removed now (this device first). `409 device_is_current`, `404 device_not_found` |
| DELETE | `/devices/{id}` | optional `{exclude_device_ids: [string]}` (≤ 256) | `{device: Device, telegram_session_closed: bool, recovery_code, recovery_qr: QR, removed_device_ids: [string]}` (mandatory new kit; `removed_device_ids` = `{id}` then every excluded id). Excluded devices are removed too, get no key grant, and keep their Telegram sessions. `400 device_exclusion_invalid` for unknown ids or this device |
| GET | `/devices/removal` | – | `{removal: {device_id, state: "running|done|failed", step: "keys|grants|recovery_kit", steps, started_at, error_code} \| null}`: the last removal of this engine process, polled while `DELETE /devices/{id}` runs. Never carries the recovery code |
| POST | `/devices/{id}/acknowledge` | – | `Device` with `needs_review: false` (the person reviewed a device first seen through sync) |

`Device`: `{id, name, platform: "linux|macos|windows|other", added_at, last_seen_at, current, removed_at, introduced_by: string|null, first_seen_at: string|null, needs_review: bool}`. `introduced_by` is the device whose sync data introduced this one on this device (null when it was added here, e.g. as pairing host); `needs_review` is true for active devices first seen through sync and not acknowledged yet (they also appear as Activity `new_device` items).

Removal flow (web and Android): fetch the preview; offer the other devices (not this one) as "remove at the same time", unfolded only when one `needs_review`; then `DELETE` with `exclude_device_ids` and poll `GET /devices/removal` for the current step until it answers. The engine runs the removal on its own task, so a client that stops waiting does not cut a rotation in half.

## Pairing

Host (existing device):

| Method | Path | Response |
|---|---|---|
| POST | `/pairing/host` | `Pairing` with `code`, `link`, `web_link` (null without `public_site_url`), `qr`, `expires_at` |
| GET | `/pairing/{id}` | `Pairing` |
| POST | `/pairing/{id}/approve` | `Pairing` |
| POST | `/pairing/{id}/reject` | `Pairing` |
| DELETE | `/pairing/{id}` | `Pairing` (`cancelled`) |
| POST | `/pairing/add-device` | body `{code}` (the code the new device shows, typed or scanned; also accepts its `bento://add` link). Joins the room the guest opened (`mode=join`) and continues like `/pairing/host` from `connected`. `Pairing` with `code`, `link`, `qr` null. `pairing_code_invalid` (400); `pairing_room_not_found` (404) when no new device shows that code; requires an unlocked vault (`409 vault_locked`). Only reachable from the in-app "Escanear código del otro equipo" action: no deep link starts it. |

Guest (new device):

| Method | Path | Body | Response |
|---|---|---|---|
| POST | `/pairing/join` | `{code}` (code or full `bento://`/`https` link) | `Pairing` |
| POST | `/pairing/show-code` | – | `Pairing` (`role: guest`, `transport: relay`, `state: waiting`) with `code`, `link` = `bento://add?v=1&c=…`, `web_link` null, `qr` (of `link`), `expires_at`. The guest opens the room (`mode=open`) and waits up to the room TTL for a host that scans it; then the flow is the same as `/pairing/join` from `connected`. `409 pairing_already_paired`; a relay without `mode` support answers `room_not_found` to the open, reported as `503 pairing_relay_unavailable` with `details.reason = "relay_outdated"`. |
| POST | `/pairing/request` | – | `Pairing` (Sync-channel fallback; requires Telegram sign-in; `409 pairing_vault_ambiguous` when the account has several vaults) |
| POST | `/pairing/{id}/confirm` | – | `Pairing` (`approving`). Fallback guests only, in `awaiting_approval` with `sas`: the user saw the same emojis on the reviewing device, or (`number` set) `host_approved` is true and the user said the approval was theirs. Until then the guest opens no grant; afterwards it accepts only the grant bound to the offer behind those emojis. Relay guests and hosts get `409 pairing_state_conflict`. "No coinciden" is `DELETE /pairing/{id}`. |

Phone sign-in (`architecture/telegram-first.md` § Phone sign-in):

| Method | Path | Body | Response |
|---|---|---|---|
| POST | `/pairing/phone` | `{phone}` (digits with country code; spaces and symbols ignored) | `Pairing` (`role: guest`, `transport: relay`, `via_phone: true`, `state: waiting`) with `code`/`link`/`qr` of the room it opened, so the in-app scanner works too. `400 validation_failed` for a number with fewer than 6 or more than 15 digits; `503 pairing_relay_unavailable` without a mailbox (the client falls back to the Sync-channel request); `429 rate_limited`. Once a device of that number reviews it, the session shows `number` and continues like `/pairing/show-code`; it fails `pairing_phone_mismatch` if Telegram signs in another account. |
| GET | `/pairing/phone/registration` | – | `{registered, push}`: this device is in its account's mailbox, with a push address. |
| PUT | `/pairing/phone/registration` | `{push?}` (`PushTarget`: `{type: "fcm", token}` or `{type: "webpush", endpoint, p256dh, auth}`; absent keeps the address, `null` clears it) | `{registered, push}`. Needs Telegram sign-in and an unlocked vault. |
| DELETE | `/pairing/phone/registration` | – | `{registered: false, push: false}` |
| POST | `/pairing/phone/wake` | – | `{items}` like `GET /pairing/requests`, after reading the mailbox now (what a push wake-up calls). |

Phone requests appear in `GET /pairing/requests` with ids starting `phone_`; `review` joins the new device's room and
returns a host `Pairing` with `number_entry`, `approve` needs `{number}`, `reject` drops the request on this device. A wrong number or `reject` on a phone request makes this device ignore phone requests for 15 minutes (the list and `wake` return none of them, `review` answers `404 pairing_request_not_found`).

Fallback requests seen by hosts:

| Method | Path | Response |
|---|---|---|
| GET | `/pairing/requests` | `{items: [{id, device_name, platform, created_at}]}` |
| POST | `/pairing/requests/{id}/review` | `Pairing` with `sas`, or `failed` with `pairing_request_taken` when the guest already answered another device's offer; `409 pairing_device_removed` for a removed device id |
| POST | `/pairing/requests/{id}/approve` · `/reject` | `Pairing`. `approve` takes an optional body `{number}`; it is required when the session has `number_entry` (`400 validation_failed` without it). A wrong number rejects the request for good: the host posts `pair_reject {reason: "number_mismatch"}` and both sides end `failed` with `pairing_number_mismatch`. `/pairing/{id}/approve` accepts the same body. |

A host session that sees another device's answer (a reveal for another offer, or a grant/reject it did not post) ends `failed` with `pairing_request_taken`; the UI says "Otro dispositivo respondió a esta solicitud. Si no fuiste tú, cancela en el equipo nuevo."

`Pairing`:

```json
{"id": "pair_…", "role": "host|guest", "transport": "relay|telegram",
 "state": "waiting|connected|awaiting_approval|approving|needs_telegram_login|bootstrapping|completed|rejected|failed|expired|cancelled",
 "code": "K7Q2-MXR9-T4WA" | null, "link": "bento://join?v=1&c=…" | "bento://add?v=1&c=…" | null, "web_link": "…" | null, "qr": QR | null,
 "expires_at": "ISO", "peer": {"device_name": "…", "platform": "linux|macos|windows"} | null,
 "sas": ["🐙", "🌵", "🎈", "🚀"] | null, "telegram_qr": QR | null, "error": Error | null,
 "vault": {"created_at": "ISO" | null, "devices_count": 3 | null} | null,
 "number": 47 | null, "number_entry": false, "host_approved": false, "via_phone": false}
```

`number` (10–99) is set on the guest of a fallback session that asked for number confirmation (`pair_request` with `"confirm": "number"`), once the offer is answered, and the guest shows it. The host never gets it: `number_entry` is true and it must approve with the number the person types from the new device's screen. `host_approved` is true on the guest once a grant that opens under the answered offer's key has arrived; the guest then asks "¿Fuiste tú?" before `POST /pairing/{id}/confirm`.

`code`/`link`/`qr` are set while a session that *shows* a code is live: a `/pairing/host` session (link `bento://join…` or `web_link`) or a `/pairing/show-code` guest (link `bento://add…`, never a web link, so a phone's system camera does not open it as a join). A `/pairing/add-device` host never echoes the code it scanned.

`vault` is set only for fallback guests: `created_at` comes from the pinned header the guest discovered (checked again against the granted keyring before installing) and `devices_count` from the host's offer (an unverified hint). `via_phone` is true on both sides of a phone sign-in. Pairing error codes: `pairing_request_taken`, `pairing_number_mismatch`, `pairing_phone_mismatch`, `pairing_phone_unavailable`, `pairing_vault_ambiguous` (409), `pairing_device_removed` (409; the guest must join with a new identity), plus the relay codes in `pairing-relay-contract.md`.

Pairing sessions live in API memory; restarting the API cancels them.

## Backup, activity, power

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/backup/sources` | – | `{items: [BackupSource]}` |
| POST | `/backup/sources` | `{path, label?, space_id?}` | `BackupSource` (validates existing readable directory, not filesystem root, not inside data dir, no duplicates/overlaps) |
| PATCH | `/backup/sources/{id}` | `{enabled?, label?, since_ms?, space_id?}` | `BackupSource` |
| DELETE | `/backup/sources/{id}` | – | `{removed: true}` (never deletes uploaded files) |
| POST | `/backup/sources/{id}/scan` | – | `BackupSource` |
| GET | `/backup/suggestions` | – | `{items: [{path, label, kind: "pictures|documents|desktop|downloads", recommended, is_new, ...}]}` existing folders only (full shape in `photo-backup-contract.md`) |
| GET | `/backup/policy` | – | `{paused, pause_on_battery, bandwidth_limit_kbps, on_battery, effective_paused, camera_auto, include_videos}` |
| PATCH | `/backup/policy` | partial | policy |
| POST | `/backup/power` | `{on_battery}` | policy (desktop main reports power state) |
| GET | `/activity` | – | `Activity` |

`BackupSource`: `{id, space_id, kind, bucket_id, bucket_kind, path, label, enabled, state: "idle|scanning|uploading|paused|error", files_total, files_done, files_pending, bytes_pending, last_scan_at, error, since_ms, one_shot, space_ended_files}`.
MediaStore sources, one-shot imports, backup status, run-now and free-up-space: [`photo-backup-contract.md`](photo-backup-contract.md).

`Activity`:

```json
{
  "summary": "up_to_date|uploading|downloading|syncing|paused|offline|attention",
  "uploads": { "active": 1, "queued": 11, "bytes_total": 1000, "bytes_done": 400, "eta_seconds": 180, "bytes_per_second": 2400000,
               "seconds_since_progress": 2, "current_bytes_done": 120, "current_bytes_total": 480, "wait_seconds": null },
  "downloads": { "active": 0, "queued": 0, "bytes_total": 0, "bytes_done": 0, "eta_seconds": null },
  "attention": [
    {
      "id": "…",
      "kind": "upload_failed|sync_error|flood_wait|recovery_kit|inbox_failed|new_device|device_removed|clock_skew",
      "title_key": "i18n key",
      "params": {},
      "action": "retry|open_settings|save_recovery_kit|open_devices|none"
    }
  ],
  "paused_on_battery": false,
  "telegram_sends": [
    { "id": "…", "asset_id": "…", "filename": "paseo.mp4", "state": "preparing|sending|failed",
      "bytes_done": 5242880, "bytes_total": 20971520, "error_code": null }
  ]
}
```

`telegram_sends` lists the first sends to a Telegram chat (`POST /assets/{id}/share/telegram`) this engine is working
on: `preparing` while the file is read from the cloud and decrypted, `sending` with bytes uploaded, and `failed` (with
`error_code`) for 10 minutes after a failure, so a send that went wrong after the dialog closed is still visible. A
send that goes through disappears, and a reused copy never shows. Active sends report `summary: "uploading"`. The list
is in memory only and is never synced.

`paused_on_battery` is `true` when `summary` is `paused` only because the computer runs on battery with "Pause on
battery" on (not paused by the person), so clients can say why ("En pausa por batería").

Activity counts each completed blob once in batch totals and ETA. A job closed to schedule a replacement while
the blob is still local contributes zero completed bytes and files.

`uploads.bytes_per_second` is the live upload speed over the last 10 s, measured as bytes are handed to Telegram in
the process that serves the request (`bento-adapters/src/upload_meter.rs`); the engine runs API and worker in one
process on every platform. It is `null` when that process never uploaded and for downloads, and `0` when uploads
exist but nothing moved lately. Android polls only this endpoint every 2 s while Actividad or the account sheet is on
screen and something is moving.

`uploads.seconds_since_progress` counts from the last time an upload of that process started, sent bytes or finished
(`null` when it never uploaded); clients call uploads stuck after a few minutes of it while work is pending (desktop:
3 min, since encrypting a large file sends nothing for a while). `current_bytes_done`/`current_bytes_total` are the
plaintext bytes sent and the size of the original going up now, set only while exactly one original upload runs.
`wait_seconds` is what is left of a Telegram flood wait holding uploads back, of any length (the `flood_wait`
attention item only appears past 60 s); `null` when nothing waits or no upload is pending.

Security attention items:

- `new_device` (id `new_device:<device_id>`, `title_key` `activity.attention.new_device`, action `open_devices`, params `{device_id, name, first_seen_at}`): "Se añadió «{name}» a tu nube". Cleared by `POST /devices/{id}/acknowledge` or by removing the device.
- `device_removed` (id `device_removed`, `title_key` `activity.attention.device_removed`, action `open_settings`): another device removed this one; the vault is `locked` with `reason: "device_removed"` and re-joining goes through pairing (with a fresh device identity) or the recovery code.
- `recovery_kit` with `params.reason = "stale"`: the pinned header still wraps an older key epoch ("genera un nuevo kit"): `POST /vault/recovery-code` (rotate) fixes it.
- `clock_skew` (id `clock_skew`, `title_key` `activity.attention.clock_skew`, action `none`, params `{direction: "ahead" | "behind", skew_seconds, skew_minutes}`): this device's clock is more than 5 minutes off Telegram's, so other devices ignore its changes (`ahead`) or it ignores theirs (`behind`): "Ajusta la fecha y hora de este equipo (automática)". It clears by itself once the clock is fixed and the device posts or sees a recent message.

## Trash and cache

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/trash` | `?cursor&limit` | `{items: [{id, type: "asset|folder", name, size_bytes, deleted_at, purge_at, thumbnail_url}], next_cursor}` |
| POST | `/trash/restore` | `{ids}` | `{restored}` |
| POST | `/trash/purge` | `{ids}` | `{purged, deferred}` deletes remote blobs (all parts) and local copies; `deferred` lists the ids whose remote delete failed, retried by a `trash_purge` job |
| POST | `/trash/empty` | – | `{purged, deferred}` (same shape; a single retry job covers all deferred ids) |

`DELETE /assets/{id}` and folder delete move items to trash. The worker's periodic loop purges items older than `trash_retention_days` (default 30).

## Content streaming

`GET /assets/{id}/content` streams decrypted bytes with `Accept-Ranges: bytes`, `Range` support (206), correct `Content-Type`, and `Content-Disposition: inline`. It never loads originals into grids. `/assets/{id}/download` stays as the attachment download.

`GET /assets/{id}/playback` serves a video's playback copy the same way (`video/mp4`), but a remote copy always streams
by ranges through the stream chunk cache, whatever its size (`architecture/video-playback-copies.md` §5).

Remote originals up to 32 MiB (`FULL_FETCH_THRESHOLD_BYTES`) are downloaded whole into the blob cache
(`data/cache/blobs`) on first open and then served from disk. Larger ones stream by range: every remote read covers one
whole 1 MiB-aligned chunk of the plaintext (`STREAM_CHUNK_BYTES`), downloading only the v2 segments that chunk needs,
and the chunk is kept in the stream chunk cache (`data/cache/stream/<blob_id>/<index>.chunk`, 512 MiB, least recently
used first out). A repeated or overlapping range (the browser re-reading an MP4's `moov` box at the end of the file,
seeking, reopening the viewer) is served from disk without touching Telegram, and concurrent requests for one chunk
share a single download. For remote originals the response reads ahead up to 4 chunks concurrently (in order) so
playback is not limited by one chunk's latency; local files are read sequentially.

## Telegram sharing and import

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/telegram/chats` | `?query&limit` | `{items: [{id, title, kind: "saved|user|group|channel"}]}` |
| POST | `/assets/{id}/share/telegram` | `{chat_id, caption?, version?: "original|playback"}` | `{sent: true, reused}` |
| GET | `/telegram/import/media` | `?chat_id&cursor&kind=photo|video|document|all` | `{items: [{message_id, kind, filename, size_bytes, date}], next_cursor}` |
| POST | `/telegram/import` | `{chat_id, message_ids? , all?: bool}` | `{job_id, queued}` |

Sharing answers once the file is in the chat. The first send of a file decrypts and uploads it; Bento then remembers
where that plaintext copy is (device-local `sync_state` key `telegram_copy:<sha256>`, `{chat_id, message_id, filename,
size_bytes}`) and later sends of the same content, to any chat, send Telegram's document again without uploading
(`reused: true`). A copy only stands in for a file of the same name and size; when its message is gone the file is
uploaded again. Documents imported from a chat start with the message they came from (compressed photos do not).
`version: "playback"` sends a video's 720p playback copy (404 `playback_unavailable` without one). MP4 and MOV videos go
as streamable videos with their duration and size, so they play inline. The send runs in its own task, so a client
that stops waiting does not cancel it.

## Development only

`POST /dev/fake-telegram/approve-login` approves the pending fake QR login. The router is always mounted (hidden from the OpenAPI schema), but the route answers 404 unless `storage_backend=fake` and `environment != "production"`.
