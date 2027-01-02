# Telegram-First Architecture

Binding contract for the Telegram-first storage and sync design.

## Decisions

- Bento connects to the user's own Telegram account through MTProto using **grammers** (Rust, inside the engine); the session is stored in the Telethon `StringSession` format, so sessions created by earlier releases keep working. There is no Bot API, BotFather setup, `telegram-bot-api` server, or webhook.
- Bento ships its own `api_id`/`api_hash` as build configuration (`BENTO_TELEGRAM_API_ID`, `BENTO_TELEGRAM_API_HASH`). Users never see them. Dev builds read the same environment variables.
- A **vault** is a set of private channels created and owned by the user's account. Libraries shared between several accounts are specified separately in [`shared-spaces.md`](shared-spaces.md) (on by default); this document describes the personal vault. Every device is an independent Telegram authorization plus a local SQLite replica.
- Telegram is the blob store **and** the replication transport. Local SQLite remains the per-device source of truth for reads; the encrypted Sync channel is the replication log.
- Everything that leaves the device is encrypted. Telegram learns ciphertext sizes and timing only; sizes are not padded, so they reveal plaintext sizes ([threat model](../security/threat-model.md)). Filenames, folder names, MIME types, metadata, OCR text, and embeddings never leave in plaintext.
- Device pairing uses an end-to-end encrypted handshake (SPAKE2 + AES-GCM) through a stateless **pairing relay** (Cloudflare Worker + Durable Object, `apps/relay`) or, as fallback, through the Sync channel itself.
- No backend database is hosted. The relay keeps only ephemeral in-memory/DO room state for at most 10 minutes.
- Storage backends: `local` (device only, no sync) and `telegram` (MTProto vault). `fake` is a filesystem-backed Telegram simulator for development, demos, and multi-process tests; it is never selectable in packaged release builds.

## Telegram Terms Compliance

- Product name never contains "Telegram". UI copy says "conecta tu cuenta de Telegram" and the about/legal pages state that Bento uses the Telegram API.
- Each build uses Bento's own `api_id`. Never use data from Telegram to train or fine-tune models; local OCR/embeddings index the user's own files only.
- Enforcement: `assets.origin` (device-local, never synced; migration `0005`) is `device`, `telegram_inbox`, or `telegram_import`, and NULL for assets received from other devices. Local `telegram_inbox` and `telegram_import` assets never get OCR/embedding jobs and are rejected by the indexing services. Peer assets (`origin` is NULL) may be indexed on desktop when `index_peer_assets` is enabled **only** if synced `asset_sources` proves a non-Telegram device source (`phone_folder`, `folder_backup`, `upload`, `share`)—fail-closed: assets with no sources or only `telegram` are always skipped—and peer OCR uses `BlobKind.PREVIEW` only (never downloading originals). Filename, type, and date search keep working for every asset.
- Respect `FLOOD_WAIT_X` and slow mode; never parallelize beyond the policy below; never automate actions on chats the user did not choose.

## Process Topology

```txt
Electron main ──► engine sidecar (bento-sidecar: API + worker tasks) ─┬─► MTProto client (grammers)
                                                                    └─► local SQLite + data dir
engine ──► pairing relay (wss, optional, only during pairing)
```

- One Telegram session per device, persisted in the key store as a Telethon-format `StringSession` string (`telegram.session`). Each engine process builds its own in-memory client from it and rebuilds the client when the stored string changes, so client state is never shared. Desktop, the CLI daemon and Android run API and worker in one process; a separate `bento-sidecar worker` process works the same way. Only the worker runs long-lived update handlers (sync pull, inbox). The API performs request/response calls (login, share, import listing, pairing).
- Login happens in the API. After authorization, the API stores the new session string in the key store and asks the worker to reload (job `account_reload`).

## Key Store (`KeyStorePort`)

Secrets created at runtime (Telegram session, vault keyring, device private key) never travel through the renderer or HTTP.

- `WrappedFileKeyStore` persists each named secret as `data/secure/<name>.bin` = AES-256-GCM(device_wrapping_key, value, aad=name), mode `0600`, atomic replace.
- Desktop: Electron main generates a 32-byte `BENTO_DEVICE_WRAPPING_KEY` on first launch, stores it with `safeStorage`, and passes it to the engine sidecar in the spawn environment only.
- Headless: `BENTO_DEVICE_WRAPPING_KEY` env var; if absent, generate `data/secure/wrapping.key` (`0600`) and report a `doctor` warning ("protege esta carpeta").
- Headless with a passphrase (`bento key protect`, `bento setup --passphrase`): the key lives only as `data/secure/wrapping.key.sealed` = JSON `{version: 1, kdf: "argon2id", m_cost: 65536, t_cost: 3, p_cost: 1, salt, nonce, ciphertext}`, AES-256-GCM under Argon2id(passphrase), AAD `bento/v1/wrapping-key-sealed`. The sealed file is written and verified before the plain file is deleted. The engine takes the passphrase from `BENTO_KEY_PASSPHRASE` (moved out of the environment at start) or the file named by `BENTO_KEY_PASSPHRASE_FILE`; without one it fails closed with `key_locked`, and a wrong one is `key_passphrase_invalid`. `bento daemon start` asks for it on a terminal and hands it to the daemon.
- Names: `telegram.session`, `vault.keyring`, `device.identity` (X25519 private key + device id), `pairing.pending` (transient).

## Vault Layout In Telegram

Created by `VaultTransportPort.create_vault` with `channels.CreateChannelRequest(broadcast=True)`:

| Role | Title | About marker | Visibility |
|---|---|---|---|
| files | `Bento · Archivos` | `bento:v1:files:<vault_id>` | muted, archived |
| sync | `Bento · Sync` | `bento:v1:sync:<vault_id>` | muted, archived |
| inbox | `Bento · Bandeja` | `bento:v1:inbox:<vault_id>` | muted, not archived |

- All three channels are added to a chat folder titled `Bento` (`messages.UpdateDialogFilterRequest`).
- About text also contains a human line: "Creado por Bento. No borres ni edites estos mensajes."
- Discovery: iterate dialogs, keep channels where the user is creator and the title starts with `Bento`, then read the full channel `about` and match markers. One vault per account in v1; if several exist, report the others in status. `created_at` is unauthenticated until the MAC is checked, so it only orders candidates: headers with naive (timezone-less) timestamps are not candidates, a device holding a keyring picks the newest candidate whose MAC its keyring verifies, and a recovery unlock tries every candidate (newest first) and opens the one whose wrap the code unwraps and whose MAC the unwrapped keyring verifies at its own current epoch.

## Cryptography

All primitives come from `cryptography` and `spake2`.

### Keyring

- Vault master key `VMK_e`: 32 random bytes per key epoch `e` (starting at 1).
- Keyring: `{"vault_id": str, "current_epoch": int, "keys": {"<epoch>": base64url(VMK)}}` serialized as canonical JSON (sorted keys, no spaces).
- Subkeys: `HKDF-SHA256(ikm=VMK_e, salt=vault_id_utf8, info="bento/v1/<purpose>", length=32)` with purposes `blob`, `sync`, `snapshot`, `header-mac`, `device-record`.

### Envelope (`seal`/`open`) for sync batches, snapshots, inbox state, device records

```txt
"BENV" | version u8 = 1 | purpose u8 | epoch u32 BE | nonce 12B | AES-256-GCM(ciphertext || tag 16B)
AAD = the 22-byte prefix (magic..nonce) || caller aad
```

Purpose codes: `1=sync`, `2=snapshot`, `3=device-record`, `4=pairing`. Payloads are zlib-compressed JSON before sealing.

### Blob format v2 (streaming AEAD)

Used for every original, thumbnail, preview and video playback copy
([video-playback-copies.md](video-playback-copies.md)) uploaded to Telegram.

```txt
header = "BNT2" | version u8 = 2 | epoch u32 BE | file_salt 16B | segment_size u32 BE | nonce_prefix 7B   (36 bytes)
file_key = HKDF-SHA256(ikm=blob_subkey(epoch), salt=file_salt, info="bento/v1/blob-file", length=32)
segment i (0-based) = AES-256-GCM(file_key, nonce = nonce_prefix || u32 BE(i) || u8(last ? 1 : 0), aad = header) → ciphertext || tag
```

- `segment_size` default 1 MiB (1,048,576). Every segment except the last carries exactly `segment_size` plaintext bytes. Empty plaintext produces one final empty segment.
- Ciphertext offset of segment `i` = `36 + i * (segment_size + 16)`. This enables range decryption for video streaming and resumable/partial downloads.
- Reordering, truncation, and extension are detected by the index and last-flag nonce construction.
- The plaintext sha256 is stored in the catalog and verified after full decryption.
- The header carries a random `file_salt`, so `cipher_header_sha256` = b64url SHA-256 of the 36-byte header names one encryption of one file. It is set on upload, synced in the `blob` op, and every remote download and range read compares it (constant time) before decrypting a segment: a ciphertext swapped for another file sealed with the same vault keys fails with `IntegrityError("blob_header")`, also on range reads where the plaintext sha256 is never checked. Refs synced before the field existed (NULL) are not compared until their first full download: once every segment authenticates and the plaintext sha256 matches the ref, the device pins that ciphertext's header digest on its local ref (only where it is NULL, without a sync op), so later range reads on that device reject a swap. Refs without a plaintext sha256 and legacy v1 blobs are never pinned.
- Legacy v1 (`BENTOENC\x01`, single GCM stream) stays decryptable; it is never written again.

### Recovery code

- 20 random bytes (160 bits) + 20-bit checksum (first 20 bits of SHA-256 of the secret) = 180 bits, Crockford Base32 (36 chars), shown as 9 groups of 4: `K7QM-3XRA-...`.
- Parsing upper-cases, ignores spaces/dashes, maps `O→0`, `I/L→1`, and rejects bad checksums with a "revisa el código" error.
- `recovery_wrap_key = HKDF-SHA256(ikm=secret, salt="bento/v1/recovery", info=vault_id, length=32)`; the header stores `AES-256-GCM(recovery_wrap_key, keyring_json)` with AAD `vault_id`.
- Devices never persist the recovery secret. Rotating keys requires generating a new recovery code (see Devices).

### Device identity and sealed boxes

- Each device has an X25519 key pair and a `device_id` (`dev_<uuid4 hex>`).
- `seal_for_device(recipient_pub, plaintext, aad)`: ephemeral X25519, `HKDF(shared, salt=eph_pub||recipient_pub, info="bento/v1/sealed-box")`, AES-256-GCM with random nonce. Output `"BBOX" | version u8 | eph_pub 32B | nonce 12B | ciphertext||tag`.

### Header

The Sync channel's pinned message is a JSON text message (≤ 4096 chars):

```json
{"bento": "vault-header", "v": 1, "vault_id": "vlt_...", "created_at": "ISO-8601",
 "layout": {"files": <channel_id>, "sync": <channel_id>, "inbox": <channel_id>},
 "current_epoch": 1,
 "recovery": {"alg": "hkdf-aesgcm-v1", "nonce": "b64url", "wrapped_keyring": "b64url", "confirmed_at": "ISO-8601 (optional)"},
 "snapshot": {"message_id": 123, "covers_through_message_id": 456, "created_at": "ISO-8601", "sha256": "b64url"} | null,
 "mac": "b64url HMAC-SHA256(header-mac subkey, canonical JSON without mac)"}
```

- New headers are posted and pinned; older header messages are then deleted because they carry the keyring wrapped by superseded recovery codes. The header just replaced (the pinned message read before publishing) is deleted right away; the scan for leftovers from failed cleanups (best effort, resumable cursor per device, which on a device's first header update can walk the whole Sync channel) runs in the background so it never delays a removal or a new kit. The current header and newer ones are never deleted.
- An **edited** pinned header is invalid: Bento never edits it (a new header is a new message), while a removed device with a live session can edit any channel post. `read_header_text` returns nothing for it, so bootstrap (replays the channel), recovery kit status, `read_header`, `update_header` (`IntegrityError("vault_header")`), and pairing behave as when the header is deleted or unpinned, which the same session could do anyway.
- `snapshot.sha256` (unpadded base64url SHA-256 of the `.bsnap` document bytes, MAC-covered) binds the snapshot document to the header. Every new pointer carries it; it is omitted only in pointers written before it existed (so their MAC still verifies); such a pointer is not trusted at bootstrap and `update_header` drops it the next time a device rewrites the header.
- `recovery.confirmed_at` (optional ISO-8601, MAC-covered, omitted while unset) records that the current recovery code was saved (kit confirmation or an unlock with the code). It is vault-wide: every device reports `recovery_kit_saved` from it, and every new wrap (rotation, device removal) starts without it.
- Devices with a keyring verify the MAC and ignore headers with invalid MACs. A device that unlocks via recovery code verifies the MAC after unwrapping, at the epoch the wrap opened (`header.current_epoch == keyring.current_epoch`).
- **Current header**: bootstrap, recovery kit status, and `read_header` accept the pinned header only when it is MACed with this device's current epoch; removed devices keep older epochs and can MAC and pin older headers.
- `update_header` builds on the pinned header at the current epoch, or one epoch back only when the mutation brings a fresh recovery wrap (the device that rotated, or anyone generating a new kit after an unfinished rotation). It never carries `recovery` forward from an older-epoch header (that wrap holds a keyring without the current key): such an update fails with `IntegrityError("vault_header_stale")`, and status reports `recovery_kit_saved: false, recovery_kit_stale: true` (Activity `recovery_kit` item with `params.reason = "stale"`: "genera un nuevo kit"). An older-epoch base keeps its `snapshot` pointer only when this process verified that header while its epoch was current (the rotating device reads it right before rotating); otherwise the pointer is dropped and new devices replay the Sync channel until the next snapshot.

## Sync Protocol

### Space scoping (migration 0015)

The vault is stored locally as the **space `personal`** ([`shared-spaces.md`](shared-spaces.md) § Sync engine), so later shared spaces reuse the same engine. Nothing on the wire changes: `space_id` is a local routing column, never a synced field.

- Library rows carry `space_id` (`folders`, `assets`, `albums`, `blob_refs`, `thumbnail_packs`, `upload_sessions`, `backup_sources`, `content_imports`); child rows (album items, thumbnails, asset sources, blob parts, `asset_index`) belong to their parent's space.
- Sync bookkeeping is per space: `sync_outbox.space_id`, and `space_id` leads the primary keys of `sync_field_clocks`, `sync_purged` and `sync_applied_batches`. Change capture writes each op to the outbox of its row's space.
- Per-space state keys live in `space_sync_state (space_id, key)`: the engine keys reset when the vault changes (`initial_publish`, `last_applied_message_id`, `epoch_floor`, `removed_device_ids`, `last_push_at`, `last_pull_at`, `ops_since_snapshot`, `last_snapshot_at`, `bootstrap`, `snapshot_requested_at`, `skipped_messages`, `last_skipped`, `skipped_ops`, `own_batch_message_ids`), the loop state `loop`, every `vault.*` key of the vault session (`vault.layout`, `vault.created_at`, `vault.keyring_revision`, the recovery kit marks, `vault.header_cleanup_after.<vault_id>`, ...) and the Inbox cursors `inbox.cursor.<vault_id>`. `bento_domain::sync_state` (`is_space_scoped`) is the single rule; `sync_state` keeps the device-wide keys (`last_hlc`, `capture`, `device_removed`, `clock_skew`, `last_notice`, `sync_requested_at`, pending index journals, backup, flood wait, worker failure, activity). In this document, `sync_state.<key>` names a key wherever it is stored.
- The worker runs one sync loop per mounted space (today only `personal`), each with its own engine and stores. A loop
  retries failed cycles itself; when it ends with an error (it could not record a failure in `sync_state`, such as
  `database is locked`), the worker logs it and starts it again after 2 s, doubling up to 120 s (`supervise` in
  `bento-worker/src/sync_loop.rs`). When the personal vault id changes, the personal engine resets the personal space's keys and outbox, never another space's.
- `SpaceSessionPort` (`bento_ports::spaces`) resolves a space's context; `VaultSessionPort` is the personal space's view. The blob store resolves the keyring by the blob ref's `space_id`; job payloads of `remote_upload`, `sync_snapshot`, `pack_thumbnails`, `trash_purge`, `backup_upload`, `space_rekey` and `space_unmount` carry `space_id` (missing = `personal`, for jobs queued before the upgrade).

### Entities and synced fields

| Entity | Key | Synced fields |
|---|---|---|
| `folder` | folder id | `name`, `parent_id`, `created_at`, `deleted_at` |
| `asset` | asset id | `kind`, `mode`, `folder_id`, `filename`, `original_filename`, `mime_type`, `size_bytes`, `sha256`, `taken_at`, `exif`, `favorite`, `created_at`, `deleted_at`, `taken_local`, `taken_offset_min`, `taken_source`, `width`, `height`, `duration_ms`, `gps_lat`, `gps_lon`, `camera_make`, `camera_model`, `media_subtype`, `motion_video_bytes`, `thumbhash`, `placement`, `rotation`, `replaced_by` |
| `album` | album id | `title`, `created_at`, `deleted_at` |
| `album_item` | `<album_id>:<asset_id>` | `album_id`, `asset_id`, `created_at`, `removed` |
| `asset_source` | `<asset_id>:<device_id>:<kind>:<label>` | `asset_id`, `device_id`, `kind`, `label`, `bucket_kind`, `added_at` (add-only; held like `album_item`; purged with its asset; a purged key cannot be re-added) |
| `blob` | blob id | `asset_id`, `kind`, `size_bytes`, `sha256`, `encryption_mode`, `key_epoch`, `format_version`, `cipher_header_sha256`, `parts` (list of `{index, channel_id, message_id, size_bytes}`) |
| `thumbnail` | thumbnail id | `asset_id`, `blob_id`, `width`, `height` |
| `thumbnail_pack` | pack id | `blob_id`, `asset_ids`, `min_taken_local`, `max_taken_local`, `entry_count`, `created_at`, `deleted_at` (see [`thumbnails.md`](thumbnails.md)) |
| `asset_index` | asset id | `ocr_text`, `pdf_pages` (list), `language`, `embedding` (`{provider, dimensions, vector_b64_f32}` or null), `faces` (`{model, items}` or null), `face_labels` (list of `{face, person, verdict}`; see [`../design/people.md`](../design/people.md)), `pets` and `pet_labels` (the same for cats and dogs; releases before 0.11 drop both fields, see [`../api/people-contract.md`](../api/people-contract.md)) |
| `device` | device id | `name`, `platform`, `public_key`, `telegram_auth_hash`, `added_at`, `removed_at` |
| `person` | person id | `name`, `hidden`, `merged_into`, `created_at`, `deleted_at` (personal space only; travels in batches of its own, which releases before 0.9 skip) |

`processing_state`, `origin`, the device rows' `introduced_by`/`first_seen_at`/`reviewed_at`, jobs, local cache paths, settings, and search index tables are device-local and never synced. Peers create received assets as `indexed`; the uploading device settles each asset to `indexed` (or `failed_partial` after a step failed for good) once no thumbnail/OCR/embedding job is left for it. Those jobs never save the whole asset they read at the start: they update only `processing_state` (and `thumbhash`) of the stored row, and never create a purged one again.

### Operations

```json
{
  "op": "<uuid4>",
  "hlc": "0001730000000000-000042-dev_ab12",
  "device": "dev_ab12",
  "entity": "asset",
  "id": "asset_...",
  "kind": "upsert|purge",
  "fields": { "filename": "a.jpg", "favorite": true }
}
```

- **HLC**: `<16-digit zero-padded unix ms>-<6-digit counter>-<device_id>`; string comparison equals causal order with device id tiebreak. Each device persists its last HLC and advances on every local op and on every received op. The physical part is at most `9999999999999999`; ticks saturate there instead of overflowing the format.
- **Bounded remote clocks**: a remote op is skipped (integrity warning, `sync_state.skipped_ops` += 1, the batch and cursor still advance) when its HLC is malformed or its physical time exceeds `min(Sync message date, local wall clock) + 5 min`. Snapshot fields whose clock exceeds `min(snapshot created_at, local clock) + 5 min` (and such purge records) are dropped. One poisoned op can therefore never freeze an entity on every device.
- **Clock skew warning**: Telegram dates every message when it receives it. Right after posting a batch or snapshot, `wall clock before the post − message date` measures this device's clock against Telegram's; a listed message dated more than 5 min after the local clock proves it is behind, and one dated within 5 min of it proves it is not ahead. Beyond 5 min either way (ahead: peers drop this device's ops; behind: it drops theirs) the worker stores `sync_state.clock_skew = {skew_ms, message_id, at}` (`skew_ms > 0` ahead). `/sync/status` then reports `error.code = "clock_skew"` (with `details {direction, skew_seconds}`) unless the loop reports another error, and Activity shows a `clock_skew` item (action `none`: the person fixes the device clock). The next own post within bounds clears it, and so does a recent listed message while the flag says ahead. Ops published while the clock ran ahead stay dropped by peers.
- **Repair**: a stored field clock or device HLC that is malformed or beyond `local clock + 5 min` (written before the bound existed) counts as absent: the next genuine remote or local op overwrites it, and local ticks clamp the device HLC to the wall clock, so local writes never fail on a bad stored clock. A device whose wall clock jumps back by more than 5 minutes resets its HLC to wall time (peers would reject its old clocks anyway).
- **Merge**: last-writer-wins per field. A field is applied only if `op.hlc > field_clock(entity, id, field)`. Deletion is the `deleted_at` field (trash), so a concurrent rename and delete both apply; restore sets `deleted_at = null` with a newer HLC.
- **Unknown fields** (forward compatibility): received ops and snapshot states drop fields (and their clocks) that this release does not know, instead of rejecting the batch or snapshot; local ops are still validated strictly against `SYNCED_FIELDS`. Unknown entity kinds still invalidate the batch. Releases before this rule skip a whole batch on an unknown field (and advance the cursor, so unrelated ops in it are lost there for good) and fall back from such a snapshot to a full replay, so a new synced field ships in two phases: (1) a release that tolerates unknown fields, keeping the new column device-local; (2) once every supported release tolerates them, the field joins `SYNCED_FIELDS` and the mapping.
- **Pending phase 2**: folder pins (`folders.pin_position`, migration `0016`, `docs/design/drive-explorer.md`) are device-local for now; change capture ignores them. They join `SYNCED_FIELDS[folder]` (last writer wins like `name`) once every supported release tolerates unknown fields.
- **Purge** is terminal: removes the entity locally, records `(space, entity, id, hlc)` in `sync_purged`, and ignores any later op for it. Only the dated folders of shared spaces can come back ([shared-spaces.md](shared-spaces.md), "Dated folders come back").
- **Folder cycles**: applying a `parent_id` that would create a cycle (or points to a purged/missing folder) moves the folder to the root and records a local notice; the op still advances clocks so every device converges identically.
- **Duplicate content**: two devices uploading the same sha256 concurrently produce two assets; nothing is merged automatically and there is no duplicate cleanup.
- **Missing references** (asset in unknown folder, blob for unknown asset) are applied as-is; readers treat unknown parents as root until the parent arrives.
- **Device registry** (the trust anchor of key grants, so stricter than LWW): a registered non-empty `public_key` never changes through sync; this device's own row only takes `removed_at` from peers; `device` purges (ops and snapshot tombstones) are ignored; `removed_at = null` is ignored for ids in `sync_state.removed_device_ids`. A row first created on this device by sync data records `introduced_by` (the sending device, or the snapshot's creator), `first_seen_at`, and `reviewed_at` (set immediately for snapshot rows and rows seen while bootstrapping, which predate this device). Active rows with `introduced_by` set and no `reviewed_at` raise an Activity `new_device` item until `POST /devices/{id}/acknowledge`.

### Change capture

- `ChangeCapture` (`bento_adapters::sync::capture`), a commit hook of the `Database`, reads the rows a session wrote through its helpers (`insert`/`upsert`/`update_where`/`delete_where`) in the synced tables (folders, assets, albums, album items, blob refs, blob parts, thumbnails), diffs changed synced columns, assigns an HLC, and inserts rows into `sync_outbox` in the same transaction. Raw SQL on the connection is not captured.
- The API and the worker (and any separate worker process) capture into the same database, and the device HLC (`sync_state.last_hlc`), field clocks and other `sync_state` keys are read-modify-write. A transaction takes the SQLite write lock (a no-op `UPDATE sync_state`) before it reads them, so a concurrent writer waits for its commit instead of acting on stale rows.
- Sessions that apply remote ops carry the `sync_apply` flag; capture skips them, so remote ops never echo.
- `asset_index` ops are emitted explicitly by the OCR, text extraction (document text goes out as `ocr_text`/`pdf_pages`) and embedding application services after a successful index write. When their fields exceed 1 MiB of JSON, `ocr_text` is cut to 512 KiB and `pdf_pages` to 512 KiB in total (encoded JSON; pages in order, the last one cut, later ones left out) before they are recorded, and the same cut applies to full-state publishes, snapshots, and outbox rows recorded before the cap. Peers index that part only; the device that ran OCR keeps its full local index.
- Capture is disabled when the vault is not configured (storage `local`) so local-only users pay nothing.

### Batches

- The worker's sync loop flushes its space's `sync_outbox` rows when it holds ≥1 op and the oldest op is ≥3 s old, or ≥256 ops, or ≥512 KiB of JSON.
- Batch payload: `{"bento": "sync-batch", "v": 1, "batch": "<uuid4>", "device": "<device_id>", "ops": [...]}` → zlib → `seal(purpose=sync, epoch=current)` → uploaded as a document named `<uuid4>.bsync` to the Sync channel. Outbox rows are deleted only after Telegram confirms the message.
- Sender size rule: a batch holds at most 512 KiB of op JSON, or a single larger op. An op over 4 MiB (Bento produces none: see `asset_index`) is dropped with a warning instead of published, since receivers would skip its whole batch. Before posting, a batch whose JSON exceeds the receivers' 16 MiB inflate limit or whose sealed document exceeds their 8 MiB document limit is split in halves (a guard; planning keeps batches far below both).
- Pull: list Sync messages with `id > last_applied_message_id` in ascending order, download `.bsync` documents, open, skip batches whose `device` is self (but advance the cursor), apply ops in HLC order inside one `sync_apply` transaction per batch, record `batch` ids in `sync_applied_batches` (per space) for idempotency, then advance the cursor.
- **Edited messages**: Bento never edits Sync messages, and every session of the account (including a removed device's) can edit a channel post, even replace its document. Transports report `edited` from Telegram's `edit_date` (MTProto `message.edit_date`, set on every edit whatever `edit_hide` says) and refuse to download the document of an edited message (`IntegrityError("sync_message_edited")`, re-checked on the freshly fetched message). The pull skips edited batches, keys messages, and headers (reason `edited`, counted in `skipped_messages`, cursor advances, an integrity warning with the message id only); edited snapshots fail at bootstrap and edited pairing messages are ignored by the pairing service.
- Untrusted input limits: the listed `size_bytes` is checked before downloading (batch 8 MiB, keys 1 MiB, snapshot 512 MiB) and the transport re-checks the fetched message's document size before downloading (a message can be edited). A batch is inflated to at most 16 MiB of JSON. The epoch floor is checked on the envelope's public prefix before decrypting. A message that can never be processed (too large, malformed, unauthenticated, below the floor, rejected grant) is passed over: the cursor advances and `sync_state.skipped_messages` / `last_skipped {message_id, kind, reason, at}` record it; transient transport errors still retry.
- Own batches: after Telegram confirms a batch, its message id is kept in `sync_state.own_batch_message_ids` until pulled. Own batches are skipped without decrypting; an own batch that lands below the floor is the only below-floor batch that is decrypted, and its ops are queued again under the current epoch.
- Real time: the worker subscribes to new-message updates for the Sync and Inbox channels; it also polls every 30 s and on network regain.

### Snapshots

- Created by the worker after 2,000 applied ops or 24 h since the last snapshot, whichever comes first, only if this device has applied everything up to the current tip.
- Payload: JSON lines of every synced entity's full current fields **plus field clocks** and the purge list, zlib, `seal(purpose=snapshot)`, uploaded as `<uuid4>.bsnap`; then a new header points to it with `covers_through_message_id` and the document's `sha256`.
- Bootstrap of a new device: read header (current epoch only) → unlock keyring → download snapshot → apply with clocks → set the epoch floor to `(snapshot envelope epoch, covers_through_message_id)` → pull ops after `covers_through_message_id` → enqueue thumbnail downloads lazily. Search indexes rebuild locally from `asset_index` data without re-running OCR/embeddings.
- Floor at bootstrap: a snapshot's creator held its sealing epoch `s` when it had processed everything through `covers` (keys are stored only after their keys message is posted), so batches sealed below `s` and posted after `covers` are not genuine. The sealing epoch, not the keyring's current epoch, is used: when the rotation came after `covers`, older-epoch batches between `covers` and the keys message are genuine, and the pull raises the floor when it reaches that keys message.
- The bootstrap checks the downloaded document against the pointer's `sha256` (constant time) before decrypting it. A pointer without a digest (`snapshot_sha256_missing`), a mismatch (`snapshot_sha256`, e.g. Telegram serving other bytes without an edit mark), an edited snapshot message (`edited`), or a snapshot that fails to download within limits, open, or parse is counted as skipped and the device replays the Sync channel from the start instead (never retried in a loop).

### Rate and size policy

- Three upload streams and three heavy download streams per device by default (`telegram_parallel_transfers`, max 4; the desktop/CLI worker runs one upload lane per stream, Android's bounded runs keep one), plus a dedicated fast thumbnail lane (default 3, max 4; see [`thumbnails.md`](thumbnails.md)). Each blob part spreads over dedicated zero-gzip, `Full`, `TCP_NODELAY` upload connections on the same authorization (`UPLOAD_CONNECTIONS`, 8 on desktop/CLI and 4 on Android, keeping the main connection free for `send_document`, Sync and Inbox), which close after a minute idle. Multi-part blobs stream each part slice directly from the ciphertext file without copying it to a separate temporary file. Batches and headers share a 1 message / 2 s budget per channel.
- The v2 ciphertext stream is split into parts of `telegram_part_size_mb` (default 512 MiB, max 1,950 MiB; 3,900 MiB allowed when `premium`). Each part is one document named `<random>.bpart`. Parts are byte slices of one continuous ciphertext stream, so a range read maps a ciphertext offset to `(part, offset_in_part)`. A blob has at most 10,000 parts, all in the Files channel of its vault: parts anywhere else are neither read nor deleted ([rules](shared-spaces.md#which-messages-a-blob-may-touch)).
- Uploads are resumable at part granularity: an `upload_sessions` row persists `file_salt`, `nonce_prefix`, epoch, and completed part message ids, so a restarted upload re-encrypts deterministically and skips completed parts.
- `FLOOD_WAIT_X` sleeps exactly `X` seconds plus jitter and surfaces "Telegram pidió esperar N min" in status when `X > 60`.

## Pairing Protocol

### Code format

`<nameplate>-<secret1>-<secret2>`: three groups of 4 Crockford Base32 chars, e.g. `K7Q2-MXR9-T4WA`. The nameplate (20 bits) addresses the relay room; the remaining 40 bits are the SPAKE2 password. Links: `bento://join?v=1&c=K7Q2-MXR9-T4WA`; web form `https://<site>/join#v=1&c=K7Q2-MXR9-T4WA` (fragment never reaches a server) whose page offers "Abrir Bento". QR codes encode the `bento://` link.

### Relay flow (preferred)

1. **Host** (existing device, Ajustes › Dispositivos › Añadir) creates a random nameplate and secret, connects `wss://<relay>/v1/rooms/<nameplate>?role=host`. On `nameplate_taken` it regenerates.
2. **Guest** (new device, "Ya uso Bento") enters/scans the code and connects with `role=guest`.
3. Both run SPAKE2 (`SPAKE2_A` host / `SPAKE2_B` guest, password = secret groups normalized, `idA=b"bento-host"`, `idB=b"bento-guest"`), then exchange key confirmations `HMAC-SHA256(K, "host-confirm"|"guest-confirm")`. Any mismatch aborts and burns the code.
4. Session keys: `HKDF(K, info="bento/v1/pairing/h2g" | "g2h")`; frames are AES-256-GCM with counter nonces. SAS: 4 emojis from `HKDF(K, info="bento/v1/pairing/sas")` over a fixed 64-emoji list (24 bits) shown on both screens.
5. Guest → host: `join_request {device_id, device_name, platform, public_key, app_version, telegram: {authorized: bool, login_token_b64?: str}}`. If the guest is not signed in to Telegram it starts a QR login and forwards the token, refreshing it with `login_token` frames before expiry (~30 s).
6. Host UI shows "¿Añadir «Portátil · Linux»?" with the same emojis. On approval:
   - If a login token is present, the host calls `auth.acceptLoginToken`. On `AUTH_TOKEN_EXPIRED` it sends `need_login_token`; on any other failure it sends `telegram_login_failed {reason}` and the guest shows its own Telegram QR (scan with phone), then sends `telegram_ready`.
   - Host sends `vault_grant {vault_id, layout, sealed_keyring}` where `sealed_keyring = seal_for_device(guest.public_key, keyring_json, aad=vault_id)`.
   - Host records the `device` entity (op) for the guest.
7. Guest stores keyring and layout, sends `done`, both close. Guest bootstraps from the snapshot.

### Reverse relay flow (the new device shows the code)

Same frames, SPAKE2 roles, SAS, and messages as the relay flow; only who creates the code and opens the room changes. It exists so a laptop can show a QR that the phone scans (nothing typed). It is the default entry on both sides: the desktop join screen opens on its QR (a join link that prefills a code opens the code field instead), and Android's Añadir dispositivo opens on the scanner, with «Mostrar mi código» for the original flow.

1. **Guest** (new device, "Mostrar un código para escanear") creates the nameplate and secret and connects `role=guest&mode=open`; on `nameplate_taken` it regenerates (same budget as the host). It shows a QR of `bento://add?v=1&c=<code>` plus the code as text, and waits up to the room TTL. `bento://add` is deliberately not a join link and has no web form: a paired phone's system camera must not open it, and no deep link may start the host side.
2. **Host** (existing device, Ajustes › Dispositivos › Añadir › "Escanear código del otro equipo", or typing it) connects `role=host&mode=join`. A host joining a host-opened room, or a guest joining a guest-opened room, gets `room_not_found`.
3. From here steps 3–7 of the relay flow run unchanged: SPAKE2 (`SPAKE2_A` is still the host), `join_request` from the guest, "¿Añadir «…»?" with the emojis on the host, `vault_grant`, `done`.

Security: SPAKE2 authenticates both ends whoever generated the password, as long as the code travels over a trusted channel (the host's camera pointed at the user's own screen). The new risk is a host scanning an attacker's code ("escanea esto"); the host side is therefore only started from the in-app scanner or code field, the scanner says "Escanea solo un código que esté en tu propio equipo", and the explicit "¿Añadir «…»?" approval with matching emojis on both screens stays mandatory.

### Sync-channel fallback

Used when the relay is unreachable or disabled. Requires the guest to sign in to Telegram first.

Everyone with write access to the Sync channel can take part: Telegram itself, and a removed device whose Telegram session is still alive. Commit-then-reveal stops them from grinding ephemeral keys to match the 24-bit SAS, and **the guest confirms the emojis itself** before it opens any grant, so answering a request first gains an attacker nothing.

0. The guest picks the vault from `find_vaults`: exactly one layout with a readable header (not edited, timezone-aware timestamps) whose `vault_id` and `layout` match; `created_at` orders nothing. With none it fails `vault_not_found`; with several it fails `pairing_vault_ambiguous` and never chooses (whoever can create channels in the account could otherwise steer it). The relay flow and the recovery code still work.
1. Guest posts plaintext JSON `pair_request {request_id, device_id, device_name, platform, public_key, commitment, confirm?}` where `commitment = b64url(SHA-256("bento/v1/pair-commit" || eph_guest_pub || public_key || request_id))`.
2. Online devices show a non-blocking prompt. On "Revisar", the host posts `pair_offer {request_id, eph_pub: eph_host_pub, devices?: n}` (`devices` = its count of active devices, a hint for the guest).
3. The guest takes **only the first** `pair_offer` it sees for its request and posts `pair_reveal {request_id, eph_pub: eph_guest_pub, offer: eph_host_pub}`; later offers are ignored. The host verifies the commitment and rejects mismatches.
4. Both compute the SAS with `HKDF(X25519(eph_host, eph_guest), salt = SHA-256(request_id || public_key || eph_guest_pub || eph_host_pub), info = "bento/v1/pairing/fallback-sas")` and display the emojis. The guest also shows the vault's `created_at` (from the header it discovered) and the offer's `devices` count.
5. **Both users confirm.** On the host, "Añadir" posts `pair_grant {request_id, grant}` with `grant = b64url(nonce 12B || AES-256-GCM(grant_key, nonce, sealed_keyring, aad = request_id))`, where `grant_key = HKDF(X25519(eph_host, eph_guest), salt = the SAS transcript hash of step 4, info = "bento/v1/pairing/fallback-grant", length = 32)` and `sealed_keyring = seal_for_device(public_key, keyring_json, aad = request_id)` (defence in depth). On the guest, the session stays `awaiting_approval` until the user presses "Coinciden" (`POST /pairing/{id}/confirm`, state `approving`); "No coinciden" cancels it. Grants that arrive earlier are kept unopened (at most 16).
6. After the confirmation the guest opens only grants whose AES-GCM verifies under the grant key of the confirmed offer (anyone with channel access can post a grant, so the others are ignored), then checks that the pinned header is at the granted keyring's current epoch (`header.current_epoch == keyring.current_epoch`; a removed device can MAC and pin older-epoch headers), that the keyring MACs it, and that it still names the same layout and `created_at` it showed, and installs. Requests expire after 15 minutes; the guest deletes its own pairing messages after completion.
7. Edited pairing messages (request, offer, reveal, grant, reject) are ignored by host and guest: Bento never edits them, and an edit could swap an offer's key after the guest compared emojis.

Number confirmation ("Aprobar desde mi teléfono"). Current guests send `confirm: "number"` in the request. Both sides then also derive a two-digit number, `10 + (u64_be(HKDF(X25519(eph_host, eph_guest), salt = the step-4 transcript hash, info = "bento/v1/pairing/fallback-number", length = 8)) mod 90)`. The guest shows the number; the host never shows it: the person reads it on the new device's screen and types it on the host (Android asks for the screen lock or fingerprint first). The right number posts the grant as in step 5; a wrong one posts `pair_reject {reason: "number_mismatch"}`, and both sides end `failed` with `pairing_number_mismatch`, so a second guess needs a new request. The guest learns of the approval when a grant opens under the answered offer's key (`host_approved`) and still asks "¿Fuiste tú?" before installing it, which keeps step 5's guarantee that the guest confirms itself: an attacker who intercepts the request (Telegram, or a removed device that still has a session) would have to make the person type a number they cannot see, 1 in 90 per attempt, and every failed attempt is visible as a rejected request. The host screen also warns that Bento never asks for the number, and the request starts only on the new device. Hosts without number support ignore `confirm` and review with emojis; the guest keeps the emojis one tap away for them.

Host-side signals:

- When the guest's reveal answers another offer (it names a different `offer`, or it is older than this host's offer), or a `pair_grant`/`pair_reject` from someone else appears, the host session ends `failed` with `pairing_request_taken` and the request is no longer listed. Reviewing a request whose guest already revealed fails the same way at once. The UI says "Otro dispositivo respondió a esta solicitud. Si no fuiste tú, cancela en el equipo nuevo."
- If an attacker posts a grant before any device reviewed, hosts stop listing the request (they cannot tell it from another device's approval); the guest still shows emojis no device of the user shows and accepts nothing without "Coinciden".

Why the relay flow stays host-confirmed only: SPAKE2 with the 40-bit code that the host displays and the user types authenticates both ends, and a wrong guess burns the code, so a guest that completes key confirmation already knows it reached the device that showed the code. Its SAS is a secondary check for the host.

### Phone sign-in ("Entrar con mi teléfono")

The new device asks only for the Telegram phone number; the account's other devices get a push "¿Estás entrando en
Bento?" and the person types there the number shown on the new screen. It reuses the reverse relay flow, so nothing new is
trusted: SPAKE2 still authenticates both ends, and the mailbox only carries the code.

1. **Registration.** Each signed-in device with an unlocked vault registers in the relay mailbox of its own account's
   number (`pairing-relay-contract.md` § Phone mailboxes): a random device id and bearer secret, kept with the bucket in
   the key store (`pairing.phone_mailbox`), plus an optional push address (Android: a UnifiedPush endpoint, else an FCM
   token). It registers when it first lists requests and renews daily; signing out drops it.
2. **Request.** The new device (`POST /pairing/phone {phone}`) opens a reverse-flow room (`role=guest&mode=open`) and
   posts `{v: 1, code, device_name, platform}` to the mailbox, sealed with a key stretched from the phone number. It
   shows "Abre Bento en tu teléfono", with the room's QR one tap away for the in-app scanner.
3. **Wake-up.** The relay pushes `{"t":"bento_mailbox"}` to every device of the bucket. A device reads the mailbox
   (`POST /pairing/phone/wake`, also every 15 s while requests are listed) and keeps only requests that open with its
   own account's number; each becomes a host request with id `phone_…` and the usual `pairing_request` notification.
4. **Review.** "Revisar" joins the room as host (`/pairing/add-device` with number confirmation). Both sides derive a
   two-digit number from the SPAKE2 key, `10 + (u64_be(HKDF(K, info = "bento/v1/pairing/number", length = 8)) mod
   90)`. The new device shows it; the host never does, and the person types it there (Android asks for the screen lock
   first). A wrong number sends a rejection with `number_mismatch` and both sides end `failed` with
   `pairing_number_mismatch`.
5. **Telegram.** The host signs the new device in through its login token as in step 6 of the relay flow. Before it
   installs anything the new device checks that the signed-in account's number is the one typed; otherwise it signs out
   and fails `pairing_phone_mismatch`, so a request answered by another account never installs a foreign vault.

Without a mailbox (relay down or too old: `503 pairing_relay_unavailable`) the new device falls back to connecting
Telegram itself and the Sync-channel request with number confirmation.

Threats: anyone who knows a number can send its devices a request. Approving needs the number on the new device's
screen, typed (1 in 90 blind); the host screen warns that Bento never asks for the number; and a wrong number or "No fui
yo" ends the request and makes that device ignore phone requests for 15 minutes (`PHONE_PAUSE_SECONDS`), so repeated
requests cannot wear the person down. Codes, QR and the Sync-channel request keep working meanwhile. The relay sees a 16-bit bucket shared by many accounts, request
times and push addresses; an operator who reads its storage could try the bucket's numbers against a sealed request
(slowed by PBKDF2, 200 000 iterations, and bounded by the 10-minute lifetime), and would gain only a pairing code that
still needs the person's tap. This is the one place where the relay keeps data longer than a pairing: push addresses
for up to 30 days.

### Recovery

A signed-in device with the recovery code unwraps the keyring from the header. This also works when no other device exists.

## Devices, Removal, Key Rotation

- Each device publishes its `device` entity after joining, including `telegram_auth_hash` from `account.GetAuthorizationsRequest` (current session).
- Removing a device (from any other device):
  0. `GET /devices/{id}/removal-preview` lists the active devices that would receive the new keys. Any device holding the vault keys can add registry rows through sync, so the person can leave unknown devices out (`exclude_device_ids`): they are marked removed too, listed in `removed_device_ids`, and get no grant; their Telegram sessions are not closed (a forged row may carry another device's session hash or model name).
  1. Mark `removed_at` (op).
  2. `account.ResetAuthorizationRequest(hash)`; if Telegram refuses because this session is too new, show "Podrás cerrarla desde Telegram › Dispositivos" and continue. This runs concurrently with step 3.
  3. Rotate: create `VMK_{e+1}`, post a `keys` message to Sync with `{epoch, grants: {device_id: seal_for_device(pub, keyring_json)}}` for every remaining active device, publish a new header wrapped with a **new recovery code**, and show the new recovery kit immediately (mandatory step).
  4. New data uses the new epoch. Copy explains that files the removed device already downloaded cannot be erased remotely.
  5. The rotating device records the new kit as not saved (`VaultService.remember_recovery_kit`); the person confirms it by typing the whole code back, which must open the new header's wrap.
  6. `GET /devices/removal` reports the running step (`keys`, `grants`, `recovery_kit`) so clients can show progress; each step's duration is logged (`bento.devices`).
- Devices apply `keys` messages addressed to them and keep all epochs.
- Removal is final for a device id: a host refuses to pair a guest whose `device_id` is removed in its registry or listed in `sync_state.removed_device_ids` (`pairing_device_removed`), checked before the emojis and again before the grant, and pairing never clears `removed_at`. The guest learns it through `rejected {reason: "device_removed"}` (relay) or `pair_reject {reason: "device_removed"}` (fallback) and must join again with a new identity.
- **Removed device**: a keys message for a newer epoch, from another active registry device (not removed, not this one), with no grant for this device or listing it in `removed_device_ids`, means this device was removed. Sync stops right before that message (it is read again after re-joining), the vault keyring is dropped from the key store (the local library stays), and `sync_state.device_removed = {device_id, epoch, message_id, by, at}` is set: `/vault` reports `locked` with `reason: "device_removed"`, `/sync/status` reports `paused` with `error.code = "device_removed"`, and Activity shows `device_removed` (action `open_settings`). Such a message cannot be authenticated by a device it leaves out; anyone who can post to the Sync channel can already deny service by deleting it, so a forged removal costs a re-pairing and nothing else.
- **Re-joining**: a device whose identity is removed (the `device_removed` flag names it, its own row has `removed_at`, or its id is in `removed_device_ids`) and that has no usable vault keys generates a fresh device identity before joining (pairing, recovery code); `install` does the same and clears the flag, so peers see a new device instead of re-activating a removed id.

## Inbox, Sharing, Import

- **Inbox**: anything posted or forwarded to `Bento · Bandeja` is imported by the worker: download → ingest as a normal upload (encrypt + store in Archivos) → react with ✅ on the inbox message → delete the inbox message after 24 h (setting `inbox_keep_hours`, default 24). Failures react with ⚠️ and appear in Actividad.
- **Share via Telegram**: user picks a recent chat/contact; the API decrypts the original locally and sends it as a document with the original filename. This is an explicit, user-initiated plaintext disclosure and is labelled as such. Once a file is in a chat, Telegram holds that plaintext copy: Bento remembers its message (device-local, by content sha256) and sends the same document to later chats without uploading again; documents imported from a chat reuse their source message. Bento never keeps a plaintext copy of its own in Telegram, and nothing in the vault changes ([endpoints](../api/telegram-first-endpoints.md#telegram-sharing-and-import)).
- **Import**: Saved Messages and user-chosen chats list photos/videos/documents; selected items import as assets through the ingestion service (`telegram_import` job). Original messages are untouched.

## Fake Telegram Cloud

`bento_adapters::fake_telegram` implements every Telegram port on a directory (`BENTO_FAKE_TELEGRAM_DIR`, default `data/fake-telegram`): JSON message logs per channel, document files, pinned ids, chats, and several accounts (Ana, the default, plus Carlos, Beto and Dani; `BENTO_FAKE_TELEGRAM_ACCOUNT` picks one per instance) with per-account dialogs, channel members, admin rights, invite links and join requests ([details](../design/telegram-first.md#fake-telegram-cloud-and-contract-notes)). QR login auto-approves after 2 s (or immediately via `POST /api/dev/fake-telegram/approve-login` when `environment != production`). Two Bento instances pointing to the same directory behave like two devices of one account, or like two people when they sign in to different accounts. It powers UI development, demos, and multi-device integration tests.

## Module Ownership Map (backend)

Rust modules of the engine crates (`apps/engine/crates/bento-*/src`):

- Contracts: `bento_domain` `account`, `vault`, `sync`, `pairing`, `devices`, `backup`, `trash`;
  `bento_ports` `telegram` (account, vault transport, chats), `sync`, `pairing`, `backup`, `trash`, `blob_store`.
- Crypto: `bento_domain::security`, `bento_ports::security`, `bento_ports::key_store`, `bento_adapters::security`.
- MTProto: `bento_adapters::telegram_mtproto`, `bento_infrastructure::mtproto`, `bento_application` `account`,
  `vault`, `sharing`, `telegram_import`, `inbox`.
- Sync: `bento_adapters::sync`, `bento_application::sync`.
- Pairing and devices: `bento_adapters::pairing`, `bento_application::pairing`, `bento_application::devices` (recovery
  unlock lives in `bento_application::vault`).
- Backup and trash: `bento_adapters::backup`, `bento_application::backup`, `bento_application::trash`.
- Development fake cloud: `bento_adapters::fake_telegram`.
- See `design/telegram-first.md` for the feature design.

## Integration Rules

These rules bind contributors working on the vault, sync, pairing and backup code. Shared seams are `bento_ports::vault` (`VaultSessionPort`), `bento_ports::content` (`AssetContentPort`), `bento_ports::sync` (`SyncStatusProviderPort`), and the factories in `bento_infrastructure::services`; each factory is implemented by one module and everything else depends only on the port.

### Storage pipeline (local-first)

- Ingestion (web upload, Send-to, inbox, import, folder backup) always writes the plaintext original to the local blob store first and responds immediately. When the vault is ready, the backup pipeline enqueues `remote_upload` with priority `thumbnail / thumbnail_pack (1) > original (2) > preview (3)` and newest-first (`taken_local DESC`) ordering (see [`thumbnails.md`](thumbnails.md)).
- `remote_upload` uses `RemoteBlobStorePort.store` (MTProto adapter): v2-encrypt with the current epoch, split into parts, upload, persist `upload_sessions` progress for resume, then update the blob ref to `backend=telegram` with `parts`, `key_epoch`, `format_version=2`. The local plaintext file becomes a cache entry (`cache_entries`) eligible for LRU eviction.
- Storage and transport failures use the upload job’s bounded retry policy (eight attempts with backoff), including
  each member of a failed album. Exhaustion leaves the local copy and a manual retry in Activity. Explicit Telegram
  flood waits schedule a delayed job without consuming an attempt.
- Small blobs (thumbnails/previews) are uploaded in albums of up to 10 documents per request (`RemotePartStorePort` batch helper) to reduce message count.
- Downloads (`/download`, `/content`, thumbnails on other devices, sharing) go through `AssetContentPort`, which serves the local cache or fetches from Telegram (full or by range) and records cache access.
- Bandwidth limiting (`backup_bandwidth_limit_kbps`) is a token bucket inside the MTProto transfer layer. `Pausar respaldo` pauses folder-backup scanning and `backup_upload` jobs only; manual uploads continue.
- When a vault becomes ready on a device that already has local data, the pipeline enqueues `remote_upload` for every local-only blob and the sync engine publishes full-state upserts for every entity (initial publish).

### Sync capture details

- Tracked models: `FolderModel`, `AssetModel`, `AlbumModel`, `AlbumAssetModel`, `AssetSourceModel`, `BlobRefModel` (only rows with `backend == "telegram"`), `BlobPartModel` (folded into the parent `blob` op's `parts` field), `ThumbnailModel`, `ThumbnailPackModel`, `DeviceModel` (synced columns only; `is_current` and `last_seen_at` stay local).
- Hold rule: the flush withholds `asset`, `thumbnail`, `album_item`, `asset_source`, and `asset_index` ops whose asset has no remote original yet, and releases them right after that asset's `blob` op, so peers never see assets they cannot download. `thumbnail` ops are additionally held until their own `blob_id` is remote (`backend == "telegram"`, never `local_*`), and `thumbnail_pack` ops are held until their pack `blob_id` is remote.
- Deleting an `AssetModel`/`FolderModel` row (trash purge) produces a `purge` op.
- `asset_source` rows are add-only: a local delete is a `purge` of the source key, an asset purge removes its sources on every device, and a purged key cannot be re-added.
- Applying `asset_index` updates `asset_text`/FTS and the vector index through the existing search adapters. Receiving desktops with `index_peer_assets` enabled may trigger preview-only OCR (for peer images without completed OCR) and embeddings (for eligible peer assets missing vectors or receiving updated OCR text), then publish the resulting `asset_index` back to peers; Android and devices with `index_peer_assets=false` never index remote assets.

### Keys messages

`.bkeys` documents in the Sync channel contain canonical JSON (not sealed as a whole). Sealed boxes are anonymous and every device of the account (including a removed one whose Telegram session is still alive) can post to Sync, so each grant is also authenticated by its sender's static device key:

```json
{
  "bento": "keys",
  "v": 2,
  "vault_id": "vlt_…",
  "epoch": 2,
  "sender_device_id": "dev_a1",
  "removed_device_ids": ["dev_c3"],
  "grants": {
    "dev_b2": {
      "sealed": "<b64url seal_for_device(pub_b2, keyring_bytes, aad=vault_id)>",
      "auth": "<grant_auth(sender identity, pub_b2, auth_payload)>"
    }
  }
}
```

- `grant_auth(identity, peer_pub, payload)` = b64url `HMAC-SHA256(HKDF-SHA256(X25519(identity.private, peer_pub), salt = min(pub_sender, pub_recipient) || max(...), info = "bento/v1/keys-grant-auth"), payload)`; verification is constant time.
- `auth_payload` = canonical JSON `{"bento": "keys-grant", "v": 2, "vault_id", "epoch", "sender_device_id", "recipient_device_id", "removed_device_ids", "sealed"}` (the whole message context plus that recipient's b64url box), so no field of the message can be edited or a box swapped.
- Writer (`DeviceService`): one grant per remaining active device (itself included) except the ones the person excluded; `removed_device_ids` lists the removed device, every excluded device, and every device the registry already knows as removed. Device ids are `dev_…`; removed ids never appear as sender or recipient.
- Apply (sync loop, `bento_application::sync::keys`): only `v == 2` (v1 and unknown versions are skipped). Epochs move exactly one step: a grant for `current + 1` is merged, one for `current` must agree with the keys already held (nothing new), and anything older (`keys_epoch_stale`) or further ahead (`keys_epoch_gap`) is rejected. The grant addressed to this device is accepted only when the sender is this device or an active device of the local registry, is not in the `sync_state` key `removed_device_ids` (every id listed by an accepted keys message), and `auth` verifies with the sender's registered public key; only then is the box opened and merged (it must agree with every key already held; nothing older is dropped) and persisted via `VaultSessionPort.update_keyring`.
- An accepted message adds its `removed_device_ids` to `sync_state.removed_device_ids` and sets `removed_at` locally on registry rows not removed yet (a `device` op; already removed rows are left untouched), so grants from those devices stay rejected even when the removal op arrives later or a stale op re-activates the row. Rejected or unaddressed messages change nothing but the epoch floor, which only rises to epochs this device already holds, except that a newer-epoch message from another active device that leaves this device out marks it removed (§ Devices, Removal, Key Rotation).
- An edited keys message is skipped before it is read (§ Batches, edited messages): it can neither re-key nor remove a device. A removed device that edits a genuine rotation only denies that rotation, as deleting it would.

Pairing (`.bpair`) messages are skipped by the sync loop; the pairing service reads them with its own cursor.

### Device registration

`VaultSessionPort` (MTProto adapter) registers the current device (`devices` row with `is_current = true`, name defaulting to `<hostname> · <OS>`, X25519 public key, current Telegram authorization hash) whenever a vault is created, unlocked with a recovery code, or installed from a pairing grant. Listing, renaming, removal, and key rotation belong to `DeviceService` (`application/devices.py`).

### Crypto format decisions

- Envelope AAD is the full 22-byte prefix plus caller AAD; sealed boxes (`BBOX` v1) use the 49-byte prefix plus caller AAD.
- Keys grants (`.bkeys` v2) are sender-authenticated with `grant_auth` (static X25519 → HKDF `bento/v1/keys-grant-auth` → HMAC-SHA256 over the canonical grant context); v1 anonymous grants are rejected.
- Pairing envelopes use subkey `info="bento/v1/pairing"`. Base64url is unpadded everywhere; decoding is strict.
- Blob v2 has `max(1, ceil(P/S))` segments (an exact multiple ends on a full last segment); segment size is capped at 64 MiB; unknown epochs raise `IntegrityError`.
- Relay pairing frames always carry their type byte; message counters are implicit; any failure poisons the session.
- Headers are MACed with the keyring's current epoch and `current_epoch` must equal it. Readers treat a header as current only at their own current epoch (see § Header).
- After a rotation to epoch `e` observed at Sync message `M`, devices reject batches, snapshots, and headers sealed with an epoch `< e` posted after `M` (a removed device keeps old keys). Bootstrap starts the floor at `(snapshot sealing epoch, covers_through_message_id)`. Batches are rejected from the envelope prefix, before decryption.
- `open_json` takes a per-call inflation limit (`max_json_bytes`); batches use 16 MiB, snapshots the adapter default (1 GiB).
- Header timestamps (`created_at`, `snapshot.created_at`, `recovery.confirmed_at`) must carry a timezone; naive values make the header invalid.
- `snapshot.sha256` is unpadded base64url of exactly 32 bytes (43 chars); any other value makes the header invalid. It is the SHA-256 of the sealed `.bsnap` envelope as uploaded.
- Resumed uploads must verify the source's sha256 and size before reusing saved `file_salt`/`nonce_prefix` (nonce reuse otherwise).
