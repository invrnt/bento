# Shared Spaces Architecture

Status: binding contract for shared spaces ("espacios compartidos", the family cloud). Stages 32–34 are implemented in the engine (no HTTP routes or clients yet); the plan and the open maintainer decisions are in [`design/shared-spaces.md`](../design/shared-spaces.md). It extends [`telegram-first.md`](telegram-first.md), which stays authoritative for everything not restated here (blob format, envelopes, HLC, merge rules, rate policy). HTTP and storage shapes: [`api/shared-spaces-contract.md`](../api/shared-spaces-contract.md). Screens and copy: [`product/shared-spaces.md`](../product/shared-spaces.md).

## Decisions

- A **space** is one replicated library: its own Telegram channels, keyring, sync log and trash. Every device has the **personal space** (today's vault, local id `personal`) and mounts zero to four **shared spaces** (`spc_…`). An item lives in exactly one space.
- A shared space belongs to several Telegram accounts. The **owner** ("organizador") is the account that created its channels; every other **member** ("miembro") is a channel admin with the single right `post_messages`. There are two roles in v1.
- The unit of trust in a shared space is the **person**, not the device. Each member has one signing key and one encryption key per space (the **member keys**), shared by all of that person's devices. A shared space has no device registry.
- A person's memberships (space keys and member keys) are stored **in their personal vault** as a synced, encrypted entity. Adding a device to the personal vault, or unlocking it with the recovery kit, mounts every shared space with no extra step. A shared space has no recovery code of its own.
- Everything a member writes to a shared space is **signed with their member key inside the encryption**. Receivers know who wrote each change and enforce the role rules below. Telegram learns nothing new: it already knows which account posted each message.
- People join through an **invite link or QR** that makes Telegram ask the owner for approval (join request). Keys travel sealed to the invitee's member key over the space's own Sync channel. The pairing relay is not used.
- Access to ciphertext is enforced by Telegram (channel membership), access to plaintext by the keyring. Removing a member revokes both: the account is removed from the channels and the keys rotate.
- Shared spaces need a personal vault in state `ready`. Local-only mode has none.
- Out of scope in v1: transferring ownership, co-organizers, read-only members, a shared Inbox channel, per-folder permissions, public links.

Limits (constants in `bento_domain::spaces`): 4 shared spaces per account (owned or joined), 10 members per space including the owner, 20 open invites per space, invite lifetime 7 days, space name 1–40 characters.

## Telegram layout

Created by the owner with `channels.CreateChannelRequest(broadcast=True)`, signatures off:

| Role | Title | About marker | Visibility (each member's own account) |
|---|---|---|---|
| files | `Bento · Compartido · Archivos` | `bento:v1:space-files:<space_id>` | muted, archived, in the `Bento` chat folder |
| sync | `Bento · Compartido · Sync` | `bento:v1:space-sync:<space_id>` | muted, archived, in the `Bento` chat folder |

- The about text also carries the line "Espacio compartido de Bento. No borres ni edites estos mensajes. bentocloud.app". The space **name never appears in Telegram**: titles are fixed, and the name is a synced field.
- Member admin rights are exactly `ChatAdminRights(post_messages=True)`. Members therefore cannot edit, delete or pin other accounts' messages, invite people, or change the channel. The owner (creator) can do all of it.
- Shared spaces are **not discovered** by scanning dialogs. A device mounts a space only from its personal `space_membership` entity. Personal vault discovery ignores `space-*` markers, and the chat pickers (share, import) hide every channel with a Bento marker, owned or not.
- A shared space has no Inbox channel. `layout.inbox` is null.

Assumptions about real Telegram that the simulator cannot prove are listed in [`design/shared-spaces.md`](../design/shared-spaces.md#stage-31-real-telegram-spike-gate) and gate the program.

## Keys

### Space keyring

Same structure and subkeys as the vault keyring, with `vault_id` = the space id (`spc_` + 22 base64url characters of 16 random bytes): `{"vault_id": "spc_…", "current_epoch": n, "keys": {...}}`. All HKDF salts and AADs that use `vault_id` therefore bind ciphertext to its space. A member who joins receives the **whole** keyring: they can read everything already in the space.

### Member keys

- `member_sign`: Ed25519. `member_box`: X25519, used with `seal_for_device` (the existing `BBOX` sealed box).
- `key_version` starts at 1 and grows by one at every re-key. A member row holds only the current public keys.
- The private halves exist only in key stores (`space.<space_id>.member`) and, encrypted, in the personal sync log.

### Signed payloads

Every sync batch and snapshot of a shared space is signed before sealing. The plaintext given to `seal` is:

```txt
"BSGN" | version u8 = 1 | user_id u64 BE | key_version u32 BE | signature 64B | payload
signature = Ed25519(member_sign, "bento/v1/space-sig" | 0x00 | space_id utf8 | 0x00 | purpose u8 | epoch u32 BE | SHA-256(payload))
payload   = zlib(JSON), exactly what an unsigned envelope would carry
```

`purpose` and `epoch` are the envelope's own. Personal-space envelopes stay unsigned (`payload` only); a reader chooses by the space kind, never by sniffing the magic.

Plaintext control documents (header, keys, invite messages) carry `"sig"`: base64url Ed25519 over `"bento/v1/space-doc" | 0x00 |` canonical JSON of the document without `sig`.

### Space header

The Sync channel's pinned message. Only the owner can pin, so only owner devices write it.

```json
{"bento": "space-header", "v": 1, "space_id": "spc_…", "created_at": "ISO-8601",
 "layout": {"files": <channel_id>, "sync": <channel_id>},
 "owner": {"user_id": 1, "key_version": 1},
 "snapshot": {"message_id": 123, "covers_through_message_id": 456, "created_at": "ISO-8601", "sha256": "b64url", "epoch": 2} | null,
 "sig": "b64url"}
```

- It has no `recovery` and no `mac`: it is authenticated by the owner's signature and holds no secret.
- A reader accepts it only when it is not edited, `space_id` and `layout` match what the device mounted, `owner.key_version` equals the owner key version the reader trusts, and `sig` verifies. Anything else counts as "no header": the device replays the Sync channel from its first message.
- Its only job is the snapshot pointer. Epochs are learned from keys messages.

### Personal entities (in the personal sync log)

Two entities are added to the personal space. Their secret fields are **never written to SQLite**: the outbox row and the snapshot source hold a reference, and the value is read from the key store when the batch or snapshot is sealed; applying one writes the key store.

| Entity | Key | Synced fields |
|---|---|---|
| `space_membership` | space id | `layout`, `owner` (`{user_id, key_version, keys: {"<version>": sign_pub}}`, every owner key this person's devices have seen), `name`, `color`, `role`, `joined_at`, `left_at`, `left_reason` (`left`, `removed`, `closed`), secret `keys` (`{key_version, sign_priv, box_priv, keyring}`) |
| `space_invite` | invite id | `space_id`, `created_at`, `expires_at`, `sync_link`, `files_link`, `state`, `approved_user_id`, secret `secret` |

- `space_membership.keys` merges instead of replacing: keyring epochs are united (a key already held must agree) and the member keys with the highest `key_version` win. A device whose key store holds more than the entity publishes the entity again.
- `owner` is the trust anchor for the space. A device adds the new version when it applies an owner re-key; versions are never removed, so a replay from the first message can check batches signed with earlier owner keys.
- `left_at` is a tombstone: every device of that person unmounts the space, and `keys` is cleared.
- `space_invite` lets any of the owner's devices finish an invitation another one started.

Consequences for the personal threat model: whoever can open the personal vault (a device, or the recovery kit plus the Telegram account) can open every shared space that person belongs to.

## Membership

Synced entities of a shared space (in addition to `folder`, `asset`, `album`, `album_item`, `asset_source`, `blob`, `thumbnail`, `thumbnail_pack`, `asset_index`; there is no `device` entity):

| Entity | Key | Synced fields |
|---|---|---|
| `space` | space id | `name`, `color`, `created_at`, `deleted_at` |
| `member` | Telegram user id (decimal string) | `name`, `username`, `role`, `sign_pub`, `box_pub`, `key_version`, `added_at`, `removed_at`, `left_at` |

The first batch of a space (genesis, signed by the owner) creates the `space` row and the owner's `member` row.

### Who may write what

The Sync channel's message order is the order of authority. A receiver checks each batch against the member registry **as it stands at that message**:

1. The envelope epoch passes the epoch floor (unchanged rule).
2. `user_id` is an **active** member (neither removed nor left), `key_version` equals that member's current version, and the signature verifies. Otherwise the whole batch is skipped (`skipped_messages`, reason `signature`, `member_unknown`, `member_removed` or `key_version`).
3. Each op is then checked on its own; a refused op is skipped (`skipped_ops`) and the rest of the batch applies.

| Op | Accepted from |
|---|---|
| `member`: creating a row, `role`, `removed_at` | the owner |
| `member`: `sign_pub`, `box_pub`, `key_version` | the owner, and only in the op that creates the row (later changes come from keys messages) |
| `member`: `name`, `username` | that member, or the owner |
| `member`: `left_at` | that member |
| `space`: any field | the owner |
| `purge` of a `folder`, `asset` or `album` | the owner, or the member who created that entity |
| `purge` of an `album_item`, `asset_source`, `blob`, `thumbnail`, `asset_index` | as for its asset (its album for `album_item`) |
| upsert of a `blob` or `thumbnail` row that exists already (any field) | the owner, or the member who created its asset |
| upsert that creates an `original` `blob` for an asset that exists already | the owner, or the member who created that asset |
| upsert that changes an existing `asset`'s `sha256`, `size_bytes`, `mime_type`, `kind`, `original_filename` or `motion_video_bytes` | the owner, or the member who created it |
| every other upsert (rename, move, `deleted_at`: trash and restore, favorite, dates, rotation, versions, albums; new assets, previews and thumbnails) | any member |

- The owner's row cannot be removed, and its `role` never changes. A member row's `role` is `member`.
- **Attribution** is derived, never taken from an op: when an upsert creates a `folder`, `asset` or `album`, the receiver stores the signer as `added_by_user_id`; when an accepted op sets `deleted_at`, it stores the signer as `deleted_by_user_id`. Both are local columns, included in snapshots, and ignored if they appear in op fields. A device records its own person as `added_by_user_id` of the rows it creates when it posts them, so all devices of the author judge later ops on them alike.
- A device **emits** a purge only when the rule above allows it. Automatic trash expiry and "Vaciar papelera" skip what the person may not purge; those items wait for a device of their creator or of the owner.
- Remote deletion follows the same line by construction: a member can delete only the Telegram messages their own account posted, the owner any.

### Snapshots

Only owner devices create snapshots and publish the header, on the usual schedule. A snapshot is a signed payload (`purpose = snapshot`) and adds the `space` row, the member registry and the attribution columns to the entity lines. A device bootstrapping a space applies the header's snapshot, sets the epoch floor to `(snapshot.epoch, covers_through_message_id)`, and pulls from there. Without an acceptable header it replays from the first message with the floor at `(1, 0)`. During a replay the owner's batches and keys messages are checked against the owner keys in `space_membership.owner.keys`: the genesis batch must be signed by version 1, and an owner re-key met on the way must lead to a version already listed with the same key, or to the next version after the highest one listed.

### Keys messages

`.bkeys` documents in the Sync channel, canonical JSON, not sealed as a whole:

```json
{"bento": "space-keys", "v": 1, "space_id": "spc_…", "epoch": 3,
 "sender": {"user_id": 1, "key_version": 2},
 "rekey": {"key_version": 3, "sign_pub": "b64url", "box_pub": "b64url", "proof": "b64url"} | null,
 "removed_user_ids": [7],
 "grants": {"<user_id>": {"key_version": 1, "sealed": "<b64url seal_for_device(box_pub, keyring_json, aad = space_id | 0x00 | epoch u32 BE)>"}},
 "commitment": "<b64url SHA-256(\"bento/v1/space-key-commitment\" | 0x00 | space_id | 0x00 | epoch u32 BE | key)>",
 "sig": "b64url"}
```

A message is applied only when all of this holds; otherwise it is skipped and changes nothing:

- It is not edited, `epoch` is exactly the current epoch + 1, and the sender is an active member whose `sig` verifies with the registered key at `sender.key_version` (the key **before** any `rekey`).
- `removed_user_ids` is empty unless the sender is the owner, and never names the owner.
- `rekey`, when present, is for the sender: `key_version` is the registered version + 1 and `proof` (Ed25519 by the new signing key over `"bento/v1/space-rekey" | 0x00 | space_id | 0x00 | user_id u64 BE | key_version u32 BE | sign_pub | box_pub`) verifies. A member's message must carry `rekey`; the owner's may omit it.
- `grants` has one entry per member that is active after the removals, each for that member's current `key_version` (the sender's new one). A message that leaves an active member out is invalid for everyone, so no member can lock another out. A member's message has no other entry. The owner's may grant more people (never one of its `removed_user_ids`): someone the owner admitted in a batch that fell below the floor is unknown to everyone else until that batch is sent again.

Applying it: open the own grant and take from it only the key of `epoch`, checked against `commitment` (the other epochs of a granted keyring are vouched for by nobody), raise the epoch floor to this message, update the sender's keys when `rekey` is set, set `removed_at` on the removed members, and publish the personal `space_membership` when anything of this person changed. A device that cannot open its grant because the box key is one version ahead waits for its personal sync (another of its devices re-keyed) and retries.

When they are written:

| Event | Writer | Content |
|---|---|---|
| The owner removes a member | owner | `removed_user_ids`, new epoch |
| A member left (`left_at` seen, or the account is gone from the channels) | owner, next time one of its devices syncs | `removed_user_ids`, new epoch |
| A person removes one of their devices from the personal vault | that person's removing device, for each shared space | `rekey`, new epoch; the owner also republishes the header |
| "Reparar acceso" (owner, manual) | owner | new epoch |

Own batches that land below the new floor are queued again under the current epoch and key version (existing rule).

### Stage 34 implementation notes

Binding until amended. Where Stage 34 had to choose or deviate, the rule is recorded here.

- **Ed25519** is `ed25519-dalek` 3 with strict verification (`verify_strict`); member boxes are the existing `BBOX`
  sealed box keyed by `box_priv`. Formats and pure rules: `bento_domain::space_crypto`, `space_rules`,
  `space_membership`; keys and envelopes: `bento_adapters::security::space_crypto::SpaceCrypto`.
- **Own batches** of a shared space are recognised only when both the batch's `device_id` is this device and the
  signer's `user_id` is this person. Otherwise another member could make this device re-publish their ops under its
  own signature through the below-floor republish rule.
- **Keys message epoch.** "The current epoch" is the epoch the Sync channel has reached on this device (its epoch floor,
  1 before any keys message), not the keyring's current epoch: a keyring that already holds later epochs (from the
  personal `space_membership`, or a snapshot) must still replay every keys message in order so that re-keys and
  removals reach the registry. A removal of this person counts only while this device does not hold that message's
  epoch (holding it means a later grant re-admitted it).
- **Grants that this device cannot open yet.** When the grant is for a newer member key version than this device holds
  (and no pending member keys match the message's `rekey`), the pull stops at that message without applying it or
  moving the cursor (`space_keys_unreadable`) and retries after personal sync.
- **A grant that does not deliver the committed key** (forged by a member, sealed to another key, absent while the
  keyring lacks the epoch): the message is still applied, because it is valid for everyone. Its registry effect and
  the epoch floor are applied, so this person's registry never diverges, then the device records `space.keys_missing`
  (`{epoch, message_id, commitment}`). The pull stops before that message (`space_keys_missing`, the cursor does not
  move). Each later pull looks for the key before it lists anything, so it does not matter whether the message is still
  in the channel; once settled, the cursor moves past that message. The key counts as found when the keyring holds a key
  that matches the commitment: from personal sync, or from this person's grant in any later keys message, such as the
  owner's "Reparar acceso" or another member's re-key. If the owner's next epoch
  (`epoch + 1`, owner-signed) does not carry it either, the owner's devices lack it too: the device moves on and what
  was sealed at that epoch is lost. That needs the committed key of that next epoch, from this person's grant or from
  the keyring held (someone who joined or re-keyed after the bad message has no grant they can open in the repair), or
  that the message removes this person. While a key is missing only the owner may write a
  keys message: a repair at the floor's epoch + 1 whose keyring leaves the missing epoch out.
- **Applying a keys message** is safe to interrupt at any point. This person's keys come first, in the key store (the
  promoted member keys, the committed epoch key), and storing them again changes nothing. Then one SQLite transaction
  writes what makes the message applied: the registry effect, the epoch floor and `space.keys_missing` (or
  `space.removed`, for a removal of this person). What follows (dropping re-keys that lost, unmounting after a removal,
  moving the cursor) is finished by the next pull.
- **The owner's changes ahead of the channel.** Admissions and removals are applied on the owner's device before they
  are posted, so another person's message may precede them in the channel. When the owner's device would refuse a keys
  message (`grants`, `sender`) or a batch's signer, it checks again against the registry without its own `member` ops
  that are still queued or that it has not met in the channel yet: that is the registry everyone else judges with.
- **Someone admitted below the floor** can read as soon as an owner's message grants them, but nobody accepts what they
  sign before their `member` row reaches the channel again. A device whose registry does not hold this person's own row
  keeps their ops in the outbox.
- **Order of a shared outbox.** Whoever creates the `asset` row is its creator, so no op that names an asset leaves
  before the asset's own op: the `asset` goes right before its original `blob`, in the same batch, and its previews and
  playback copies are held with its thumbnails until then. The personal space keeps its order.
- **Writing keys messages** needs a caught-up device. The `member` and `space` ops of the space's outbox must be
  flushed, so removals reach everyone before the message (other ops, such as a long upload, may wait: they are sealed
  under the new epoch), and the channel's epoch floor must equal the keyring's epoch. Otherwise the call fails
  with `space_sync_pending` (`reason`: `outbox`, `channel`, `keys_missing`). The message's epoch is the floor's
  epoch + 1, and it is self-validated against the floor's epoch. A removal also waits (`channel`) until this device has
  met every batch it posted in its own pull: an admission below the floor is unknown to everyone else, who would refuse
  its removal. The owner then repairs without the removal, syncs, and removes.
- **Snapshot signature.** Before bootstrap there is no owner row, so a snapshot is accepted when it is signed by the
  owner at the header's `owner.key_version`, with the anchored owner key of that version, and sealed at the header
  pointer's `epoch`. The header pointer's `epoch` is the sealing epoch.
- **Snapshot floor.** The signed payload carries `"channel_epoch"`: the epoch the owner's channel had reached at
  `covers_through_message_id`. It must be between 1 and the sealing epoch. A bootstrapping device raises the floor to
  `(channel_epoch, covers_through_message_id)`, not to the sealing epoch, so it never skips a re-key after the
  cursor. Owner devices only snapshot when their keyring's epoch equals the floor's and no key is missing.
- **Attribution in snapshots** travels as a top-level `"attribution": [{"entity", "id", "added_by", "deleted_by"}]`
  list of the signed snapshot payload (omitted for the personal space, whose snapshots are unchanged). A received op
  only moves `deleted_by_user_id` when its `deleted_at` won LWW and was written.
- **Thumbnail packs** (`thumbnail_pack`) are derived data: any member may upsert or purge them (the table did not list
  them).
- **Unknown fields of `member` ops** are dropped by the decoder before authorization; an op that mixes an allowed and a
  refused field is refused as a whole.
- **Personal entities.** Secret placeholders are `{"$secret": "space.<id>.member"}` (resolves to
  `{key_version, sign_priv, box_priv, keyring}`) and `{"$secret": "space.invite.<id>"}` (resolves to the base64url
  secret). A key or owner-key conflict while merging a received `space_membership` is logged and the op skipped, so
  personal sync never stalls on it. Older releases do not know these entity names and skip a whole personal batch
  that carries one; they are only emitted once this person has a shared space (behind `spaces_enabled`).
- **Re-key ordering.** `SpaceWriter::rekey` adds the new member keys to the *pending* ones (`space.<id>.pending`, a list
  of `{epoch, key_version, sign_priv, box_priv}`) before it posts. They also travel in `space_membership.keys.pending`,
  so this person's other devices hold them. Telegram may accept a message whose post failed here, and two devices may
  re-key at once, so pending keys are never replaced: a retry for the same epoch and version posts the same keys, and
  `merge_secrets` unites both lists. The engine makes a candidate the current member keys when it applies an accepted
  keys message from this person whose `rekey` carries its public keys; every other candidate for that version goes, and
  so do those for an epoch another message took: those re-keys lost. The epoch key of a retried message is a new one,
  which is safe: the accepted message grants its own to keys this person holds. A caller learns whether its message was
  the accepted one only by pulling.
- **Content of an asset.** A purge of a `blob` or `thumbnail` is authorized by its asset's creator, and a blob's parts,
  hash and key epoch say where the content is. So any upsert of an existing row of these (re-pointing it, emptying
  `parts`), a new `original` blob for an existing asset (readers take the newest) and a changed content field of an
  existing `asset` are refused (`immutable`) unless the signer is the owner or created that asset. No flow of this
  release writes those on another member's asset: a re-upload or a remote original after a preview come from the
  uploader's own device, a duplicate reuses the asset without touching them, and an edit is a new asset. An `asset` op
  that repeats the content fields unchanged is fine. Any member's device may still add previews, playback copies and
  thumbnails to an asset it did not create (derived data), but only the asset's creator or the owner changes them later.
- **Own writes** (`SpaceWriter::record_ops`) are applied and queued in the space's outbox in one transaction: when the
  applier refuses any op, nothing is applied or queued.
- **Secrets on re-publish.** An own personal batch that lands below the epoch floor is queued again. Its
  `space_membership` / `space_invite` secrets go back to the outbox as `$secret` placeholders, never as resolved
  values.
- **Personal batches.** `space_membership` and `space_invite` ops are posted in personal batches of their own, never
  mixed with ordinary ops, so an older release that skips them loses nothing else.

## Invitations

One protocol for in-person and remote invitations. The link is the only thing the two people exchange.

### Link

```txt
bento://invite?v=1&d=<base64url>            (QR and in-app)
https://<site>/invite#v=1&d=<base64url>     (fragment never reaches a server; the page offers "Abrir Bento")
```

`d` is canonical JSON:

```json
{"i": "inv_…", "s": "spc_…", "k": "<32 random bytes, b64url>", "ls": "<sync invite hash>", "lf": "<files invite hash>",
 "o": {"u": 1, "kv": 1, "p": "<owner sign_pub>", "n": "Ana"}, "n": "Familia", "c": "green", "x": 1767225600}
```

- `ls` and `lf` come from `messages.ExportChatInviteRequest(request_needed=True, expire_date=x, title="bento:<invite_id>")` on each channel.
- `k` authenticates the invitee's keys to the owner; `o.p` authenticates the owner's grant to the invitee. Neither decrypts anything by itself: whoever reads the link in transit learns no key and cannot read the space.
- An invite admits **one** account. It ends when a member is admitted, when the owner cancels it, or at `x`; the owner's device then revokes both Telegram links.

### Flow

1. **Invitee** opens the link ("Unirme"). The device checks `x`, the limits and that it is not a member, calls `messages.CheckChatInviteRequest` on both hashes (must be broadcast channels that ask for approval), generates member keys at version 1, and calls `messages.ImportChatInviteRequest` on both (`INVITE_REQUEST_SENT`). State `waiting_approval`.
2. **Owner** devices learn of the request (`UpdatePendingJoinRequests`, and `messages.GetChatInviteImportersRequest(requested=True)` on each sync cycle while invites are open) and show who is asking, from Telegram: name, username, photo, and whether the account is one of the owner's contacts. "Admitir" runs `messages.HideChatJoinRequestRequest(approved=True)` and `channels.EditAdminRequest(post_messages)` on both channels and records `approved_user_id`. "Rechazar" dismisses the request.
3. **Invitee** device, once it is an admin of both channels, posts `<uuid>.binv` to Sync:

   ```json
   {"bento": "space-hello", "v": 1, "space_id": "spc_…", "invite_id": "inv_…", "user_id": 7, "name": "Carlos", "username": "carlos",
    "key_version": 1, "sign_pub": "b64url", "box_pub": "b64url",
    "tag": "b64url HMAC-SHA256(HKDF-SHA256(k, salt = invite_id, info = \"bento/v1/space-invite-auth\"), canonical JSON without tag and sig)",
    "sig": "b64url, by the invitee's new signing key"}
   ```

4. **Owner** device (automatic, any device holding the `space_invite`): the hello must be unedited, for an open invite whose `approved_user_id` equals `user_id`, with a valid `tag` and `sig`. It then publishes the `member` row in an owner-signed batch and posts `<uuid>.binv`:

   ```json
   {"bento": "space-grant", "v": 1, "space_id": "spc_…", "invite_id": "inv_…", "user_id": 7, "epoch": 3,
    "sealed": "<b64url seal_for_device(box_pub, grant_json, aad = \"bento/v1/space-grant\" | 0x00 | space_id | 0x00 | invite_id)>",
    "sig": "b64url, by the owner"}
   ```

   `grant_json` = `{"keyring": {...}, "layout": {...}, "created_at": "…", "name": "…", "color": "…", "owner": {"user_id", "key_version", "keys": {...}}}` (`owner` as in `space_membership`; its current key must be the `o.p` of the link). The invite becomes `completed`, its Telegram links are revoked and other pending requests on it are dismissed.
5. **Invitee** device verifies `sig` with `o.p` (the owner key must still be at `o.kv`; otherwise the invite is stale and fails with `space_invite_stale`), opens the grant, checks that `layout` holds the channels it joined, stores the keys, publishes its personal `space_membership`, mutes and archives the channels, and bootstraps. It deletes its own hello (best effort).

Steps 3–5 need no interaction. When both people are in the app they take seconds; otherwise each step runs the next time that side's device syncs. Sync loops skip `.binv` documents; the spaces service reads them with its own cursor. Edited invite messages are ignored.

### What the invitation protects

- Someone who only sees the link cannot join without the owner admitting their Telegram account, and learns no key.
- An account admitted by mistake that does not hold `k` gets no grant. An approved account that has posted no valid hello when the invite expires or is cancelled is removed from both channels by the owner's device.
- An active attacker who both reads the link **and** can alter Sync messages (Telegram itself, when the link was sent through Telegram) could swap the invitee's keys in step 3. The **safety emojis** detect it: ten emojis from the pairing list, taken from `HKDF-SHA256(SHA-256(space_id | min(sign_pub_a, sign_pub_b) | max(...)), info = "bento/v1/space-safety")` (60 bits), the same on both people's screens for a pair of members. Comparing them is optional and marks the member as verified on that device; a member whose keys change loses the mark. A link shown as a QR and scanned in person never leaves the room.

## Leaving, removal, deletion

- **Remove a member** (owner): demote and remove the account from both channels (`channels.EditAdminRequest` with no rights, then `channels.EditBannedRequest(view_messages=True)`), publish `member.removed_at`, rotate with `removed_user_ids`. Unlike a removed device of one's own account, a removed member loses access to the ciphertext too; what their devices already downloaded stays with them.
- **Being removed**: a device that applies an owner keys message listing its user, or that gets `CHANNEL_PRIVATE` for both channels during three consecutive cycles spanning at least 10 minutes, unmounts the space with reason `removed` (or `closed` when it applied `space.deleted_at`) and publishes the tombstone.
- **Leave** (member): publish `member.left_at`, wait for the flush, `channels.LeaveChannelRequest` on both, publish the tombstone with reason `left`. What the person added stays in the space.
- **Delete** (owner): publish `space.deleted_at`, wait for the flush, `channels.DeleteChannelRequest` on both, publish the tombstone with reason `closed`. The owner cannot leave without deleting.
- **Unmounting** removes the space's keys from the key store, its catalog rows, sync state, cache and search entries from the device. The `spaces` row stays in state `left`, `removed` or `closed` until the person dismisses the notice.
- **Device removed from the personal vault**: it drops the personal keyring and every space key (`forget_keys_after_removal`); the removing device re-keys each shared space (table above).

## Sync engine

- `SpaceContext` replaces `VaultContext`: `{space_id, kind, layout, keyring, device, account, member}` where `member` (the signer and the registry reader) is null for the personal space.
- One sync loop per mounted space in the worker, sharing the Telegram client and the per-channel budgets. The personal loop runs first after start, because it can mount, re-key or unmount the others.
- Every piece of sync state is keyed by space: the outbox, field clocks, purge list, applied batches, and the state keys (cursor, epoch floor, HLC stays per device). Change capture routes each changed row to its space's outbox through the row's `space_id` (or its parent's).
- `space_id` is a local routing column. It is never a synced field: an op belongs to the log it arrives in.
- Cross-space references are invalid: a folder's parent, an asset's folder and an album's items are in the same space. An op that points elsewhere is applied with the existing "missing reference" rule (treated as root or ignored until it resolves in that space).
- Deterministic photo folder ids (`bento_domain::photo_layout`) include the space id for shared spaces, so the same month in two spaces is two folders.
- Peer indexing (`index_peer_assets`) and the Telegram-origin rule apply per asset exactly as today; other members' assets are peer assets.

## Moving between spaces

Copy and move are local operations of the device that asks for them: materialize the original (cache or download), ingest it into the target space as a new asset that keeps `filename`, capture time fields, `exif`, dimensions and `favorite = false`, and for a move send the source to its space's trash. Folders are recreated by name under the chosen target folder. Bytes are encrypted again under the target space's keys and uploaded again. An "instant copy" that reuses the uploaded ciphertext is a later, optional stage ([design](../design/shared-spaces.md#stage-41-instant-copy-optional)).

## Fake Telegram cloud

The simulator gains what shared spaces need, and only that: several accounts (each authorization belongs to one), per-account dialogs, mute/archive/folder state and Saved Messages; per-chat members with a role and admin rights; a sender on every message; permission checks on post, edit, delete and pin; invite links with `request_needed`, expiry and revocation; join requests (list, approve, dismiss); promote, demote, remove, leave and delete channel. Two Bento instances signed in to different fake accounts behave like two people.

## Module ownership (backend)

Rust modules of the engine crates (`apps/engine/crates/bento-*/src`):

- `bento_domain::spaces` (ids, limits, roles, states, invite link codec), `bento_domain::space_rules` (registry, authorization table, keys-message and header validity as pure functions), `bento_domain::space_membership` (the personal entities and their merge), `bento_domain::space_crypto` (signed payload framing, signed messages, safety emoji input); crypto primitives stay in `bento_domain::security` / `bento_adapters::security`.
- `bento_ports::spaces` (`SpaceSessionPort`, `SpaceRegistryPort`, `SpaceTransportPort`), `bento_ports::telegram` gains the membership calls.
- `bento_application::spaces` (`service` create/leave/delete, `members`, `invites`, `joins`, `rekey`, `transfer`, `events`), `bento_application::sync` (signature and authorization checks in `apply`, space keys in `keys`).
- `bento_adapters::spaces` (repositories), `bento_adapters::telegram_mtproto::spaces`, `bento_adapters::fake_telegram` (accounts and membership).
- `bento_http::routes_spaces`, `bento_cli::commands::spaces`, worker wiring in `bento-worker`.
