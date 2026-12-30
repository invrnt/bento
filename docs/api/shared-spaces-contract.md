# Shared Spaces — HTTP and Implementation Contract

Binding for the implementation of [`architecture/shared-spaces.md`](../architecture/shared-spaces.md). The engine side is complete since Stage 36b and the HTTP shapes are frozen: the clients (Stages 37–39) start at [For the clients](#13-for-the-clients). Names, fields, routes and codes here are fixed; a needed change is recorded in the pull request for maintainer review instead of improvised. Existing libraries are migrated in place: 0.1.x has users, so every schema change keeps their data.

Paths: `ENGINE` = `apps/engine/crates` (backend modules are named by crate, e.g. `bento-domain/src/spaces.rs`), `AND` = `apps/android`, `WEB` = `apps/web/src`.

All routes live under `/api`, use the error model in [`error-model.md`](error-model.md), and never return keys, invite secrets or member private keys. An invite link is returned only by the request that creates it and by the owner's invite listing.

## 1. Feature flag

Setting `spaces_enabled` (boolean, env `BENTO_SPACES_ENABLED`, default `true`; `false` turns them off). While it is `false`: `GET /spaces` lists only the personal space with `enabled: false`, every other `/spaces` route answers `404 spaces_disabled`, the `space` parameter accepts only `personal`, and no client shows a shared-space entry point. The schema migration and the space-scoped sync engine are active regardless. Turning it on makes the device read once the personal `space_membership` and `space_invite` entities it passed over, without downloading the library again. That reading never holds personal sync back: see *Entities passed over* in the [architecture](../architecture/shared-spaces.md).

As implemented (Stage 35a): `Settings.spaces_enabled`, read only from the environment variable. It is not in the
settings registry, so `/settings` neither shows nor changes it and a stored value is ignored. While it is off, or
storage is `local`, or the build has no Telegram credentials, `Services::shared_spaces()` is `None`: no lifecycle service, no shared sync loop, no personal
`space_membership` or `space_invite` op, and `space_rekey` / `space_unmount` jobs succeed without doing anything. Rows
of a database that had it on stay untouched. Any other `/spaces` route, `/spaces/personal` included, answers
`spaces_disabled` then, before it looks at the path, query or body, so also when those are not valid.

## 2. Storage (migration `0015_spaces`)

New tables:

| Table | Columns |
|---|---|
| `spaces` | `id` PK (`personal` or `spc_…`), `kind` (`personal`, `shared`), `name`, `color`, `role` (`owner`, `member`), `owner_user_id`, `files_channel_id`, `sync_channel_id`, `state` (`active`, `bootstrapping`, `left`, `removed`, `closed`), `created_at`, `joined_at`, `ended_at`, `notify` (bool, default true), `updated_at` |
| `space_members` | PK `(space_id, user_id)`, `name`, `username`, `role`, `sign_pub`, `box_pub`, `key_version`, `added_at`, `removed_at`, `left_at`, `verified_fingerprint` (local), `avatar_checked_at` (local) |
| `space_invites` | `id` PK, `space_id`, `created_at`, `expires_at`, `sync_link`, `files_link`, `state` (`open`, `approved`, `completed`, `revoked`, `expired`), `approved_user_id`, `completed_at` (the local view of the personal `space_invite` entity; `sync_link` and `files_link` are never written and stay null: the link secret and both links are in the key store as `space.invite.<id>`) |
| `space_invite_requests` | PK `(invite_id, user_id)`, `name`, `username`, `is_contact` (0, 1, or 2 when it is not known), `requested_at`, `state` (`pending`, `approved`, `dismissed`) (local, refreshed from Telegram) |
| `space_joins` | `id` PK (`join_…`), `space_id`, `invite_id`, `name`, `color`, `owner_name`, `owner_user_id`, `state`, `error_code`, `created_at`, `expires_at`, `updated_at` (local; the whole link and the new member keys in the key store as `space.join.<id>`) |
| `space_events` | PK `(space_id, user_id, day, kind)`, `count`, `last_at`, `sample_asset_ids` (JSON, ≤ 4) (local) |
| `space_sync_state` | PK `(space_id, key)`, `value`, `updated_at` |

Changed tables:

- `space_id` (`String`, NOT NULL, default `personal`, indexed) on `folders`, `assets`, `albums`, `blob_refs`, `thumbnail_packs`, `upload_sessions`, `backup_sources` (the destination), `content_imports`, `sync_outbox`.
- `space_id` joins the primary key of `sync_field_clocks`, `sync_purged` and `sync_applied_batches`.
- `added_by_user_id`, `deleted_by_user_id` (nullable `BigInteger`) on `folders`, `assets`, `albums`; always null in the personal space.
- The vault-scoped `sync_state` keys (`VAULT_SCOPED_KEYS`, `vault.layout`, `vault.created_at`, the keyring revision and the per-vault cursors) move to `space_sync_state` under `personal`. Device-wide keys (`last_hlc`, backup, flood wait, worker failure, activity) stay in `sync_state`.
- The `spaces` row `personal` always exists (kind `personal`, role `owner`).

Stage 34 implementation notes (shared spaces; binding until amended):

- Space-scoped state keys of a shared space (`space_sync_state`): `capture` (its attach marker
  `{"vault_id": space_id, "device_id"}`, written by the space's sync engine on `prepare`; change capture of that space
  starts with it), `owner.keys` (the owner key anchor, `OwnerKeys` JSON), `space.deleted_at` (the synced
  `space.deleted_at`, which `spaces` has no column for), `space.removed` (set once an owner keys message removed this
  person; that space's sync stops). In the personal space, `space.entity.<entity>:<id>` holds the non-secret fields and
  clocks of `space_membership` / `space_invite`, `space.entity.index` lists them, and `space.entity.read`
  (`{through, floor}`) says up to which Sync message they were read. It lags behind the cursor while the flag is off.
- `space_members.sign_pub` / `box_pub` hold unpadded base64url, as in `member` ops.
- `space.keys_missing` (`{epoch, message_id, commitment, sender?}`, commitment in base64url) marks a keys message whose key this
  device could not get. It is written with the message's registry effect and `epoch_floor`, and `space.removed` with
  that of the removal, in one transaction (`SpaceRegistryPort::apply_keys_effect`).
- The key store's `space.<space_id>.pending` and `space_membership.keys.pending` are lists: every re-key of this person
  not yet decided, `[{epoch, key_version, sign_priv, box_priv}]`.
- `immutable` also covers an upsert that would rewrite the content of an asset another member created (its existing
  `blob` and `thumbnail` rows, a new `original` blob, the `asset` fields that identify the content).
- Skip reasons: whole signed batches `signature`, `member_unknown`, `member_removed`, `key_version`; keys messages
  `edited`, `space`, `epoch`, `sender`, `signature`, `removal`, `rekey`, `readmission`, `grants`, `grant`, `invalid_keys`; refused ops
  (`skipped_ops`) `owner_required`, `self_required`, `creator_required`, `immutable`, `owner_protected`, `wrong_space`,
  `invalid`.

Stage 35a implementation notes (binding until amended). State keys added; all are JSON unless noted, none holds a secret:

| Key | Scope | Value |
|---|---|---|
| `space.steps` | personal | `{"<space_id>": {create?: {name, color, created_at, creation_id?}, removals?: [{user_id, from_epoch, started_at}], rekeys?: [{device_id, from_version, held_since?}], repair?: epoch, leave?: ISO, leave_discards?: true, delete?: ISO}}`; a space without steps has no entry |
| `space.creations` | personal | `{"<creation_id>": {space_id, at}}`: finished creations a client named, for 30 days, 100 at most |
| `space.invite_outcomes` | space, owner | `{"<invite_id>": {result, user_id, readmission, finished_at}}`: how each invitation ended on this device, for 30 days |
| `space.join.<join_id>` | personal | `{readmission, sync_channel_id, files_channel_id, posting, after, foreign_grant, published, refused, refusals, links_checked_at, watching, withdrawn, granted}`; `readmission`: see `Join`, written before the request is sent; `watching`: the join is over but its keys are kept because its hello may still be granted |
| `space.entity.devices` | personal | `["dev_…"]`: devices the last full publish of the personal entities covered |
| `space.entity.snapshot_at` | personal | text: `last_snapshot_at` of the last snapshot known to carry them |
| `space.sync_requested_at` | space | text: "sync now" marker of that space's loop |
| `space.epoch_gap` | space | `[{message_id, epoch, by, owner}]` |
| `space.lost_epochs` | space | `[{epoch, commitment, message_id, sender?, scanned, key_version?, deferred?}]`; `deferred` is the first share for a later version of this person's keys than `key_version` |
| `space.share_epochs` | space | `[{epoch, message_id}]` |
| `space.removed_users` | space | `{"<user_id>": epoch}`: the last accepted keys message that removed each person |
| `space.reserved_creators` | space | `{"<entity>:<id>": user_id}`, at most 10,000 and 2,000 of one person |
| `space.own_digests` | space | `{"<message_id>": digest}`: the documents behind `own_batch_message_ids`, so that only what this device posted is sent again |
| `space.posted_keys` | space | `{epoch, message_id}` of the last keys message this device posted |
| `space.snapshot_epoch` | space, owner | number: the epoch a snapshot was last asked for |
| `space.hello.<invite_id>` | space, owner | `{from, after, hellos: {<user_id>: {message_id, name, username, key_version, sign_pub, box_pub}}, granted?, shut_out?, approved_keys?: {user_id, sign_pub, readmission}, overflowed, read_again_for?, link_key_retired_at?, admission?: {user_id, looks, last, inside?}, settling}`; goes last when the invitation is closed |
| `space.placement.<entity>:<id>` | space | `{folder_id, hlc}`: the dated folder an `asset` or `folder` goes in once it is created again after its purge |
| `owner.retired` | space | `{"<version>": message_id}`: the accepted keys message that retired each owner key |
| `space.member_activity` | space, owner | `{"<user_id>": {message_id, key_version}}`: the last batch each member signed |
| `space.access_failures` | space | `{count, first_at, last_at}` |
| `space.channels_met` | space | text `1`: both channels were asked about once, so they can be located later |
| `space.notices` | personal | `{"<space_id>": {owner_name?, unreadable_since?, news_since?, bulk_trash?: {"<user_id>": {start, count, noticed_at}}}}`: what an Activity notice needs once the space no longer says it (Stage 35b). `news_since`: when this device first caught up with the space (Stage 36b) |
| `space.news` | space | `{seen: {"<entry id>": {count, last_at}}, notified: {"<user_id>": {day, at}}}`: what this device showed and announced of what others did (§ 8, Stage 36b) |
| `space.forget_pending` | personal | text `1`: this device left the vault and keys of shared spaces may still be on it |

What each is for: [architecture](../architecture/shared-spaces.md#stage-35a-implementation-notes). They go with the space's
`space_sync_state`; `space.join.<id>` goes when its join ends, or later while it is `watching`. `space_members.verified_fingerprint` is the base64url of the
`sign_pub` that was compared (Stage 35b). `avatar_checked_at` is not written.

Key store names: `space.<space_id>.keyring`, `space.<space_id>.member`, `space.<space_id>.pending`, `space.invite.<invite_id>`, `space.join.<join_id>`. `vault.keyring` stays the personal keyring. `telegram.space_channels` holds the access hashes of the space channels; it goes when the account signs out. The value of `space.invite.<invite_id>` also has `kv`, the owner's key version in the link.

The `<space_id>`, `<invite_id>` and `<join_id>` in key store names are encoded by `bento-domain` `space_membership::key_store_id`, because key store names allow only `[a-z0-9._-]`: `-` becomes `--` and a capital `X` becomes `-x` (reversible). For example `spc_Ab-c` is stored as `space.spc_-ab--c.keyring` (Stage 34).

Job payloads that touch a space carry `space_id` (`remote_upload`, `sync_snapshot`, `pack_thumbnails`, `trash_purge`, `backup_upload`). New `JobType` values (append-only): `space_rekey` (also `device_id`, and `unrecorded: true` when the re-key could not be noted in `space.steps`) and `space_unmount` exist since Stage 35a ([jobs contract](jobs-events-contract.md)); `space_transfer` (`transfer_id`, `idx`, and `space_id`, the target space) since Stage 36b.

Migration `0019_space_transfers` (Stage 36b): `space_transfers`, `space_transfer_items` and `space_transfer_folders` (what each copy or move went through) and `backup_files.space_id` (where that file goes; `NULL` is the personal space). All of it is of this device and never synced. The `space_events` table of 0015 stays unused: what others did is read from the items themselves.

Migration `0020_trash_seen`: `trash_seen (entity, entity_id, space_id, deleted_at, seen_at, by_user_id)`, when this device first saw a folder or asset of a shared space in the trash ([architecture](../architecture/shared-spaces.md#trash)). Device-local. What is in a shared trash at the upgrade counts from then.

What a synced value may be, and which messages the parts of a blob may name: [architecture](../architecture/shared-spaces.md#what-a-value-may-say).

Stage 32 implementation notes (personal space only; binding until amended):

- Space-scoped state keys are decided by `bento-domain/src/sync_state.rs` `is_space_scoped`: the `VAULT_SCOPED_KEYS`, the loop state `loop` (one loop per space), every `vault.*` key (including `vault.other_vaults` and `vault.session_lost_at`, which only the personal vault writes) and `inbox.cursor.*`. `capture` (the personal space's attach marker, read by change capture), `device_removed`, `clock_skew`, `last_notice`, `sync_requested_at` and the `pending_index:` journals stay device-wide in `sync_state`. A shared space will get its own attach marker in `space_sync_state` (Stage 34).
- Index journals of a non-personal space are keyed `pending_index:<space_id>/<batch>`; the personal ones keep their names.
- The applier ignores an op that points at a row of another space (the row itself, its asset or its album) and records no clock or tombstone for it; `device` ops apply only in the personal space.
- Upload session ids of the personal space keep their pre-0015 form (interrupted uploads resume after the upgrade); other spaces include the space id.

## 3. Scoping of existing routes

- Listing and search routes take `space`: a space id, `personal` (default), or `all` where noted. Routes: the photo routes (`GET /photos/timeline`, `/photos/timeline/index`, `/photos/memories`, `/photos/albums`, `/photos/cleanup`; favorites and documents are filters of these and of the drive), `GET /drive/items`, `GET /drive/tree`, `GET /drive/quick-access`, `GET /trash`, `GET /search` (`all` allowed; every hit then carries `space_id`), `GET /activity` (`all` is the default there).
- Creating routes take `space_id` in the body or multipart form (`POST /assets/upload`, `POST /drive/folders`, `POST /photos/albums`, `POST /android/imports`, `POST /telegram/import`). When a parent (`folder_id`, `album_id`) is given the space is the parent's and a different `space_id` is `400 space_mismatch`.
- A space this device does not have mounted (unknown, ended, or any shared one while the flag is off) is `404 space_not_found`, and so is `all` where it is not allowed. Reading needs the space mounted; changing something in it also needs its keys (`409 space_not_ready`).
- Routes addressed by an entity id act in that entity's space. Mixing spaces in one request (moving an asset to a folder of another space, adding it to an album of another space) is `400 space_mismatch`; clients offer copy or move between spaces instead (§ 7).
- Every asset, folder and album DTO gains `space_id` (non-required in OpenAPI with default `personal`, so generated clients that build DTOs keep compiling), and in shared spaces `added_by: {user_id, name} | null` and, in trash listings, `deleted_by: {user_id, name} | null`.
- `POST /trash/purge` and `POST /trash/empty` skip what this person may not purge and report it: `{purged: n, deferred: [id], kept: n}`. A single forbidden purge is `403 space_purge_not_allowed`.
- `POST /backup/sources` and `PATCH /backup/sources/{id}` accept `space_id`; `BackupSource` returns it. What it means: [backup contract § 3.6](photo-backup-contract.md#36-backup-into-a-shared-space).
- `GET /vault` is unchanged and describes the personal space. `GET /sync/status` gains `spaces: [{space_id, state, pending_ops, last_pull_at, bootstrap, error}]`; its top-level fields keep describing the personal space.

Built with Stage 35b:

- `GET /sync/status` lists every mounted shared space after the personal one.
- The purge rule. Someone may purge an item of a shared space when they organize it or added the item. An item nobody is
  recorded for may be purged only while this device has not sent it yet. A dated folder that came back after a purge is
  only for the organizer to purge again. A folder counts as one item: it stays whole when
  anything in it may not be purged. Purging by retention follows the same rule.
- `purge_at` is when this device will purge the item. In a shared space it counts from when this device first saw it in the
  trash, whatever `deleted_at` says, so two devices may show different dates. `deleted_at` is never later than that
  moment. Clients show the days left from `purge_at`, never from `deleted_at`.
- An item that cannot be purged now is in `deferred`, and the others go on.
- Items of a space that is not mounted here, or of any while the flag is off, stay in the trash and count as `kept`.
  Telegram is not asked, and the rest of the batch goes on.

Built with Stage 36a (`bento_application::spaces::access` decides, for the HTTP API, the worker and the CLI alike):

- `space` also on `GET /drive/resolve` (a path starts at the root of that space; an id must be in it when it is given)
  and `POST /trash/empty`. `space_id` also in the bodies of `POST /drive/folders/ensure`, `POST /assets/lookup` and
  `POST /photos/selection` (the space its `filter` reads). All default to `personal`.
- `GET /drive/items?folder_id=` without `space` lists the folder in its own space; with another one it is
  `space_mismatch`. The timeline filters `album:<id>` and `device:<id>` are read inside `space`, so a client passes the
  space of the album.
- A creating request without `space_id` takes the space of its parent, uploads included. An import takes the one of its
  folder or album; when that no longer exists the import starts and each item reports it.
- `next_cursor`, `first_cursor` and the memories' `cursor` belong to the space that gave them. In another one they are
  `400 validation_failed`. Those of the personal space keep their format; treat all of them as opaque.
- One request changes items of one space: `POST /photos/bulk`, `/photos/selection` and `/trash/restore` with items of
  two are `space_mismatch` and change nothing. `POST /trash/purge` decides item by item.
- Any member adds, renames, moves, favorites, edits, trashes and restores. Pins are of this device and need no keys.
- `added_by` is absent (not `null`) in the personal space and until this device knows it: something added here has no
  author until it is sent. In trash listings `deleted_by` follows the same rule. `name` is `null` while the member's name
  has not arrived.
- Copies are duplicates only within one space, for uploads and for `/assets/lookup`.
- `Fotos`, year and month folders exist per space. Their ids derive from the space and the date, so every member's device
  creates the same ones. Two folders a person names alike are two folders, as in the personal space.
- `GET /vault` `usage` counts the personal space only; `Space.usage` each shared one. Neither counts the trash.
- `GET /activity?space=` keeps the uploads, backups, imports and notices of that space. What holds the whole device back
  (a Telegram wait, a stopped worker) is in every one; downloads, the sync state, the recovery kit, the inbox
  and new devices are in `personal` and `all`. Speed is `null` while other spaces are sending too.
- `DELETE`/`PATCH`/`GET` by id, `POST /drive/paths` and thumbnails take no `space`: the item says which. That space must
  be mounted to read it too: details, content, downloads, thumbnails, albums, and `id:` references of `/drive/resolve`
  and `/drive/tree` are `404 space_not_found`; `/drive/paths` lists such ids as `missing`.
- An upload into a folder of a shared space that is in the trash or gone is `404 folder_not_found`, whatever the file. It
  never falls back to the personal space. In the personal space a duplicate is still answered before a missing folder.
- `GET /trash` answers `TrashListResponse`. Response fields the engine leaves out instead of sending `null` (`added_by`,
  `deleted_by`) carry `x-omitted-when-null` in the OpenAPI contract; the generated web types make them optional.
- Takeout imports, one-time imports without `space_id` and the cameras that `camera_auto` adds go to the personal space.

## 4. Spaces

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/spaces` | – | `{items: [Space], limit: 4, can_create: bool, enabled: bool}` (personal first, then by `joined_at`) |
| POST | `/spaces` | `{name, color, creation_id?}` | `Space` (creates the channels, keys and genesis; ≤ 10 s). `409 space_limit_reached`, `409 vault_not_ready` |
| GET | `/spaces/{id}` | – | `Space` |
| PATCH | `/spaces/{id}` | `{name?, color?, notify?}` | `Space`. `name`/`color` need the owner (`403 space_owner_required`); `notify` is this device's preference |
| DELETE | `/spaces/{id}` | `{confirm_name}` | `{deleted: true}` owner only; `400 space_confirm_mismatch` |
| POST | `/spaces/{id}/leave` | `{discard_pending?: bool}` | `{left: true}` member only; the owner gets `409 space_owner_cannot_leave`. `409 space_uploads_pending` (`details: {pending, uploads, changes}`) while this device holds something it has not sent, unless `discard_pending` |
| POST | `/spaces/{id}/dismiss` | – | `{dismissed: true}` removes an ended space (`left`, `removed`, `closed`) from the list |
| POST | `/spaces/{id}/repair` | – | `Space` owner only: rotates the keys for the current members |

`Space`:

```json
{"id": "spc_…", "kind": "personal|shared", "name": "Familia", "color": "green",
 "role": "owner|member", "state": "active|bootstrapping|left|removed|closed",
 "owner": {"user_id": 1, "name": "Ana"} | null,
 "members_count": 3, "created_at": "ISO", "joined_at": "ISO", "ended_at": "ISO" | null,
 "usage": {"files": 1200, "bytes": 52428800000},
 "bootstrap": {"done": 10, "total": 40} | null, "notify": true, "pending_requests": 1,
 "leaving": false, "deleting": false, "repairing": false, "pending_removals": [7],
 "error": {"code": "…", "message": "…", "details": {}} | null}
```

- `enabled` says whether shared spaces are on here (§ 1). When it is `false` the rest reads like a person without shared
  spaces, so clients decide with this field alone, never with `can_create`, which is also `false` while the personal
  vault is not ready or no place is left.
- `state` is `active` from the moment the space is mounted: no code path sets `bootstrapping` today. What says that the
  first download is still under way is `bootstrap` not being `null`.
- The personal space has `name: null` (clients show "Mi espacio"), `color: null`, `owner: null`.
- `color` is one of `indigo`, `shu`, `green`, `amber`: four `space-*` tokens that alias hues the design system already has (accent, shu, success, folder). The default is the first one no other space of this person uses.
- `pending_requests` (owner only) counts join requests awaiting a decision.
- `error.code` values for an active space: `space_keys_unreadable` (waiting for this person's other device or the owner), `space_keys_missing` (this person's grant for a new key was forged or unusable: the owner must repair access), plus the sync loop's own codes.
- For the owner, `space_keys_missing` comes with what `repair` would do, to say it before asking for a yes:
  `details: {"epoch": 3, "repair": {"removes": {"user_id": 7, "name": "Beto"} | null, "may_lose_content": true}}`.
  `removes` is the account that posted the epoch whose key is missing: a repair takes it out of the space, for good. It is
  null when nobody is removed (this same person posted it, that person is not in the space any more, or it is not known who
  did). `may_lose_content` is always true here: what was encrypted with the missing key stays unreadable for whoever lacks
  it. It is a forecast: another bad epoch that arrives during the repair takes out its author too. For members `details` is
  empty.

As implemented (Stage 35b, `bento_http::routes_spaces`). Every answer of a `/spaces` route that succeeds, except the
avatar, is `Cache-Control: no-store`. A change goes on when the client stops waiting for it:

- The personal vault is ready for spaces once it is open and this device's sync is attached to it (the `capture` marker),
  which the sync loop does moments after `POST /vault` or an unlock answers `ready`. Until then `can_create` is `false`,
  the preview's `reason` is `vault_not_ready`, and creating, joining, leaving, and everything only the owner may do
  answer `409 vault_not_ready` before anything is written or created in Telegram. The same request works later.
- `POST /spaces` with the name and color of a creation that stopped halfway resumes it. `503`-class failures leave the
  creation under way: the reconciler finishes it.
- `creation_id` makes creating safe to repeat: 1 to 64 of `A-Z a-z 0-9 _ -` (a UUID, say), made by the client once per
  form and sent again with every retry (`400 validation_failed`, `details.field: "creation_id"`, otherwise). The same id
  answers with the same space, in progress or done, also after a restart and whatever `name` and `color` say then; two ids
  are two spaces, even with the same name. This device remembers it for 30 days after the creation ended;
  `404 space_not_found` when that space was dismissed since. Without it, only a creation still under way is found again:
  once the reconciler finished it, the same request makes a second space.
- Leave, delete and repair return once the request is written down and tried; they may finish later.
  `Space` says so with `leaving`, `deleting`, `repairing` and `pending_removals` (user ids).
- `PATCH` with `name` or `color` and `notify` changes nothing when the first two are refused.
- `SharedSpaces::leave(space_id, discard_pending)`: `uploads` counts items whose original is only on this device,
  `changes` queued sync ops, `pending` both. The client asks the person and repeats the call with `discard_pending`. What
  is added after leaving was asked for still goes out first; an original added once the space knows this person left
  cannot, and holds the departure until the call is repeated with `discard_pending`.
- `DELETE /spaces/{id}` compares `confirm_name` with the name after trimming both. `POST …/leave` on a space that ended
  is `404 space_not_found`; `POST …/dismiss` on a mounted one is `validation_failed`, and `space_sync_pending`
  (`reason: cleanup`) while its content is still being deleted.
- `space_access_lost` is not a state of a mounted space: it is the error of a join whose space was gone before its
  first download ended. Until access counts as lost the space shows `storage_unavailable`; a channel missing from the
  chat list (`channel_not_listed`) never makes it count as lost.

## 5. Members

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/spaces/{id}/members` | `?include_former` | `{items: [Member]}` (owner first, then by `added_at`) |
| DELETE | `/spaces/{id}/members/{user_id}` | – | `{member: Member, telegram_removed: bool}` owner only. `409 space_owner_cannot_be_removed` |
| GET | `/spaces/{id}/members/{user_id}/avatar` | – | small JPEG or 404 (Telegram profile photo; `Cache-Control: private, max-age=300`) |
| POST | `/spaces/{id}/members/{user_id}/verify` | `{verified: bool, safety_emojis?: [str]}` | `Member` (records or clears the mark for the emojis currently shown). `409 space_request_changed` when `safety_emojis`, the ones that were on the screen, are not the member's now |

`Member`: `{user_id, name, username, role, me: bool, added_at, removed_at, left_at, verified: bool, safety_emojis: ["🐙", …10] | null, key_changed: bool}`. `safety_emojis` is null for `me`. `key_changed` is true when a mark was recorded for other keys.

As implemented: `telegram_removed` says whether Telegram took the account out of both channels in this
call; the removal is done only when `Space.pending_removals` no longer lists the person, and clients must not
show it as done before (S35-R7). Removing someone already removed answers `true`. Photos are read from Telegram on each
request, for members and for people with a request that was not dismissed (`space_member_not_found` otherwise); the
engine keeps no copy of them (`avatar_checked_at` is not written), and only the client may reuse an answer, for five
minutes. The real adapter finds none for someone it has not met since the process started.

`verify` writes down the signing key whose emojis were compared, on this device only (Stage 35b). `verified` is true
while it is the member's key, and `key_changed` when the member has another one now; `verified: false` clears the mark.
Nobody marks themselves (`400 validation_failed`).

When the emojis do not match, the organizer removes the person. **That Telegram account cannot join the same space again
in this version** (`space_former_member`, and its ban from the channels is permanent), so clients must not offer to
invite it again: the way on is a new space, or another Telegram account of that person.

## 6. Invitations

Owner side:

| Method | Path | Body | Response |
|---|---|---|---|
| POST | `/spaces/{id}/invites` | – | `Invite` with `link`, `web_link`, `qr`. `409 space_members_limit`, `409 space_invites_limit`, `409 space_keys_missing`, `409 space_sync_pending`, `503 telegram_unavailable` |
| GET | `/spaces/{id}/invites` | `?include_finished` | `{items: [Invite]}` open and approved invites, with their requests; with `include_finished=true`, also those that ended in the last 30 days |
| GET | `/spaces/{id}/invites/{invite_id}` | – | `Invite` in any state. `404 space_request_not_found` |
| DELETE | `/spaces/{id}/invites/{invite_id}` | – | `Invite` (`revoked`). `409 space_invite_used` once the person was registered with it |
| POST | `/spaces/{id}/invites/{invite_id}/approve` | `{user_id, sign_pub: base64url \| null, emojis_match: bool}` | `Invite` (`approved`). `404 space_request_not_found`, `409 space_request_changed`, `409 space_readmission_unconfirmed`, `409 space_invite_used`, `410 space_invite_expired`, `410 space_invite_revoked`, `409 space_already_member`, `409 space_former_member`, `409 space_members_limit`, `409 space_keys_missing`, `409 space_sync_pending` |
| POST | `/spaces/{id}/invites/{invite_id}/reject` | `{user_id}` | `Invite`. `404 space_request_not_found`, `409 space_invite_used` for the approved person |

`Invite`:

```json
{"id": "inv_…", "space_id": "spc_…", "state": "open|approved|completed|revoked|expired",
 "created_at": "ISO", "expires_at": "ISO",
 "link": "bento://invite?v=1&d=…" | null, "web_link": "https://…/invite#v=1&d=…" | null, "qr": QR | null,
 "requests": [{"user_id": 7, "name": "Carlos Ruiz", "username": "carlos", "is_contact": true, "requested_at": "ISO", "state": "pending|approved|dismissed"}],
 "readmissions": [{"user_id": 7, "sign_pub": "base64url", "safety_emojis": ["🐙", "…"]}], "introduced": [],
 "approved": {"user_id": 7, "name": "Carlos Ruiz"} | null,
 "outcome": {"result": "granted", "user_id": 7 | null, "readmission": false, "finished_at": "ISO" | null} | null}
```

`link`, `web_link` and `qr` are present while the invite is `open`. `web_link` is null without `public_site_url`. `qr` encodes `web_link` when there is one, else `link`; it is dense, so it has no hole for the logo (`logo_modules` is 0) and clients draw nothing over it. The requester's photo is `GET /spaces/{id}/members/{user_id}/avatar`, which also serves pending requesters.

- `is_contact` is null when it is not known: a readmission has no Telegram request that says it. Do not show it as "not
  in your contacts".
- `outcome` is null while the invitation is `open` or `approved`, and then says how it ended:

  | `result` | `state` | Meaning |
  |---|---|---|
  | `granted` | `completed` | `user_id` got the keys. Compare it with who was approved here: another device of the organizer may have let in someone else with the same link |
  | `cancelled` | `revoked` | The organizer cancelled it on this device |
  | `expired` | `expired` | Its days ended and nobody had been given the keys |
  | `keys_changed` | `revoked` | The organizer's keys changed after the link was sent: make a new one |
  | `keys_in_use` | `revoked` | A readmission that was not needed: that member still signs with the keys they have |
  | `member_gone` | `revoked` | The approved person left or was removed meanwhile |
  | `ended` | `revoked` | Another device of the organizer ended it, and this one does not know why |

  `readmission` says that it was for someone who was in the space already. `finished_at` is null when another device ended
  it. Only `granted` is a success: follow an approved invitation with `GET /spaces/{id}/invites/{invite_id}` until
  `outcome` is there. The reason is kept for 30 days on the device that ended it; after that, and on the others, `outcome`
  is what the state alone says.
- `readmissions` and `introduced` are lists of
  `{user_id, sign_pub, safety_emojis}`: the exact key each request comes with and the ten emojis of that key and the
  organizer's. `readmissions` has the requests of people who are active members already and lost their keys;
  `introduced`, the others whose device introduced itself.
- Approving binds to the key that was shown:
  `sign_pub` is the one in the list, or null when the request was in neither. `space_request_changed` when it is another
  one now: show the request again.
- Approving a readmission replaces the keys of all that person's devices. It needs `sign_pub` and `emojis_match: true`
  (`space_readmission_unconfirmed` otherwise), and the client sends that only after the person says that the emojis on
  both screens are the same. For anyone else `emojis_match` is optional and changes nothing.
  `space_already_member` is then only for the owner.
- Approving never marks anybody as verified, not even a readmission with `emojis_match`: that is only `verify` (§ 5).
- A readmission disappears, and its request is dismissed, when that member signs something with their current keys.
- `space_request_not_found` also answers for an invitation this space does not have, and for approving a request that
  was rejected: a rejection is final for that invitation.
- Approving, rejecting and cancelling take effect at once in the answer; what Telegram did not take then is repeated by
  the reconciler. An approved account that never introduced itself (Bento was not opened in time) is put out of the
  channels when the invitation ends, and a new invitation lets it in. One that did, or may have, is banned for good.
- `space_sync_pending` while inviting has `reason` `outbox` (the space's first batch is not applied yet) or
  `keys_missing` (this device missed a keys message).

Invitee side:

| Method | Path | Body | Response |
|---|---|---|---|
| POST | `/spaces/joins/preview` | `{link}` | `{space_id, space: {name, color}, owner: {name}, expires_at, already_member: bool, can_join: bool, reason: null \| "limit" \| "expired" \| "vault_not_ready" \| "own_space" \| "former_member"}` (parses the link only; no network) |
| POST | `/spaces/joins` | `{link}` | `Join` (`waiting_approval`). `400 space_invite_invalid`, `410 space_invite_expired`, `410 space_invite_revoked`, `409 space_already_member`, `409 space_former_member`, `409 space_limit_reached`, `409 vault_not_ready` |
| GET | `/spaces/joins` | – | `{items: [Join]}` (unfinished ones and those finished in the last 24 h) |
| GET | `/spaces/joins/{id}` | – | `Join` |
| DELETE | `/spaces/joins/{id}` | – | `Join` (`cancelled`; if Telegram admits the account later, the device leaves the channels). `409 space_already_member` once this device introduced itself (`joining`) or the space is mounted |

`Join`: `{id, state: "waiting_approval|joining|bootstrapping|completed|rejected|expired|cancelled|failed", space_id, space: {name, color}, owner: {name}, created_at, expires_at, safety_emojis: [str], readmission: bool, error: Error | null}`. `joining` means the owner admitted the account and the key exchange is under way. Error codes: `space_invite_stale` (the owner's keys changed after the link was made, or they closed it before giving the keys: ask for a new one), `space_invite_revoked` (with `rejected`: the owner ended the invitation, or let this account in and took it out again), `space_invite_expired` (with `expired`), `space_invite_invalid`, `space_former_member`, `space_access_lost`, `space_grant_invalid`.

- A `joining` join may outlive `expires_at` by up to 30 days: the keys can still be on their way. Clients must not call
  it expired.
- Posting the same link again returns the join under way, and takes up again one that was cancelled. A newer link of the
  same space replaces a join that is still `waiting_approval`, or one whose invitation expired, which then shows as
  `expired`; any other is returned.
- `space_id`, here and in the preview, is the one the space has in `GET /spaces` once this person is in it: with
  `already_member`, open that one.
- `readmission` is true when the account was already in the space's channel when it asked, because its person lost every
  device. The state stays `joining`, but nobody lets the account in again: the keys wait until the organizer compares
  the emojis with that person and confirms them, so clients show the emojis and ask to compare them. It is false for
  every other join, for one that no longer needs its keys, and for those asked before this field existed.
- `safety_emojis` are this person's emojis; empty once the join no longer needs its keys. In a readmission the organizer
  compares them before giving access back. Otherwise the organizer has nothing to compare before letting someone in:
  the two can compare them once this person is in (`POST /spaces/{id}/members/{user_id}/verify`).
- Telegram does not tell anyone that their request was turned down: that join stays `waiting_approval` until the
  invitation ends.
- A body without a usable `link` is a `422` that does not repeat what was sent; no error of these routes does.
- An unknown join id is `space_not_found`.

Joins and invites are persisted; restarting the API or the device does not cancel them.

## 7. Copy and move between spaces

| Method | Path | Body | Response |
|---|---|---|---|
| POST | `/spaces/transfer` | `{asset_ids?: [...], selection_id?: str, folder_ids?: [...], target_space_id, target_folder_id?: str, target_album_id?: str, mode: "copy" \| "move"}` (≤ 2,000 ids, files and folders together; a selection of ≤ 50,000 items) | `202 {transfer_id, accepted: n}`; `accepted` counts files, those inside the folders included |
| GET | `/spaces/transfers` | – | `{items: [Transfer]}`: the ones that are running or can still be undone, newest first, at most 100 |
| GET | `/spaces/transfers/{id}` | – | `Transfer` |
| DELETE | `/spaces/transfers/{id}` | – | `Transfer`; cancels what has not started |
| POST | `/spaces/transfers/{id}/undo` | – | `Transfer`; puts everything back |

`Transfer`:

```json
{"id": "xfer_…", "mode": "copy|move", "state": "running|completed|failed|cancelled",
 "total": 24, "done": 20, "failed": 1, "copied": 23, "cancelled": 0,
 "source_space_id": "personal", "target_space_id": "spc_…", "target_album_id": "album_…" | null,
 "failures": [{"asset_id": "asset_…", "code": "disk_full"}],
 "undoable": true, "created_at": "ISO", "finished_at": "ISO" | null, "undone_at": "ISO" | null}
```

- `done`: for a copy, the copy is in the target space; for a move, the original is in its trash too. `copied` also counts
  the moves whose copy is there and still going up. `failures` lists at most 100; `failed` counts them all.
- `state` is `running` while anything is left to do, an undo included; then `cancelled` when it was undone or something was cancelled,
  `failed` when nothing was done and something failed, else `completed`, also with some failures.
- A finished transfer is remembered for 7 days; after that, and for an unknown id, `404 space_transfer_not_found`.

**What starts.** Everything comes from one space (`400 space_mismatch`), which must be mounted; a move also needs its
keys, because it changes it. Anyone may copy what they can read, and move what they may send to the trash: in a shared
space, everything (D4). The target must take changes (`404 space_not_found`, `409 space_not_ready`), and
`target_folder_id` and `target_album_id` must be in it (`folder_not_found`, `album_not_found`, `space_mismatch`). A
request that makes no sense is `400 validation_failed` with `details.reason` `nothing_selected`, `too_many_ids`,
`too_many_items`, `selection_and_ids` or `same_space`. Any of these refuses the whole request, and nothing is created.

**Selections.** `selection_id` is one of `POST /photos/selection` ("select all", a month) and goes instead of `asset_ids`;
both together are `selection_and_ids`. (`POST /photos/bulk` adds them up; clients never send both.) `folder_ids` may go
with it. The source is the space the selection was made in, and a folder of another one is `space_mismatch`. The items are
fixed when the transfer is accepted: what is live of the selection then, so `accepted` may be less than its `count`.
Nothing left is `nothing_selected`. An expired (10 minutes) or unknown selection is `404 selection_not_found`, also after
the engine restarts.

**Limits.** A selection brings at most 50,000 items (`too_many_items`, with `details.count` and `details.max`); split a
bigger one by dates. They are written in one transaction, which has to end well within the 5 s other writers wait for the
catalog, and while a move runs, each upload that ends looks through the items of its transfer. At most 2,000 copies are
in the job queue at a time, whatever the transfer holds; the next ones are queued as those end. So Activity counts the
queued ones, and only `total` of the transfer counts them all.

**How it runs.** Each file is one `space_transfer` job, and one file is copied at a time. It is read as a stream, checked
against its sha256 and stored in the target space, whose keys encrypt it. An original that is only in the cloud is
downloaded to `cache/transfers`, removed after the copy, or at the next transfer when the process was killed. Before
writing, free space must cover the file (twice the file when it is downloaded) plus 200 MB. The id of the copy is chosen before anything is stored, so an attempt after a crash finds what the last one
left: there are never two copies.

**When it waits.** A transfer goes after backups and uploads in the queue, and follows the same network rules as they do
(Wi-Fi, battery, no connection; `POST /backup/run-now` lifts the Wi-Fi rule for the copies already in the queue too). It also waits, without failing
and without spending attempts, while the originals prepared on this device for their upload already take what they may of
the disk (the backup budget: 10 % of the free space, between 200 MiB and 2 GiB), and while Telegram cannot be reached.
`disk_full` is final only when the file would not fit even with no upload waiting. Meanwhile the state is `running`.

**When the original goes to the trash** (this replaces "stored locally" of the first draft). A move trashes its original
only when the copy is **durable**: it is live in a target space that is still open here, and its original, with the same
sha256, is confirmed in the Telegram channel of that space. A crash, a full disk, a space that ends or an upload that
fails leave the original where it was. A copy the target already had and another member added is known only by the hash
that person wrote: the move first downloads it from the channel and compares its bytes with the original, and if they
are not the same the item fails and the original stays. If its file has not arrived yet, the move waits for it. So a move
of files that were only on this device lasts as long as their upload.

**Failures** (`failures[].code`), all with the original untouched:

| Code | Meaning |
|---|---|
| `asset_not_found` | The original was trashed or purged before its turn |
| `disk_full` | No room on this device |
| `space_not_found`, `space_not_ready` | One of the spaces ended, or its keys are missing |
| `storage_unavailable`, `integrity_failed` | The original could not be downloaded, or its bytes are not the recorded ones |
| `space_transfer_upload_failed` | The copy is in the target here, but its upload was given up. Retrying that upload in Activity finishes the move |
| `space_transfer_copy_gone` | Somebody trashed the copy before the move ended |
| `space_transfer_copy_unverified` | Moves only: the target lists the same file, added by another member, but the bytes there are not those of the original |

Other codes are possible; clients show a generic text for them. Failed files also appear in Activity, where
`POST /jobs/{id}/retry` tries again and reopens the transfer.

**What a copy keeps**: name, original name, capture date with its source, GPS and EXIF, dimensions, rotation, the video
of a motion photo (it is inside the file), and whether it is in Photos or in Drive. **What it does not**: albums,
favorite (in a shared space it belongs to the group), tags, earlier versions of an edited photo, pins, and who added the
original; the copy was added by whoever copied it. Thumbnails and the text index are made again.

**Where it goes**: `target_folder_id`; without it photos go to the dated folders of the target space and other files to
its root. `target_album_id` also adds the copies to that album. Folders keep their tree: each is found by name under its
parent or created, when the transfer is accepted. A move trashes the source folders it left empty; a folder where
something failed, or was added meanwhile, stays.

**Duplicates**: a file the target already has is the copy, nothing is stored, and the item counts as done. One that is in
the target's trash comes back from it. A move still waits until that copy is durable, and reads it first when another
member added it. A copy does not: it only says that the target lists the file.

**Cancel** stops the files that have not started. The one being copied finishes, and so do the moves whose copy is on its
way up: the state stays `running` until they end. The copies already made stay in the target and are uploaded: to take
them back, undo.

**Undo**: `POST …/undo`, at any moment of those 7 days, also while the transfer runs; `undoable` says whether there is
anything to put back. The originals and folders leave the trash first; then the copies this transfer made go to the
trash of the target, and only those: what the target already had stays. A copy whose original is not back stays too, as a
failed item (`asset_not_found`): it was purged, or somebody sent it or its folder to the trash. So an undo never leaves
both in the trash. Failed items that left a copy count for `undoable`. When it moved something, the source space must take changes (`404 space_not_found`,
`409 space_not_ready`). In a target that ended there is nothing left to trash. It may be repeated, and one that a restart
cut in half goes on by itself. The request puts back up to 2,000 items; with more it answers `state: "running"`, and the
worker goes on, 2,000 at a time, until it is `cancelled`. Any member can restore or trash the same items by hand.

**What an undo keeps from leaving this device.** From the moment `POST …/undo` is accepted, and also after a restart, no
upload of a copy this transfer made starts: not its original, thumbnail or preview, nor in a pack of thumbnails. The
uploads that were queued end without sending anything, and the copy, in the trash, is not queued again unless somebody
restores it. Two things are outside that:

- What was already on its way up, or had arrived. It cannot be called back: it ends as an ordinary trashed item of the
  space, which its members can see in the trash until it is purged (30 days, or by hand), and then leaves Telegram.
- What the target already had (`Duplicates`) and a copy the undo keeps because its original is gone. They are ordinary
  files of the space, and are uploaded.

## 7b. Likes and comments

Design: [likes and comments](../design/space-reactions-comments.md). Storage: migration `0023_space_social`
(`space_likes`, `space_comments`, `space_social_outbox`), filled from the `.bsoc` documents of the Sync channel
([architecture](../architecture/shared-spaces.md#likes-and-comments)). Every route answers the item's whole
`SpaceSocialResponse`, so a client redraws from it.

| Route | What it does |
|---|---|
| `GET /spaces/{space_id}/assets/{asset_id}/social` | Likes and comments of a live item of the space |
| `PUT /spaces/{space_id}/assets/{asset_id}/like` `{liked}` | Likes or unlikes it; repeating is a no-op |
| `POST /spaces/{space_id}/assets/{asset_id}/comments` `{text}` | Adds a comment: 1 to 2,000 characters, no control characters but line breaks |
| `PATCH /spaces/{space_id}/comments/{comment_id}` `{text}` | Only its author edits it |
| `DELETE /spaces/{space_id}/comments/{comment_id}` | Its author or the organizer deletes it; the row stays as `deleted` |

`SpaceSocialResponse`: `space_id`, `asset_id`, `likes` (`count`, `liked_by_me`, `user_ids`), `comments` (oldest first:
`id`, `author_user_id`, `text` (`null` once deleted), `edited`, `deleted`, `deleted_by_user_id`, `pending` (not posted
yet), `can_edit`, `can_delete`), and `not_reading_user_ids`: active members none of whose devices said they read likes
and comments, so a client can say they may not see them yet.

Errors: `404 asset_not_found` (not a live item of that space), `404 space_comment_not_found`, `403
space_comment_not_allowed`, `400 validation_failed` (text), `429 space_social_limit` once this person reached the daily limit (300
comments, 2,000 likes a UTC day per space, which every other member applies too). A change is stored at once and posted by the space's sync loop.

## 8. Activity, events, notifications

The `space_rekey` and `space_unmount` jobs count in the Activity group `sync`; `space_transfer`, in `uploads`.

`AttentionKind` additions (`params` in parentheses):

| Kind | For | Action |
|---|---|---|
| `space_join_request` (`space_id`, `invite_id`, `user_id`, `name`) | owner | `open_space_people` |
| `space_joined` (`space_id`, `name`) | the new member, once | `open_space` |
| `space_member_joined` (`space_id`, `user_id`, `name`) | other members, once | `open_space_people` |
| `space_removed` / `space_closed` (`space_id`, `name`, `by`) | the affected person | `dismiss_space` |
| `space_bulk_trash` (`space_id`, `user_id`, `name`, `count`) | everyone else, when one member sends more than 200 items to the trash within 24 h | `open_space_trash` |
| `space_key_changed` (`space_id`, `user_id`, `name`) | devices that had verified that member | `open_space_people` |
| `space_keys_unreadable` (`space_id`) | the affected person, after 24 h | `open_space_people` |

- Items are derived from what is stored, with ids that never change, so what was announced once is not announced again
  after a restart: `space_join_request:<invite>:<user>`, `space_joined:<join>`, `space_member_joined:<space>:<user>`,
  `space_removed:<space>`, `space_closed:<space>`, `space_key_changed:<space>:<user>:<key_version>`,
  `space_keys_unreadable:<space>`, `space_bulk_trash:<space>:<user>:<unix time of the first of those items>`.
- `space_joined` shows for 24 h, and only on the device that joined. `space_member_joined` shows for 72 h, to members
  who were there before that person; the owner, who let them in, does not get it.
- `space_joined` and `space_member_joined` are news: clients show them as information, and neither they nor `summary`
  count them among what needs attention.
- Whoever leaves or deletes a space gets no notice of it, nor do clients list that space among the ended ones: they
  leave out `left`, and `closed` with the role `owner`. `by` is the owner's name; `name` and `by` are absent when they
  are not known. Dismissing the space ends its notice.
- `space_key_changed` ends when the member is verified again or the mark is cleared.
- `space_bulk_trash` shows for 72 h since this device found out, also when the items were restored. Its `count` may grow
  under the same id. What was trashed before this device caught up with the space does not count. Each item counts from
  when this device saw it in the trash, whatever date it carries, so a device that was off for days may count together
  what was trashed over them. An edited original does not count, for one edited copy of the same person each.
- None of these depends on `Space.notify`, which is for what others add (below).

What other members did ("Novedades"):

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/spaces/{id}/events` | `?limit=` 1–200, default 50 | `{items: [SpaceEvent]}`, newest first |
| POST | `/spaces/{id}/events/ack` | `{mark: "seen" \| "notified", items: [{id, count, last_at}]}` (≤ 200) | the same as `GET`, brought up to date |

```json
{"id": "added:777:2026-12-23", "user": {"user_id": 777, "name": "Carlos Ruiz"}, "kind": "added|trashed",
 "count": 24, "media_count": 20, "day": "2026-12-23", "last_at": "ISO", "sample_asset_ids": ["asset_…"],
 "samples": [{"asset_id": "asset_…", "kind": "image|video|document|pdf|audio|other", "name": "playa.jpg", "folder_id": "fld_…" | null}],
 "seen": false, "notify": true}
```

- One entry per person, kind and day of this device's time zone. `sample_asset_ids` has the newest 50, and
  `samples` the same ones, in the same order, with what it takes to show and open each: photos and videos in the viewer,
  the rest in its folder (`folder_id` null: the root). `user.name` is
  `null` until the member's name arrives. Own actions, on any of this person's devices, are never in it.
- `count` counts every file; `media_count`, those of them that are photos or videos. What to call them, in the strip and
  in the notification alike:

  | When | Spanish | English |
  |---|---|---|
  | `media_count == count` | "1 foto", "24 fotos" | "1 photo", "24 photos" |
  | `media_count == 0` | "1 archivo", "24 archivos" | "1 file", "24 files" |
  | anything else | "24 elementos" | "24 items" |

  "Fotos" includes the videos, as the section Fotos does. The number is always `count`.
- It is derived from the items: `added` counts what is still there, `trashed` what is still in the trash, with the content
  of trashed folders. It goes back 30 days at most, and starts when this device first caught up with the space: what a
  new device or a new member downloads is not news.
- Dates are those of the device of whoever did it. One that is ahead of this device keeps its own day, is announced once,
  and does not silence what the same person adds later.
- `seen`: the entry was shown or dismissed here. It is `false` again when it grows. The strip shows the entries with
  `kind: "added"` and `seen: false`.
- `notify: true`: post one system notification for this entry now. The engine decides: only `added`, only while
  `Space.notify` is on, only what was not seen, and at most one per person and day of this device. It stays `true` until
  the client answers `mark: "notified"`.
- `ack` sends back `id`, `count` and `last_at` exactly as they were shown (not `media_count`, which decides nothing), so what arrived in between stays new. Marks
  are kept on this device and survive restarts. Unknown ids are ignored.
- New content fires the topic `library`, and `ack` fires `spaces`: read the news again on both.

`GET /api/events` has the topic `spaces` (membership, invites, joins, space list, keys to compare, and what is under way), whoever caused the change: a request, the reconciler or sync. The start and the end of the first download of a space fire it too (`bootstrap` appears or becomes `null`), also on a device that got the space without a join. A pass that changes nothing shown does not fire it; usage and how far that download got do not either (`library` and `sync` do). Library topics are announced as today for any space. `jobs` also fires when a transfer advances and when the destination or the error of a backup source changes.

## 9. Deep links and site

- `bento://invite?v=1&d=…` and `https://<site>/invite#v=1&d=…` open the join preview; they never join by themselves.
- `POST /spaces/joins/preview` and `POST /spaces/joins` also take the web link as the address bar shows it after the
  site's redirect, `/invite/#…`, and its English page, `/en/invite#…` and `/en/invite/#…`. Clients pass on what was
  pasted and do not rewrite it. `web_link` is always `/invite#…`.
- Desktop: `parseDeepLink` returns `{kind: "invite", link}`; the web app navigates to `/invite?d=…`.
- Android: `bento://invite` and the verified App Link `/invite`.
- Site: `apps/site/src/invite/index.html` (+ `en/`), same behaviour as `/join` (reads the fragment locally, offers "Abrir Bento" and the downloads, no network request).

## 10. Ports (signatures fixed here; implementations per the architecture module map)

`#[async_trait]` traits; every `async` method returns `Result<_, DomainError>`, left out below.

```rust
// bento-ports/src/spaces.rs
trait SpaceSessionPort {                                               // mounted spaces
    async fn spaces(&self) -> Vec<SpaceInfo>;                          // personal first
    async fn current(&self, space_id: &str) -> Option<SpaceContext>;
    async fn require(&self, space_id: &str) -> SpaceContext;           // space_not_found | space_not_ready
    async fn update_keyring(&self, space_id: &str, keyring: &VaultKeyring);
    async fn install(&self, grant: &SpaceGrant) -> SpaceInfo;          // mount a shared space
    async fn update_member_keys(&self, space_id: &str, keys: &MemberKeys);
    async fn pending_member_keys(&self, space_id: &str) -> Vec<PendingMemberKeys>;
    async fn add_pending_member_keys(&self, space_id: &str, pending: &[PendingMemberKeys]);
    async fn drop_pending_member_keys(&self, space_id: &str, through_epoch: i64);
    async fn unmount(&self, space_id: &str, reason: SpaceEndReason);   // keys and row; content: SpaceCleanupPort
}

trait SpaceRepositoryPort {                                            // the `spaces` table
    async fn get(&self, space_id: &str) -> Option<SpaceRow>;
    async fn list(&self) -> Vec<SpaceRow>;
    async fn upsert(&self, row: &SpaceRow);
    async fn set_state(&self, space_id: &str, state: SpaceState, ended_at: Option<DateTime<Utc>>);
    async fn delete(&self, space_id: &str);                            // an ended space's row; never the personal one
}

trait SpaceRegistryPort {                                              // the member registry of one space
    async fn registry(&self, space_id: &str) -> Registry;
    async fn member(&self, space_id: &str, user_id: i64) -> Option<MemberRecord>;
    async fn members(&self, space_id: &str, include_former: bool) -> Vec<MemberRecord>;
    async fn owner(&self, space_id: &str) -> MemberRecord;
    async fn apply_keys_effect(&self, space_id: &str, effect: &KeysEffect, at: DateTime<Utc>, state: &[StateWrite]);
    async fn owner_keys(&self, space_id: &str) -> Option<OwnerKeys>;
    async fn anchor_owner_keys(&self, space_id: &str, owner: &OwnerKeys) -> OwnerKeys;
}

trait SpaceInviteRepositoryPort {                                      // invites, requests, joins; no link or secret
    async fn invites(&self, space_id: Option<&str>) -> Vec<InviteRow>; // newest first
    async fn invite(&self, invite_id: &str) -> Option<InviteRow>;
    async fn save_invite(&self, invite: &InviteRow);
    async fn requests(&self, invite_id: &str) -> Vec<InviteRequestRow>;
    async fn save_request(&self, request: &InviteRequestRow);
    async fn joins(&self) -> Vec<JoinRow>;
    async fn join(&self, join_id: &str) -> Option<JoinRow>;
    async fn save_join(&self, join: &JoinRow);
    async fn delete_join(&self, join_id: &str);
}

trait SpaceCleanupPort {                                               // what an ended space left on this device
    async fn needs_cleanup(&self, space_id: &str) -> bool;
    async fn pending_uploads(&self, space_id: &str) -> i64;            // originals only on this device
    async fn purge(&self, space_id: &str);                             // refuses the personal and mounted spaces
}

trait SpaceNewsPort {                                                  // what others did, read from the items
    async fn others_did(&self, space_id: &str, me: i64, kind: SpaceEventKind, since: DateTime<Utc>) -> Vec<SpaceAction>;
}

trait SpaceTransportPort {                                             // every call may be repeated
    async fn create_space_channels(&self, space_id: &str) -> VaultLayout;        // inbox_channel_id = 0
    async fn export_join_link(&self, channel_id: i64, title: &str, expires_at: DateTime<Utc>) -> String;
    async fn revoke_join_link(&self, channel_id: i64, link: &str);
    async fn check_join_link(&self, hash: &str) -> JoinLinkInfo;                 // space_invite_revoked
    async fn request_join(&self, hash: &str) -> JoinRequestResult;               // Requested | AlreadyMember
    async fn list_join_requests(&self, channel_id: i64, link: &str) -> Vec<JoinRequester>;
    async fn decide_join_request(&self, channel_id: i64, user_id: i64, approve: bool) -> bool; // false: none waiting
    async fn promote_member(&self, channel_id: i64, user_id: i64);               // post_messages only
    async fn remove_member(&self, channel_id: i64, user_id: i64);                // demote + permanent ban
    async fn put_out_member(&self, channel_id: i64, user_id: i64, until: DateTime<Utc>); // demote + ban until then, lifted at once
    async fn my_role(&self, channel_id: i64) -> ChannelRole;                     // Creator | Admin | Subscriber | None (Telegram refused)
    async fn participants(&self, channel_id: i64) -> Vec<ChannelParticipant>;
    async fn tidy_channel(&self, channel_id: i64);                               // mute, archive, Bento folder
    async fn leave_channel(&self, channel_id: i64);
    async fn delete_channel(&self, channel_id: i64);
    async fn profile_photo(&self, user_id: i64) -> Option<Vec<u8>>;
}

struct JoinLinkInfo { already_member: bool, channel_id: Option<i64>, title: String, broadcast: bool, request_needed: bool }
struct JoinRequester { user_id: i64, name: String, username: Option<String>, is_contact: bool, requested_at: DateTime<Utc> }
struct ChannelParticipant { user_id: i64, role: ChannelRole }
```

`JoinLinkInfo` has no description, so the invitee cannot compare the channels' marker before joining; the grant's
`layout` check covers it. `my_role`, `leave_channel` and `delete_channel` fail with `channel_not_listed` when the channel
cannot be located, which is not the same as `None`. `SpaceTransportPort` is implemented by `telegram_mtproto::spaces` and `fake_telegram::spaces`.

Stage 35a also adds:

- `SpaceCryptoPort::random_secret()` and `invite_tag(secret, invite_id, message)`.
- `bento_application::devices::DeviceRemovedPort::device_removed(device_id)`, set with
  `DeviceService::with_removed_hook`.
- In `bento_application::spaces::lifecycle`: `SpacePartsPort` (writer, state and outbox of any space) and
  `MembershipPublisherPort` (`publish_membership`, `publish_invite`, `ensure_tombstone`, `republish_if_needed`).

`SpaceContext` lives in `bento-ports/src/spaces.rs` and `VaultContext` is an alias of it. `TelegramVaultBlobStore` takes a `SpaceSessionPort` and `RemoteBlobStorePort.store` takes `space_id`; deleting a blob's remote parts needs the space mounted, not unlocked.

Stage 34 also adds `SecretEntitiesPort` (the personal `space_membership` / `space_invite` entities, used by the personal
sync engine) and `bento-ports/src/security.rs` `SpaceCryptoPort` (member keys, signed envelopes, member boxes, safety
emojis). The applier gains `SyncApplierPort::apply_signed_batch` and `apply_attribution`, the snapshot source
`attribution`.

Stage 36b also adds `bento-ports/src/space_transfers.rs` `SpaceTransferRepositoryPort` (transfers with their items and
folders) and `SpaceAccess::writable_shared`.

`VaultSessionPort` remains as the personal-space view (`current()` = `SpaceSessionPort.current("personal")`) so existing callers migrate one at a time.

## 11. CLI

Global flag `--space <id|name|personal>` (default `personal`) on every library command. Built in Stage 39a
(`bento_cli::commands::{space_scope, spaces, space_transfers}`). New group:

```txt
bento spaces [ls]                      bento spaces create NAME [--color C]
bento spaces show SPACE                bento spaces rename SPACE NAME
bento spaces members SPACE             bento spaces remove SPACE USER
bento spaces invite SPACE              bento spaces invites SPACE
bento spaces approve SPACE INVITE USER bento spaces reject SPACE INVITE USER
bento spaces revoke SPACE INVITE       bento spaces join LINK [--wait]
bento spaces joins                     bento spaces leave SPACE
bento spaces delete SPACE --confirm NAME
bento spaces verify SPACE USER         bento spaces transfer --to SPACE [--move] PATH…
bento spaces dismiss SPACE             bento spaces repair SPACE
bento spaces cancel-join JOIN          bento spaces transfers [ls]
bento spaces transfers show ID         bento spaces transfers undo ID
bento spaces transfers cancel ID
```

Options: `create --creation-id ID`; `invites --finished` (`include_finished`, § 6); `members --former`;
`approve --emojis E`; `verify --emojis E` or `--clear`; `leave --discard-pending`; `transfer --folder PATH` (an existing
folder of the target), `--wait`, `--no-wait`; `backup add --include-existing`.

Output shapes are the DTOs above. `remove` adds `pending` (the space still lists the person in `pending_removals`), and
`leave`, `delete` and `dismiss` add `space_id`. In JSON mode these events go to stderr as NDJSON:

| Event | From | Fields |
|---|---|---|
| `space_creation` | `create`, once, at the first request without a sure answer | `creation_id` |
| `space_invite` | `invite` | `id`, `space_id`, `link`, `web_link`, `expires_at` |
| `space_request` | `approve`, before deciding | `space_id`, `request`, `readmission`, `safety_emojis` |
| `space_join` | `join --wait`, on every change | the `Join` without `created_at` |
| `space_download` | `join --wait`, once `completed` | `space_id`, `progress: {done, total}` |
| `space_transfer` | `transfer`, on every change | `id`, `mode`, `state`, `total`, `copied`, `done`, `failed`, `cancelled` |

**`--space`**

- Without the flag no request names a space, so what scripts sent before is what they send now. `all` is only for `find`
  and `activity`.
- A name is compared exactly first, then without case, among the open spaces and then among those that ended. Several
  matches are `space_ambiguous` (exit 4) with `details.candidates`; `personal` is always the personal space.
- Commands that act in a space say `"accepts_space": true` in `bento commands --json`. Any other refuses the flag
  (`usage_error`), also with `personal`, instead of ignoring it.
- `upload --to id:FOLDER` with a folder of a shared space needs `--space`; without it, it is `space_mismatch`.
- `backup add DIR --space S` on a folder that is already backed up is the `PATCH` of § 13, alone; the label goes in
  another request. A shared destination has to be confirmed (`--yes`, or a yes on a terminal);
  `confirmation_required` then has `details.reason: "shared_space"` and `space_ended_files`. `--include-existing` sends
  `since_ms: null` and only goes with `personal`.

**Confirmations**

- `USER` is a Telegram id or an `@username`; never a display name, which anybody can choose.
- `approve` always shows the request first and sends the `sign_pub` it showed. `--yes` lets in somebody new. A
  readmission needs a yes to the emoji question on a terminal, or `--emojis` with the emojis of the other screen:
  otherwise `space_readmission_unconfirmed`, whatever `--yes` says. Emojis that are not the current ones are
  `space_request_changed`. On a terminal a request that changed is shown again.
- `verify` has the same question or `--emojis`; a no is `space_emojis_mismatch`.
- `leave --yes` does not cover `space_uploads_pending`: that needs `--discard-pending`, or a second yes on a terminal.
- `delete --confirm NAME` is the confirmation.
- `revoke` asks first when the invitation is `approved` for somebody who is not a member yet, because it may shut that
  account out for good: a yes on a terminal, or `--yes`. `confirmation_required` then has `details.space_id`,
  `invite_id`, `approved` and `introduced` (whether their device introduced itself, which makes it certain). An open
  invitation and a readmission ask nothing.
- `repair` asks only the organizer of a space with `space_keys_missing`, because it may remove somebody for good and lose
  content: `--yes`, or a yes on a terminal to a question that says whom. `confirmation_required` then has
  `details.space_id` and `details.repair`, the forecast of § 4 (null when the engine gave none). Any other repair asks
  nothing.

**Waiting**

- `create` sends a `creation_id` (§ 4) of its own, and repeats the request up to twice with the same one when there was no
  answer or it was a 5xx. Nothing else is repeated, a `429` neither. Any error that may have left the creation under way
  has `details.creation_id`: `create NAME --creation-id ID` goes on with that creation instead of starting another. The
  ones without it left nothing: `validation_failed`, `request_validation_failed`, `space_limit_reached` and
  `space_not_found` (that space was dismissed) always, and `vault_not_ready`, `spaces_disabled` or a request the API did
  not let in only when nothing was sent with that id before.
- `invite` repeats `space_sync_pending` every second until `--timeout`. `join --wait` has no limit unless `--timeout` is
  given (`space_join_timeout`, exit 1); a join that fails exits 4 with its error code, or `space_join_<state>`.
- `transfer` follows until it ends or, for a move, until everything is copied; `--wait` stays until the uploads end. It
  exits 7 when files failed. `--timeout` stops looking, not the transfer.

Exit codes of § 12: 3 for `*_not_found`; 2 for `space_mismatch`, `space_confirm_mismatch` and `space_invite_invalid`; 5 for
`channel_not_listed`; 1 for `spaces_disabled`; 4 for the rest.

## 12. Error codes

`spaces_disabled` (404), `space_not_found` (404), `space_not_ready` (409), `space_mismatch` (400), `space_limit_reached` (409), `space_members_limit` (409), `space_invites_limit` (409), `space_owner_required` (403), `space_owner_cannot_leave` (409), `space_owner_cannot_be_removed` (409), `space_confirm_mismatch` (400), `space_purge_not_allowed` (403), `space_invite_invalid` (400), `space_invite_expired` (410), `space_invite_revoked` (410), `space_invite_used` (409), `space_invite_stale` (409), `space_request_not_found` (404), `space_request_changed` (409), `space_readmission_unconfirmed` (409), `space_already_member` (409), `space_former_member` (409), `space_grant_invalid` (409), `space_keys_unreadable` (409), `space_keys_missing` (409), `space_sync_pending` (409), `space_access_lost` (409), `space_member_not_found` (404), `space_uploads_pending` (409), `space_transfer_not_found` (404), `channel_not_listed` (503), `vault_not_ready` (409).

Mapped in `bento_http::routes_common::_status_code`. The avatar route also answers `avatar_not_found` (404), and any
route the Telegram and vault codes of the account routes. `space_former_member`: someone whose membership of that space ended (left, removed
or the space closed) asks to join it again, or the owner approves such a person. `space_grant_invalid` has
`details.reason` (`owner`, `keyring`, `layout`, `content`) inside the engine; a join keeps only the code.

`space_transfer_upload_failed`, `space_transfer_copy_gone` and `space_transfer_copy_unverified` are only in the `failures` of a transfer, and `space_ended`
only in the `error` of a backup source; no route answers them.

`sync_message_missing` is internal: a Sync document whose message Telegram says was deleted. Sync skips it and no route returns it.

`space_sync_pending` (`details.reason`) means a keys message (removal, re-key, "Reparar acceso") cannot be written yet: `outbox` (`member` or `space` changes are still queued; other queued ops do not count), `channel` (the Sync channel is not pulled up to the keyring's epoch or, for a removal, up to the last batch this device posted, or this device missed a keys message), `keys_missing` (only the owner may write while a key is missing). It also blocks inviting and admitting (`outbox`, `keys_missing`, § 6) and dismissing (`cleanup`, § 4).

## 13. For the clients

What each product flow calls, in order. Texts are in [`product/shared-spaces.md`](../product/shared-spaces.md). Every
client handles `404 space_not_found` (the space ended here: go back to Mi espacio and read `GET /spaces`) and
`409 space_not_ready` (its keys are on their way: say so and offer to retry) on every call about a space.

**Switcher (all).** `GET /spaces`, again on the topic `spaces`. Pass `space` on every listing, drop the cursors when it
changes, and pass `space_id` on everything that creates. `enabled: false` (or `404 spaces_disabled` on any other
`/spaces` route): hide every entry point. Released clients that send neither keep seeing the personal space.

**Create and invite.** `POST /spaces` with a `creation_id` made when the form opened, the same in every retry
(`vault_not_ready`, `space_limit_reached`) → `POST /spaces/{id}/invites`
(`space_sync_pending`: the space is still being published, repeat every second or so; `space_members_limit`,
`space_invites_limit`) → show `web_link` or `link` and `qr` → `GET /spaces/{id}/invites` on `spaces` → `approve` or
`reject` with what was shown (`space_request_changed`, `space_readmission_unconfirmed`: show the request again) →
`GET /spaces/{id}/invites/{invite_id}` on `spaces` until `outcome` is there: "Ya está en Familia" only when `result` is
`granted` and `user_id` is who was approved.

**Repair access.** Before the yes for `POST /spaces/{id}/repair`, read `error.details.repair` of the space: name whom
it removes, if anybody, and say that some content may be lost.

**Join.** `POST /spaces/joins/preview` → `POST /spaces/joins` (`space_invite_invalid`, `space_invite_expired`,
`space_invite_revoked`, `space_already_member`, `space_former_member`, `space_limit_reached`) → `GET /spaces/joins/{id}` on
`spaces` until `completed`; `GET /spaces`, on `spaces` too, until `bootstrap` is `null`.

**Copy or move** (web, desktop, Android; the CLI with `spaces transfer`):

1. `POST /spaces/transfer` with up to 2,000 ids or, when "select all" or a month is a server selection, its
   `selection_id` (never both). Errors: `validation_failed` (`details.reason`; `too_many_items`: ask for a smaller
   selection), `space_mismatch`, `asset_not_found`, `folder_not_found`, `album_not_found`, `selection_not_found` (it
   expired: make it again and repeat). Toast "Copiando…"; say how many with `accepted`.
2. `GET /spaces/transfers/{id}` on the topic `jobs` until `state` is not `running`. Progress is `copied / total`. A move may
   be `running` for long after everything is copied: say "Copiado; terminando de subir", and do not keep the person
   waiting.
3. At the end: `done` items, `failures` by code (§ 7). For a move, "Deshacer" → `POST /spaces/transfers/{id}/undo`. Do not
   call `/trash/restore`: it would leave the copy in the other space. Offer it while `undoable`. When the answer is still
   `running`, follow it as in step 2 until it is `cancelled`.
4. "Cancelar" → `DELETE /spaces/transfers/{id}`. `404 space_transfer_not_found`: forgotten after 7 days; close the toast.
5. When the client starts: `GET /spaces/transfers`. Follow the `running` ones from step 2, and offer "Deshacer" for the
   rest.

Warn "Los verán todas las personas de …" before the first transfer into a shared space; the engine does not.

**Backup folder of a space** (desktop, Android):

Two rules hold everywhere. **A file's destination is fixed the first time it is seen**: another destination is only for
files never seen before, and an edit of a known file goes where that file already goes. **Nothing is sent to a shared
space unless the person chose it for those files**: when a space ends, only a source that goes to the personal space
takes its files by itself; the others wait.

1. The person picks the destination in Ajustes › Respaldo and confirms who will see the photos.
2. `POST /backup/sources` with `space_id`, or `PATCH /backup/sources/{id}` `{space_id}`. Leave `since_ms` out: only new
   photos go to a shared space. Say "Solo las fotos nuevas" when the answer has `since_ms`. Send `space_id` only when the
   person has just chosen it, never along with another change: it is an explicit choice even when it is the destination
   the source already had (step 5).
3. Pick "Mi espacio" again → `PATCH {space_id: "personal"}`. `since_ms` stays; send `since_ms: null` too when the person
   also wants what the folder had before (Android sends `0`, which leaves nothing out either).
4. `GET /backup/sources`: `state: "paused"` with `error: "space_ended"` → "Familia ya no está. Elige dónde guardar las
   fotos de esta carpeta", with the picker of step 2. `error: "space_not_ready"` → it goes on by itself.
5. `space_ended_files` greater than 0, in any state: files that were only in a space that ended, or were waiting to go
   there. Until somebody chooses they are not backed up. The `PATCH` of step 2 sends to the chosen space **all of those
   that are still on the device**, and, from then on, the new files of the folder. When the destination itself was the one
   that ended, its start point (`since_ms`) stays, unless the request sends another. Nothing else goes: not what is
   already in another space, nor what is older than the start point. So confirm with the number: "Se enviarán 37 fotos a
   Casa, y las nuevas desde ahora. Las verán todas las personas de Casa." Read it again just before asking.
6. "Liberar espacio" (Android): `free-up-space/preview` leaves out what changed on the phone since it was backed up. Call
   it again right before the system's delete request and ask to delete nothing that is not in that answer; then
   `confirm`. Each item has the `space_id` its copy is in: when it is not `personal`, tell the person that it will be
   there only while they are in that space.

**Novedades** (all but the CLI):

1. On `library` and `spaces`, and when the app opens: `GET /spaces/{id}/events` of each active space.
2. Strip: the newest entry with `kind: "added"` and `seen: false`. Say "fotos", "archivos" or "elementos" by
   `media_count` (§ 8). Tapping it opens `samples`, each by its `kind`; opening or
   dismissing it → `ack` `seen`.
3. Notifications: for each entry with `notify: true`, post it, then `ack` `notified`. Nothing else decides; do not count
   days in the client. One process per device posts them: the desktop host, not each window; on Android, the engine's
   background work.
4. The switch "Avisarme de novedades" → `PATCH /spaces/{id}` `{notify}`.

**Many deletions.** `GET /activity`: the item `space_bulk_trash` with the action `open_space_trash` opens
`GET /trash?space=<params.space_id>`. `name` may be missing. Clients that do not know the kind must skip it or show a
generic text, as with any other.

**Trash.** `POST /trash/purge` and `/trash/empty` report `kept`; one single item is `403 space_purge_not_allowed`.

**Leave, end.** `POST /spaces/{id}/leave` → `409 space_uploads_pending`: ask, and repeat with `discard_pending`. An ended
space stays in `GET /spaces` until `POST /spaces/{id}/dismiss`.
