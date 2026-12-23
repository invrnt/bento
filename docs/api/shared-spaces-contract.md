# Shared Spaces — HTTP and Implementation Contract

Binding for the implementation of [`architecture/shared-spaces.md`](../architecture/shared-spaces.md). Names, fields, routes and codes here are fixed; a needed change is recorded in the pull request for maintainer review instead of improvised. Existing libraries are migrated in place: 0.1.x has users, so every schema change keeps their data.

Paths: `ENGINE` = `apps/engine/crates` (backend modules are named by crate, e.g. `bento-domain/src/spaces.rs`), `AND` = `apps/android`, `WEB` = `apps/web/src`.

All routes live under `/api`, use the error model in [`error-model.md`](error-model.md), and never return keys, invite secrets or member private keys. An invite link is returned only by the request that creates it and by the owner's invite listing.

## 1. Feature flag

Setting `spaces_enabled` (boolean, env `BENTO_SPACES_ENABLED`, default `false` until the program's final gate, then `true`). While it is `false`: `GET /spaces` lists only the personal space, every other `/spaces` route answers `404 spaces_disabled`, the `space` parameter accepts only `personal`, and no client shows a shared-space entry point. The schema migration and the space-scoped sync engine are active regardless.

## 2. Storage (migration `0015_spaces`)

New tables:

| Table | Columns |
|---|---|
| `spaces` | `id` PK (`personal` or `spc_…`), `kind` (`personal`, `shared`), `name`, `color`, `role` (`owner`, `member`), `owner_user_id`, `files_channel_id`, `sync_channel_id`, `state` (`active`, `bootstrapping`, `left`, `removed`, `closed`), `created_at`, `joined_at`, `ended_at`, `notify` (bool, default true), `updated_at` |
| `space_members` | PK `(space_id, user_id)`, `name`, `username`, `role`, `sign_pub`, `box_pub`, `key_version`, `added_at`, `removed_at`, `left_at`, `verified_fingerprint` (local), `avatar_checked_at` (local) |
| `space_invites` | `id` PK, `space_id`, `created_at`, `expires_at`, `sync_link`, `files_link`, `state` (`open`, `approved`, `completed`, `revoked`, `expired`), `approved_user_id`, `completed_at` (the local view of the personal `space_invite` entity; the secret is in the key store as `space.invite.<id>`) |
| `space_invite_requests` | PK `(invite_id, user_id)`, `name`, `username`, `is_contact`, `requested_at`, `state` (`pending`, `approved`, `dismissed`) (local, refreshed from Telegram) |
| `space_joins` | `id` PK (`join_…`), `space_id`, `invite_id`, `name`, `color`, `owner_name`, `owner_user_id`, `state`, `error_code`, `created_at`, `expires_at`, `updated_at` (local; link secret and new member keys in the key store as `space.join.<id>`) |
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
  clocks of `space_membership` / `space_invite`, and `space.entity.index` lists them.
- `space_members.sign_pub` / `box_pub` hold unpadded base64url, as in `member` ops.
- `space.keys_missing` (`{epoch, message_id, commitment}`, commitment in base64url) marks a keys message whose key this
  device could not get. It is written with the message's registry effect and `epoch_floor`, and `space.removed` with
  that of the removal, in one transaction (`SpaceRegistryPort::apply_keys_effect`).
- The key store's `space.<space_id>.pending` and `space_membership.keys.pending` are lists: every re-key of this person
  not yet decided, `[{epoch, key_version, sign_priv, box_priv}]`.
- `immutable` also covers an upsert that would rewrite the content of an asset another member created (its existing
  `blob` and `thumbnail` rows, a new `original` blob, the `asset` fields that identify the content).
- Skip reasons: whole signed batches `signature`, `member_unknown`, `member_removed`, `key_version`; keys messages
  `edited`, `space`, `epoch`, `sender`, `signature`, `removal`, `rekey`, `grants`, `grant`, `invalid_keys`; refused ops
  (`skipped_ops`) `owner_required`, `self_required`, `creator_required`, `immutable`, `owner_protected`, `wrong_space`,
  `invalid`.

Key store names: `space.<space_id>.keyring`, `space.<space_id>.member`, `space.<space_id>.pending`, `space.invite.<invite_id>`, `space.join.<join_id>`. `vault.keyring` stays the personal keyring.

The `<space_id>`, `<invite_id>` and `<join_id>` in key store names are encoded by `bento-domain` `space_membership::key_store_id`, because key store names allow only `[a-z0-9._-]`: `-` becomes `--` and a capital `X` becomes `-x` (reversible). For example `spc_Ab-c` is stored as `space.spc_-ab--c.keyring` (Stage 34).

Job payloads that touch a space carry `space_id` (`remote_upload`, `sync_snapshot`, `pack_thumbnails`, `trash_purge`, `backup_upload`). New `JobType` values (append-only): `space_transfer`, `space_rekey`, `space_unmount`.

Stage 32 implementation notes (personal space only; binding until amended):

- Space-scoped state keys are decided by `bento-domain/src/sync_state.rs` `is_space_scoped`: the `VAULT_SCOPED_KEYS`, the loop state `loop` (one loop per space), every `vault.*` key (including `vault.other_vaults` and `vault.session_lost_at`, which only the personal vault writes) and `inbox.cursor.*`. `capture` (the personal space's attach marker, read by change capture), `device_removed`, `clock_skew`, `last_notice`, `sync_requested_at` and the `pending_index:` journals stay device-wide in `sync_state`. A shared space will get its own attach marker in `space_sync_state` (Stage 34).
- Index journals of a non-personal space are keyed `pending_index:<space_id>/<batch>`; the personal ones keep their names.
- The applier ignores an op that points at a row of another space (the row itself, its asset or its album) and records no clock or tombstone for it; `device` ops apply only in the personal space.
- Upload session ids of the personal space keep their pre-0015 form (interrupted uploads resume after the upgrade); other spaces include the space id.

## 3. Scoping of existing routes

- Listing and search routes take `space`: a space id, `personal` (default), or `all` where noted. Routes: the photo routes (`GET /photos/timeline`, `/photos/timeline/index`, `/photos/memories`, `/photos/albums`; favorites and documents are filters of these and of the drive), `GET /drive/items`, `GET /drive/tree`, `GET /drive/quick-access`, `GET /trash`, `GET /search` (`all` allowed; every hit then carries `space_id`), `GET /activity` (`all` is the default there).
- Creating routes take `space_id` in the body or multipart form (`POST /assets/upload`, `POST /drive/folders`, `POST /photos/albums`, `POST /android/imports`, `POST /telegram/import`). When a parent (`folder_id`, `album_id`) is given the space is the parent's and a different `space_id` is `400 space_mismatch`.
- While only the personal space exists, `space` accepts `personal` (and `all` on `/search` and `/activity`, where it means the same); anything else is `404 space_not_found`.
- Routes addressed by an entity id act in that entity's space. Mixing spaces in one request (moving an asset to a folder of another space, adding it to an album of another space) is `400 space_mismatch`; clients offer copy or move between spaces instead (§ 7).
- Every asset, folder and album DTO gains `space_id` (non-required in OpenAPI with default `personal`, so generated clients that build DTOs keep compiling), and in shared spaces `added_by: {user_id, name} | null` and, in trash listings, `deleted_by: {user_id, name} | null`.
- `DELETE /trash/...` (purge) and `POST /trash/empty` skip what this person may not purge and report it: `{purged: n, kept: n}`. A single forbidden purge is `403 space_purge_not_allowed`.
- `POST /backup/sources` and `PATCH /backup/sources/{id}` accept `space_id`; `BackupSource` returns it.
- `GET /vault` is unchanged and describes the personal space. `GET /sync/status` gains `spaces: [{space_id, state, pending_ops, last_pull_at, bootstrap, error}]`; its top-level fields keep describing the personal space.

## 4. Spaces

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/spaces` | – | `{items: [Space], limit: 4, can_create: bool}` (personal first, then by `joined_at`) |
| POST | `/spaces` | `{name, color}` | `Space` (creates the channels, keys and genesis; ≤ 10 s). `409 space_limit_reached`, `409 vault_not_ready` |
| GET | `/spaces/{id}` | – | `Space` |
| PATCH | `/spaces/{id}` | `{name?, color?, notify?}` | `Space`. `name`/`color` need the owner (`403 space_owner_required`); `notify` is this device's preference |
| DELETE | `/spaces/{id}` | `{confirm_name}` | `{deleted: true}` owner only; `400 space_confirm_mismatch` |
| POST | `/spaces/{id}/leave` | – | `{left: true}` member only; the owner gets `409 space_owner_cannot_leave` |
| POST | `/spaces/{id}/dismiss` | – | `{dismissed: true}` removes an ended space (`left`, `removed`, `closed`) from the list |
| POST | `/spaces/{id}/repair` | – | `Space` owner only: rotates the keys for the current members |

`Space`:

```json
{"id": "spc_…", "kind": "personal|shared", "name": "Familia", "color": "green",
 "role": "owner|member", "state": "active|bootstrapping|left|removed|closed",
 "owner": {"user_id": 1, "name": "Ana"} | null,
 "members_count": 3, "created_at": "ISO", "joined_at": "ISO", "ended_at": "ISO" | null,
 "usage": {"files": 1200, "bytes": 52428800000},
 "bootstrap": {"done": 10, "total": 40} | null, "notify": true,
 "pending_requests": 1, "error": Error | null}
```

- The personal space has `name: null` (clients show "Mi espacio"), `color: null`, `owner: null`.
- `color` is one of `indigo`, `shu`, `green`, `amber`: four `space-*` tokens that alias hues the design system already has (accent, shu, success, folder). The default is the first one no other space of this person uses.
- `pending_requests` (owner only) counts join requests awaiting a decision.
- `error.code` values for an active space: `space_keys_unreadable` (waiting for this person's other device or the owner), `space_keys_missing` (this person's grant for a new key was forged or unusable: the owner must repair access), `space_access_lost` (channels unreachable, not yet declared removed), plus the sync loop's own codes.

## 5. Members

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/spaces/{id}/members` | `?include_former` | `{items: [Member]}` (owner first, then by `added_at`) |
| DELETE | `/spaces/{id}/members/{user_id}` | – | `{member: Member, telegram_removed: bool}` owner only. `409 space_owner_cannot_be_removed` |
| GET | `/spaces/{id}/members/{user_id}/avatar` | – | small JPEG or 404 (Telegram profile photo, cached) |
| POST | `/spaces/{id}/members/{user_id}/verify` | `{verified: bool}` | `Member` (records or clears the mark for the emojis currently shown) |

`Member`: `{user_id, name, username, role, me: bool, added_at, removed_at, left_at, verified: bool, safety_emojis: ["🐙", …10] | null, key_changed: bool}`. `safety_emojis` is null for `me`. `key_changed` is true when a mark was recorded for other keys.

## 6. Invitations

Owner side:

| Method | Path | Body | Response |
|---|---|---|---|
| POST | `/spaces/{id}/invites` | – | `Invite` with `link`, `web_link`, `qr`. `409 space_members_limit`, `409 space_invites_limit`, `503 telegram_unavailable` |
| GET | `/spaces/{id}/invites` | – | `{items: [Invite]}` open and approved invites, with their requests |
| DELETE | `/spaces/{id}/invites/{invite_id}` | – | `Invite` (`revoked`) |
| POST | `/spaces/{id}/invites/{invite_id}/approve` | `{user_id}` | `Invite` (`approved`). `404 space_request_not_found`, `409 space_invite_used` |
| POST | `/spaces/{id}/invites/{invite_id}/reject` | `{user_id}` | `Invite` |

`Invite`:

```json
{"id": "inv_…", "space_id": "spc_…", "state": "open|approved|completed|revoked|expired",
 "created_at": "ISO", "expires_at": "ISO",
 "link": "bento://invite?v=1&d=…" | null, "web_link": "https://…/invite#v=1&d=…" | null, "qr": QR | null,
 "requests": [{"user_id": 7, "name": "Carlos Ruiz", "username": "carlos", "is_contact": true, "requested_at": "ISO", "state": "pending|approved|dismissed"}],
 "approved": {"user_id": 7, "name": "Carlos Ruiz"} | null}
```

`link`, `web_link` and `qr` are present while the invite is `open`. `web_link` is null without `public_site_url`. The requester's photo is `GET /spaces/{id}/members/{user_id}/avatar`, which also serves pending requesters.

Invitee side:

| Method | Path | Body | Response |
|---|---|---|---|
| POST | `/spaces/joins/preview` | `{link}` | `{space: {name, color}, owner: {name}, expires_at, already_member: bool, can_join: bool, reason: null \| "limit" \| "expired" \| "vault_not_ready" \| "own_space"}` (parses the link only; no network) |
| POST | `/spaces/joins` | `{link}` | `Join` (`waiting_approval`). `400 space_invite_invalid`, `410 space_invite_expired`, `409 space_already_member`, `409 space_limit_reached`, `409 vault_not_ready` |
| GET | `/spaces/joins` | – | `{items: [Join]}` (unfinished ones and those finished in the last 24 h) |
| GET | `/spaces/joins/{id}` | – | `Join` |
| DELETE | `/spaces/joins/{id}` | – | `Join` (`cancelled`; if Telegram admits the account later, the device leaves the channels) |

`Join`: `{id, state: "waiting_approval|joining|bootstrapping|completed|rejected|expired|cancelled|failed", space_id, space: {name, color}, owner: {name}, created_at, expires_at, error: Error | null}`. `joining` means the owner admitted the account and the key exchange is under way. Error codes: `space_invite_stale` (the owner's keys changed after the link was made: ask for a new one), `space_invite_revoked`, `space_grant_invalid`.

Joins and invites are persisted; restarting the API or the device does not cancel them.

## 7. Copy and move between spaces

| Method | Path | Body | Response |
|---|---|---|---|
| POST | `/spaces/transfer` | `{asset_ids?: [...], folder_ids?: [...], target_space_id, target_folder_id?: str, target_album_id?: str, mode: "copy" \| "move"}` (≤ 2,000 ids) | `202 {transfer_id, accepted: n}` |
| GET | `/spaces/transfers/{id}` | – | `{id, mode, state: "running\|completed\|failed\|cancelled", total, done, failed, target_space_id}` |
| DELETE | `/spaces/transfers/{id}` | – | cancels what has not started |

Each item is one `space_transfer` job. Photo-mode assets without a target folder are placed by date in the target space. A moved item's source goes to its trash only after the copy is stored locally in the target space. Transfers appear in Activity like uploads.

## 8. Activity, events, notifications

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

`GET /spaces/{id}/events?limit=` → `{items: [{user: {user_id, name}, kind: "added|trashed", count, day, last_at, sample_asset_ids}]}`: what other members did, newest first, for the "Novedades" strip and for notifications ("Carlos añadió 24 fotos a Familia"; only when `Space.notify`).

`GET /api/events` gains the topic `spaces` (membership, invites, joins, space list). Library topics are announced as today for any space.

## 9. Deep links and site

- `bento://invite?v=1&d=…` and `https://<site>/invite#v=1&d=…` open the join preview; they never join by themselves.
- Desktop: `parseDeepLink` returns `{kind: "invite", link}`; the web app navigates to `/invite?d=…`.
- Android: `bento://invite` and the verified App Link `/invite`.
- Site: `apps/site/src/invite/index.html` (+ `en/`), same behaviour as `/join` (reads the fragment locally, offers "Abrir Bento" and the downloads, no network request).

## 10. Ports (signatures fixed here; implementations per the architecture module map)

The signatures are written in the original Python notation. In the engine they are `#[async_trait]` traits with
the same names in `bento-ports/src/spaces.rs` and `bento-ports/src/telegram.rs`.

```python
# bento-ports/src/spaces.rs
class SpaceSessionPort(Protocol):
    def spaces(self) -> list[SpaceInfo]: ...                       # mounted spaces, personal first
    def current(self, space_id: str) -> SpaceContext | None: ...
    def require(self, space_id: str) -> SpaceContext: ...          # SpaceNotFoundError / SpaceNotReadyError
    def install(self, grant: SpaceGrant) -> SpaceInfo: ...         # mount a shared space
    def update_keyring(self, space_id: str, keyring: Keyring) -> None: ...
    def update_member_keys(self, space_id: str, keys: MemberKeys) -> None: ...
    def unmount(self, space_id: str, reason: SpaceEndReason) -> None: ...

class SpaceRegistryPort(Protocol):                                  # the member registry of one space
    def member(self, space_id: str, user_id: int) -> Member | None: ...
    def members(self, space_id: str, *, include_former: bool = False) -> list[Member]: ...
    def owner(self, space_id: str) -> Member: ...

# bento-ports/src/telegram.rs additions (VaultTransportPort keeps taking `layout`)
class SpaceTransportPort(Protocol):
    async def create_space_channels(self, space_id: str) -> VaultLayout: ...
    async def export_join_link(self, channel_id: int, *, title: str, expires_at: datetime) -> str: ...
    async def revoke_join_link(self, channel_id: int, link: str) -> None: ...
    async def check_join_link(self, link_hash: str) -> JoinLinkInfo: ...
    async def request_join(self, link_hash: str) -> JoinRequestResult: ...          # requested | already_member
    async def list_join_requests(self, channel_id: int, link: str) -> list[JoinRequester]: ...
    async def decide_join_request(self, channel_id: int, user_id: int, *, approve: bool) -> None: ...
    async def promote_member(self, channel_id: int, user_id: int) -> None: ...      # post_messages only
    async def remove_member(self, channel_id: int, user_id: int) -> bool: ...       # demote + remove
    async def my_role(self, channel_id: int) -> ChannelRole: ...                    # creator | admin | subscriber | none
    async def participants(self, channel_id: int) -> list[ChannelParticipant]: ...
    async def tidy_channel(self, channel_id: int) -> None: ...                      # mute, archive, Bento folder
    async def leave_channel(self, channel_id: int) -> None: ...
    async def delete_channel(self, channel_id: int) -> None: ...
    async def profile_photo(self, user_id: int) -> bytes | None: ...
```

Stage 32 ships `SpaceSessionPort` with `spaces`, `current`, `require` and `update_keyring`, all `async` like `VaultSessionPort` (the signatures above are otherwise binding); `install`, `update_member_keys` and `unmount` arrive with the types they take (Stage 34–35). `SpaceContext` lives in `bento-ports/src/spaces.rs` and `VaultContext` is an alias of it. `TelegramVaultBlobStore` takes a `SpaceSessionPort` and `RemoteBlobStorePort.store` takes `space_id`; deleting a blob's remote parts needs the space mounted, not unlocked.

Stage 34 adds `install`, `update_member_keys` and `unmount` to `SpaceSessionPort` (key store and `spaces` row only;
catalog cleanup on unmount is Stage 35), plus `SpaceRepositoryPort` (the `spaces` table), `SpaceRegistryPort` with
`registry`, `apply_keys_effect`, `owner_keys` and `anchor_owner_keys` beyond the three readers above,
`SecretEntitiesPort` (the personal `space_membership` / `space_invite` entities, used by the personal sync engine) and
`bento-ports/src/security.rs` `SpaceCryptoPort` (member keys, signed envelopes, member boxes, safety emojis). The
applier gains `SyncApplierPort::apply_signed_batch` and `apply_attribution`, the snapshot source `attribution`.

`VaultSessionPort` remains as the personal-space view (`current()` = `SpaceSessionPort.current("personal")`) so existing callers migrate one at a time.

## 11. CLI

Global flag `--space <id|name|personal>` (default `personal`) on every library command. New group:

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
```

Output shapes are the DTOs above. In JSON mode `spaces invite` emits `{"event": "space_invite", "link": …}` on stderr and `spaces join --wait` emits state changes as NDJSON.

## 12. Error codes

`spaces_disabled` (404), `space_not_found` (404), `space_not_ready` (409), `space_mismatch` (400), `space_limit_reached` (409), `space_members_limit` (409), `space_invites_limit` (409), `space_owner_required` (403), `space_owner_cannot_leave` (409), `space_owner_cannot_be_removed` (409), `space_confirm_mismatch` (400), `space_purge_not_allowed` (403), `space_invite_invalid` (400), `space_invite_expired` (410), `space_invite_revoked` (410), `space_invite_used` (409), `space_invite_stale` (409), `space_request_not_found` (404), `space_already_member` (409), `space_grant_invalid` (409), `space_keys_unreadable` (409), `space_keys_missing` (409), `space_sync_pending` (409), `space_access_lost` (409), `space_member_not_found` (404), `vault_not_ready` (409).

`space_sync_pending` (`details.reason`) means a keys message (removal, re-key, "Reparar acceso") cannot be written yet: `outbox` (`member` or `space` changes are still queued; other queued ops do not count), `channel` (the Sync channel is not pulled up to the keyring's epoch or, for a removal, up to the last batch this device posted), `keys_missing` (only the owner may write while a key is missing).
