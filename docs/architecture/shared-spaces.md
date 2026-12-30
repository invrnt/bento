# Shared Spaces Architecture

Status: binding contract for shared spaces ("espacios compartidos", the family cloud). Implemented in the engine and every client, and on by default; the plan and the open maintainer decisions are in [`design/shared-spaces.md`](../design/shared-spaces.md). It extends [`telegram-first.md`](telegram-first.md), which stays authoritative for everything not restated here (blob format, envelopes, HLC, merge rules, rate policy). HTTP and storage shapes: [`api/shared-spaces-contract.md`](../api/shared-spaces-contract.md). Screens and copy: [`product/shared-spaces.md`](../product/shared-spaces.md).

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

Assumptions about real Telegram that the simulator cannot prove are listed in [`design/shared-spaces.md`](../design/shared-spaces.md#stage-31-real-telegram-spike-gate) and are still to be confirmed.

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
| `space_invite` | invite id | `space_id`, `created_at`, `expires_at`, `sync_link`, `files_link` (both always null, see below), `state`, `approved_user_id`, secret `secret` (the link secret and both Telegram links) |

- `space_membership.keys` merges instead of replacing: keyring epochs are united (a key already held must agree) and the member keys with the highest `key_version` win. A device whose key store holds more than the entity publishes the entity again.
- `owner` is the trust anchor for the space. A device adds the new version when it applies an owner re-key; versions are never removed, so a replay from the first message can check batches signed with earlier owner keys.
- `left_at` is a tombstone: every device of that person unmounts the space, and `keys` is cleared.
- `space_invite` lets any of the owner's devices finish an invitation another one started. Its Telegram links open the
  door to a join request, so they travel and rest with the secret, never in the clear fields.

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
| `purge` of a `folder`, `asset` or `album` | the owner, or the member who created that entity (only the owner for a dated folder purged before) |
| `purge` of an `album_item`, `asset_source`, `blob`, `thumbnail`, `asset_index` | as for its asset (its album for `album_item`) |
| upsert of a `blob` or `thumbnail` row that exists already (any field) | the owner, or the member who created its asset; to move it to another asset, the member who created both |
| upsert that creates an `original` `blob` | the owner, or the member who created its asset |
| upsert that changes an existing `asset`'s `sha256`, `size_bytes`, `mime_type`, `kind`, `original_filename` or `motion_video_bytes` | the owner, or the member who created it |
| every other upsert (rename, move, `deleted_at`: trash and restore, favorite, dates, rotation, versions, albums; new assets, previews and thumbnails) | any member |

- The owner's row cannot be removed, and its `role` never changes. A member row's `role` is `member`.
- **Attribution** is derived, never taken from an op: when an upsert creates a `folder`, `asset` or `album`, the receiver stores the signer as `added_by_user_id`; when an accepted op sets `deleted_at`, it stores the signer as `deleted_by_user_id`. Both are local columns, included in snapshots, and ignored if they appear in op fields. A device records its own person as `added_by_user_id` of the rows it creates when it meets its own batch in the channel, so all devices of the author judge later ops on them alike; in the same way it records them as `deleted_by_user_id` of the rows it trashes, while that `deleted_at` still wins, and clears it on a restore.
- **Two creators of one id.** Members who are apart create the same dated folders. The first accepted creation in the channel names the creator on every device: a creation (the op that carries `created_at`) that meets a row without an author records its signer, and later ones change nothing. That is why posting records nobody: a batch of somebody else may already be in the channel. Batches below the epoch floor name nobody. One case is left: a device that goes back for a batch it could not open (a lost epoch key) reads it out of order and may name the other creator.
- **Parents.** An op never puts an item inside a folder of another space, nor a file inside a folder that was purged here: it goes to the root of its space. A folder nobody has sent yet keeps its place, and the item appears in it when it arrives; items of other spaces that waited under that id go to their own root.
- **Dated folders come back.** A purge is final, except for the folders whose ids come from the date (`photo_folder_ids`) in a shared space: anyone who adds a photo of that month later creates the same id again. There the tombstone keeps the clock of the *last* purge, and the folder is purged while the clock of its `created_at` is not above it. Only an op that carries a readable `created_at` with a newer clock brings it back, from a batch or a snapshot. Ops, snapshot fields and placements at or below the purge clock never apply, so what the old folder held stays at the root of the space, and its creator does not become the creator of the new one. A purge that arrives after a newer creation leaves the folder, sends to the root what was placed in it up to the purge, and clears its creator. What somebody put in the folder *after* the purge, before anyone created it again, shows at the root meanwhile: the device keeps the folder it belongs in (`space.placement.<entity>:<id>`), snapshots say that folder instead of the root, and it goes in when the folder comes back, unless it was moved since or a later purge covers it. Where everything ends does not depend on the order of ops, snapshots and tombstones. Who made the folder may: so once a dated folder was purged, only the owner may purge it again, on every device that receives the purge and in what each one offers and emits. In the personal space every purge stays final.
- A device **emits** a purge only when the rule above allows it. Automatic trash expiry and "Vaciar papelera" skip what the person may not purge; those items wait for a device of their creator or of the owner.
- Remote deletion follows the same line by construction: a member can delete only the Telegram messages their own account posted, the owner any. What Bento asks Telegram to delete is limited further ([below](#which-messages-a-blob-may-touch)).
- A `member` op names its row with the plain decimal user id; any other spelling of it is `invalid`.

### What a value may say

A signature proves who sent a value, not that it makes sense. Every receiver checks each field when it applies it, in
batches and snapshots alike and in the personal space too (`bento_adapters::sync::mapping`). A field that fails is
dropped with a warning; the rest of the op, and of the batch, applies.

- **Ids** of folders, assets, albums, blobs, thumbnails and packs are one plain path component of at most 64 characters
  (letters, digits, `-`, `_`, `.`; no leading or trailing dot, no Windows device name, not `playback`), and a synced
  blob is never a `local_` one (`bento_domain::ids`). All ids of every released version are. An op with another id is
  skipped. Whatever makes a path from an id checks it again.
- **Numbers** have ranges: sizes 0 to 64 TiB, dimensions up to 1,000,000, rotation 0, 90, 180 or 270, coordinates on the
  globe, part sizes up to 4 GiB. **Dates** are of the years 1 to 9999, `taken_local` starts with a real day, and texts
  have at most 4,096 characters.
- **Lists of values that may grow** (`asset.kind`, `media_subtype`, `placement`, `taken_source`; `blob.kind`,
  `encryption_mode`) are stored as they came when they look like such a value (up to 32 letters, digits, `-`, `_`, `.`),
  and read as unknown: the asset shows as a plain file, the blob is not used. A local edit leaves them alone, so after
  an update the device reads them without anyone sending them again.
- `asset.mode` is closed: an item of an unknown mode would show in no view.

A dropped field records no clock, so every device ends with the newest value that passes, whatever the order. The price
is that **a rule cannot be widened later in place**: older devices never keep what they dropped. A new `mode`, a larger
range or another id shape needs a new field.

A row that cannot be read, from before these rules or from a newer version, is left out by itself: it does not stop a
listing, a total or a purge.

### Which messages a blob may touch

The `parts` of a blob say in which channel and message each piece is. They come from other people, and it is this
person's Telegram account that would read or delete them. So they are never taken as they are:

- **Only the Files channel of the blob's own space**, the one this device recorded when it created or joined the space
  (`spaces.files_channel_id`; `vault.layout` for the personal space), compared in marked (`-100…`) or bare form. An op or
  snapshot with a part elsewhere has its `parts` dropped, and the blob store checks again before it reads or deletes
  anything. Deleting messages exists for channels only in the MTProto adapter.
- **At most 10,000 parts** per blob, contiguous from 0. An upload uses larger parts rather than more.
- **Deleting** leaves alone every message that a blob of another asset also names. In a shared space the message must
  also hold the document this very blob uploaded: its name comes from the space, asset, kind, content hash, size, blob id
  and part number, so it can be worked out from the row and tells apart an upload of somebody else that no row names yet.
- A part that is not this blob's to delete, or that Telegram does not let this person delete, is skipped, and the purge
  ends as usual. The message may stay in the channel; it is encrypted and nothing points to it.

The channels of a vault or a space never change, so no legitimate blob has parts elsewhere. What a device kept from a
vault it no longer uses could not be read before either; now its purge ends too.

Previews, thumbnails and thumbnail packs only show on items of their own space. An original that another member added does
not count as this person's copy when a phone frees up space, nor one without an author, unless its creation is still in
this device's outbox.

### Trash

`deleted_at` is a value of whoever trashed the item. In a shared space it decides *whether* something is in the trash,
never *for how long*:

- Each device keeps in `trash_seen` (local, never synced) when it first saw an item of a shared space in the trash, by its
  own clock. Retention, `purge_at` and the notices of what others trashed count from there. An item trashed on this
  device counts from its `deleted_at`, which is the same moment.
- Another date for something already in the trash moves nothing. Restoring ends the count, and trashing again starts a new
  one. A date in the future counts from now, and `GET /trash` shows it as now.
- What arrives already in the trash, in a batch or in the snapshot of a new device, counts from its arrival.
- A trashed folder waits for the last thing that got there: something moved or uploaded into it later gives the whole
  folder its days again. So does what goes in it when a dated folder comes back.
- A dated folder that comes back after a purge starts without a date, and trashing it again gives it all its days. What a
  purge sends to the root is no longer in the trash because of where it was.
- Devices see things at different times, so each has its own date. The first device that may purge the item (its
  creator's or the owner's) does it for everyone with an ordinary `purge` op.
- What was in a shared trash when the device upgraded (migration 0020) counts from the upgrade.
- The personal space goes by `deleted_at`, as always.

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

- `readmit`, absent unless used, gives an active member who lost their member keys new ones: `{"user_id": 7,
  "key_version": 2, "sign_pub": "b64url", "box_pub": "b64url"}`. Only the owner may send it, never for the owner, for
  someone the message removes or for anyone who left or was removed; `key_version` is that member's registered version
  + 1 and their grant is for it. See [readmission](#readmission).

Applying it: open the own grant and take from it only the key of `epoch`, checked against `commitment` (the other epochs of a granted keyring are vouched for by nobody), raise the epoch floor to this message, update the sender's keys when `rekey` is set and that member's when `readmit` is, set `removed_at` on the removed members, and publish the personal `space_membership` when anything of this person changed. A device that cannot open its grant because the box key is one version ahead waits for its personal sync (another of its devices re-keyed) and retries.

When they are written:

| Event | Writer | Content |
|---|---|---|
| The owner removes a member | owner | `removed_user_ids`, new epoch |
| A member left (`left_at` seen) | owner, next time one of its devices syncs | `removed_user_ids`, new epoch |
| A person removes one of their devices from the personal vault | that person's removing device, for each shared space | `rekey`, new epoch; the owner's next snapshot republishes the header |
| "Reparar acceso" (owner, manual) | owner | new epoch |
| The owner approves a member who lost their keys and asks again | owner | `readmit`, new epoch |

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
  (`{epoch, message_id, commitment, sender}`). The pull stops before that message (`space_keys_missing`, the cursor does not
  move). Each later pull looks for the key before it lists anything, so it does not matter whether the message is still
  in the channel; once settled, the cursor moves past that message. The key counts as found when the keyring holds a key
  that matches the commitment: from personal sync, or from this person's grant in any later keys message, such as the
  owner's "Reparar acceso" or another member's re-key (Stage 35a adds a `space-key-share`, below). If the owner's next epoch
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
  that carries one; they are only emitted once this person has a shared space.
- **Entities passed over.** A device with the flag off moves its cursor past these entities. An engine that reads them
  writes down how far it did (`space.entity.read`, with the epoch floor there), and before its next pull reads what lies
  between that and the cursor once more, for these entities only. It lists the channel's messages, downloads only the
  batches Telegram dates 2026-12-23 or later (`SyncPolicy::secret_entities_since`: no engine published these entities
  before, and no release up to 0.5.0 did), and applies or counts nothing else. Everybody who updates from such a release
  goes through this, so it never holds the library back: each pull gives it 10 seconds, and after a failure the pull goes
  on and it is tried again 15 minutes later. Meanwhile the pull applies what is new, which this meets again to no
  effect: each field keeps its newest value. Progress is saved per page and when the time ends. Turning the flag off and
  on again reads what came in between.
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
  `parts`), a new `original` blob (readers take the newest) and a changed content field of an
  existing `asset` are refused (`immutable`) unless the signer is the owner or created that asset. No flow of this
  release writes those on another member's asset: a re-upload or a remote original after a preview come from the
  uploader's own device, a duplicate reuses the asset without touching them, and an edit is a new asset. An `asset` op
  that repeats the content fields unchanged is fine. Any member's device may still add previews, playback copies and
  thumbnails to an asset it did not create (derived data), but only the asset's creator or the owner changes them later.
  A row moves to another asset only when the signer created both. **An asset that is not here has no known creator**, so
  an `original` for it, or a row that moves to it, is taken from the owner only. An `asset` always leaves before its
  original, so this refuses nothing legitimate, and as everyone reads the channel in the same order, every device
  refuses the same ops. Previews and thumbnails of an asset that has not arrived are taken, as of any other.
- **An original has the content its asset names.** In a shared space readers pass over an `original` whose `sha256` is not
  the asset's, whoever wrote it, and a download whose row has no `sha256` is compared with the asset's.
- **Own writes** (`SpaceWriter::record_ops`) are applied and queued in the space's outbox in one transaction: when the
  applier refuses any op, nothing is applied or queued.
- **Secrets on re-publish.** An own personal batch that lands below the epoch floor is queued again. Its
  `space_membership` / `space_invite` secrets go back to the outbox as `$secret` placeholders, never as resolved
  values.
- **Personal batches.** `space_membership` and `space_invite` ops are posted in personal batches of their own, never
  mixed with ordinary ops, so an older release that skips them loses nothing else.

### Stage 35a implementation notes

Binding until amended. Everything here runs unless `BENTO_SPACES_ENABLED` is `false`
([contract § 1](../api/shared-spaces-contract.md#1-feature-flag)). State keys and their formats are in
[contract § 2](../api/shared-spaces-contract.md#2-storage-migration-0015_spaces).

**The lifecycle service.** `SharedSpaces` (`bento_application::spaces::lifecycle`) is the only entry point: one per
process, shared by the API and the worker. Whatever changes a space holds that space's lock (*Locks*, below). An operation
writes down what was asked before its first effect, tries it at once, and leaves the rest to `reconcile`. What was asked
lives in three places: the *steps* (`space.steps`: creation, removals, re-keys, repair, leave, delete), the
`space_invites` rows and the `space_joins` rows. Every effect may be repeated.

- Steps belong to the device that wrote them; its owner's other devices do not see them. They still finish a deletion
  once they apply `space.deleted_at`, and the removal of a member who left.
- `reconcile` does nothing until the personal vault is open. It then publishes the personal entities again if needed
  (S35-R5), carries on with creations, and for each space with its end, its members and keys, and (owner) its
  invitations. Joins come last. One failure never stops the others, and nothing is asked of Telegram unless something is
  under way (an open invitation, an unfinished join or a cancelled one still watched counts).
- **Create** stores the keys first, then finds or creates the channels by the marker in their description, mounts the
  space, records the genesis batch and publishes `space_membership`. Asking again for the same name and color resumes a
  creation that stopped halfway. With a client's `creation_id` the id is in the step from before the first effect, and
  moves to `space.creations` before the step goes, so at every moment one of the two finds the space again. A creation or a join under way takes one of the four places.

**Locks.** Nothing global is held while Telegram answers, so a slow answer or a flood wait delays only its own space. In
the order they are taken (`lifecycle/locks.rs`):

1. *Passes*: one `reconcile` at a time. Operations never take it.
2. *The gate*: every operation shares it; `forget_all` takes it alone, so no key is written after they were deleted.
3. *The space*: whatever changes a space, its invitations or a join of it, also across Telegram's answers. It keeps one
   keys message in flight per space, the limits of members and invitations, and the order of admitting, putting out,
   leaving and deleting.
4. *The ledger*: who takes the next of the four places, and which space a `creation_id` made. Local reads and writes only.

`space.steps` and `space.creations` are whole documents every space shares, so their store does one read and write at a
time. A pass takes the spaces at once, each with its own lock, and moves on without the ones that take longer than 20
seconds: they finish on their own, also past the worker's stop, until the process ends. `purge_ended` skips a space that is busy. The Telegram folder is one document for all
spaces, so tidying it has a lock of its own.

**Members and keys.**

- **Remove**: the account leaves the Sync channel, then Files; only then is `removed_at` recorded; the keys message
  follows once that op was posted and met in this device's own pull. If Telegram refuses, the row does not change.
- One keys message carries every removal and re-key that is waiting. While one this device posted has not been met in
  the channel (`space.posted_keys`), no other is posted.
- A step is done when the channel says so, never when its message is posted: a removal when an accepted keys message
  names that person (`space.removed_users`) at an epoch after the one it started from, a re-key when this person's key
  version grew, a repair when the channel's epoch grew and no key is missing.
- **The owner's own re-key waits** while an approved invitation has an active member without a grant: the link only
  vouches for the owner's current keys. It waits at most 15 minutes from when it was first held, so that a lost device
  is not trusted for longer.
- **A member who left** gets a removal step from any owner device that replayed the channel. An account that is gone
  from the channels without a `left_at` is not detected.
- **Safety emojis** are computed between this device's own key (the one it holds, not the registry's copy, which the
  organizer writes) and another member's registered key. The mark that records a comparison (`verified_fingerprint`) came
  with Stage 35b (below).

**Invitations, organizer.**

- The link secret and both Telegram links are one key store value (`space.invite.<id>`), stored before the row exists
  and deleted last. A finished invitation that still has it is closed again on the next pass: waiting requests are
  turned down, both links revoked, and an approved account without a `member` row taken out of the channels (next
  point). `space.hello.<id>` goes last and marks a closing that is not done.
- **Put out, or banned.** What proves that an approved account never had a key is the registry: a grant is only posted to
  someone whose `member` row is settled in the channel, and nobody is put out until this device read the channel to its
  end, misses no key, and its registry has everyone the channel names (`knows_everyone`). An account without a `member`
  row then was given nothing, and what it could see is ciphertext. That check must never be relaxed. The absence of a
  hello proves nothing by itself, because a guest can delete their own; a hello that is there only adds doubt, since
  another owner device may be about to register them. So an account in no `member` row, and with no sign of being on its
  way to one, is *put out*: a ban with an end (10 minutes) that is lifted at once. If the device stops between the
  two, or Telegram refuses the second, the ban ends by itself; so nobody is left out by a crash, and a new link and a new
  approval let them in. The permanent ban stays for everyone who was registered or removed, and whenever this device
  cannot rule out that they got, or are getting, a key: a hello of theirs, a grant that names them, hellos passed over for
  lack of room, or a channel too long to read in one pass. A hello counts here without checking its tag. Someone another
  invitation is approved for is left in. The clock matters only if lifting fails: Telegram takes an end less than 30
  seconds away as for ever.
- **How it ended** is written in `space.invite_outcomes` just before the final state, so a crash between them ends the
  invitation again. It stays on that device; the others derive what the synced state tells.
- **Looking for an approved account.** Letting someone in who has not introduced themselves takes a list of each channel,
  and they may take the whole week. The device looks on the first five passes, then after 1, 2, 4, 8 and 16 minutes, and
  then every 30 minutes; also every 30 once they are in both channels with the right to post. The pace is kept with the
  invitation's progress (`space.hello.<id>`), so a restart does not start it over. An approval, a new valid hello or
  "sync now" makes it look at once; "sync now" does so for one pass, also when Telegram refuses. Reading the Sync channel for the hello does not wait for it.
- The keys of the link must still be the owner's. The invitation's secret says which version they had (`kv`), so after
  a re-key every owner device revokes it.
- **One person per invitation.** Two owner devices may approve different accounts before they hear of each other. All
  read the same channel and settle on the same person: whoever the first valid grant is for, else the first who
  introduced themselves among those registered with it, else the approval that won in personal sync. The others are
  put out or banned, or removed like any member if they were registered. A member from before the invitation always stays (added
  before it was made, or given new keys by it), and so does a registered member still in the channels when nobody won
  (readmission). Nobody is put out, banned or removed this way until this device's space cursor is at the end of the channel and
  no key is missing: another owner device may have registered them. Until then the invitation is not done closing. A device that put an account out watches until 7 days after the expiry for a `member` row
  another device wrote without knowing, and removes that member if they are not in the channels. One who is there stays:
  a newer invitation normally let them in, and nothing left of the old one can prove otherwise.
- **Which grants count.** Only one signed with the owner key the link names (`kv`), and posted before the keys message
  that retired that key. Both come from the channel's order, so a device that replays old history decides the same, and
  whoever holds a retired owner key decides nothing. The message is the one the space's own sync accepted
  (`owner.retired`): the same keys may have been posted before in one that was refused. *Limit*: a device that started
  from a later snapshot accepted none, and takes the first one it sees with the owner's next keys.
- **An owner device that has not heard of a cancellation** does not undo it. It approves a waiting request only while
  Telegram still takes the link of that invitation (cancelling revokes it), and `promote_member` answers `false` for
  someone who is not in the channel instead of promoting them, because `channels.editAdmin` can add people. The check and
  the promotion are two requests: someone put out exactly between them would be back in the channels, until that device
  hears of the cancellation and puts them out, or if they were registered meanwhile, until the owner removes them.
- **Hellos kept.** The first authentic one of each account, 50 in all, since anyone with the link can claim any account.
  Active members and the approved account take the place of the last stranger. A device that reads an approval after it
  passed over hellos for lack of room reads the channel again, once.
- A rejected account stays rejected for that invitation: asking again is turned down without showing it.
- The name of a new member is the one Telegram gave with the request, not the one in the hello.
- Nobody is invited or admitted while this device lacks a key or knows it missed a keys message. An approved person then
  waits, also past the expiry: their hello may be in the channel already. For the same reason an expired invitation is
  closed only after the channel was read to its end without a valid hello.
- Before posting a grant the device looks for one signed with its keys in the channel, so a lost reply or another owner
  device does not lead to a second one. The grant is sealed to the keys in the registry, whatever later hellos say.
- An invitation whose person was registered with it cannot be cancelled (`space_invite_used`): that is a removal.

<a id="readmission"></a>
**Readmission.** An active member without usable keys (their only device was lost before it got the grant, or the owner
re-keyed first) has one way back in:

1. The owner makes a new invitation and that person opens it. Their account never left the channels, so there is no
   Telegram request: their hello, with new keys, shows up as a pending request, and `InviteView.readmissions` has its
   exact signing key and the safety emojis of that key and the owner's. The guest's device shows the same emojis from the
   moment the link is opened (`SharedSpaces::join_safety_emojis`).
2. The two people compare them and the owner approves that key and says they match. Without either it fails with
   `space_readmission_unconfirmed`; for any other key, with `space_request_changed`. Until then nothing changes.
3. The owner's device posts a keys message with `readmit`: next key version, new epoch, everyone granted again. The lost
   keys sign nothing and read nothing from there on.
4. The grant follows, with `member_key_version` (the hello says 1, the registry has the new version).

The comparison is required because a hello proves only that its author holds the link. Any member with an open link can
write one that names another member, and nothing Bento reads says which account posted it. A first admission keeps it
optional (D7), but once the request has keys the approval is for exactly the ones shown (`InviteView.introduced`).

The approved key stays on the device where it was approved (`space.hello.<id>`), and only that device readmits. An
account approved as someone new that turns out to be a member waits for the same confirmation, until the invitation
expires.

A member who signs a batch with their current keys after the hello has not lost them: the owner's device drops the
request, and an approved readmission it has not posted yet ends the invitation. Their other devices get the keys by
personal sync.

Nobody but the owner can replace a member's keys. Someone removed or who left is not active, so `readmit` is refused for
them, and approving them is `space_former_member`. The keys would allow it; it stays refused because the Telegram ban is
permanent, the tombstone in that person's vault is final, and their devices may still be deleting the space.

**Invitations, invitee.**

- The link and the new member keys are one key store value (`space.join.<id>`); the channels and how far the join got
  are in the personal state key of the same name.
- A join in `waiting_approval` ends with the invitation. One in `joining` does not: the owner may answer a hello after
  the expiry (journey S10). It ends when the grant arrives, when Telegram refuses both channels to the account (three
  times over at least 10 minutes), or 30 days after the expiry.
- The signature of a grant is checked before anything it says: one not signed by the link's owner key, or for someone
  else, is ignored. A signed one that this device cannot open means that another device of this person used the same
  link: the space arrives with personal sync, and if it has not at the expiry the join fails. A signed one that names
  newer owner keys (`space_invite_stale`), or does not match the link, the epoch or the channels
  (`space_grant_invalid`: `owner`, `keyring`, `layout`, `content`), ends the join only once the channel was read to its
  end without a good one.
- An owner who changed keys cannot prove it to the guest. They close the invitation instead: at the end of the channel,
  at most every 10 minutes and before the expiry, the join asks for both links, and if both are closed and a last look
  finds no grant it ends with `space_invite_stale`. The person is still a member and comes back by readmission.
- **A hello outlives its join.** The space may arrive by personal sync while this device's own hello waits (two links
  opened on two devices, or a lost one that comes back and takes an old grant). The join then completes and its hello is
  deleted from the channel, but the organizer may have read it, so its keys stay until the invitation is answered or
  closed, or 30 days after the expiry. A grant for a later `member_key_version` than this device has is installed and
  published to this person's other devices. The device looks when the space's sync reads something new or fails, and
  otherwise every 10 minutes.
- A new link replaces a join that has not posted a hello, or whose invitation expired. In the second case the old join
  shows as `expired` and its keys are kept in the same way.
- A join cannot be cancelled once its hello is being posted (`space_already_member`): the owner may have registered the
  person. Leaving the space undoes that.
- A cancelled join keeps its link until the invitation ends and leaves the channels if the account is let in. The
  request itself stays pending in Telegram; Bento does not withdraw it.
- Someone whose membership ended (left, removed or closed) does not join the same space again: the tombstone in the
  personal vault is final (`space_former_member`).
- `.binv` readers skip edited, oversized (256 KiB), damaged and deleted documents, and read at most 20 pages of 100
  messages per pass.

**The end of a space.**

- Leaving counts what this device has not sent: items whose original is only here, and queued changes. With any, and
  without `discard_pending`, it fails with `space_uploads_pending` and starts nothing. It is counted again on every pass
  until the channels are left. The others take nothing signed after `left_at`, so an original added after that keeps the
  space here until the person leaves again with `discard_pending`.
- Leaving and deleting wait until their op is posted and met in this device's own pull. They stop waiting after 24
  hours, or when the space's sync is stopped by a missing or unreadable key or a missing keys message.
- Access counts as lost after three refusals of both channels, at least 60 seconds apart and spanning at least 10
  minutes. It is only checked while the space's sync fails with `storage_unavailable`; a space with `deleted_at` ends at
  the first refusal, with reason `closed`.
- **Not finding a channel is not a refusal.** An account's chat list can be incomplete, so a channel that cannot be
  located answers `channel_not_listed`. It ends no space and no join; the space keeps its sync error. Only Telegram's own
  answer about that channel counts. To be able to ask after a restart, the access hashes of the space channels are kept
  in the key store (`telegram.space_channels`), and each space's channels are asked about once while all works
  (`space.channels_met`). A stored hash that Telegram answers with `CHANNEL_INVALID` is learned again from the account's
  chats and the request is repeated once. While the space's sync fails, both channels are asked about, as either hash may
  be the stale one. If the channel is not in the list the answer is `channel_not_listed` as well, and the list is not
  walked again for that hash until 30 minutes pass or the process restarts:
  a stale hash never says that a space ended. The exceptions are an end somebody asked for: a space its owner deleted, and, after 24 hours,
  leaving or deleting.
- Ending closes the invitations locally, drops the keys, publishes the tombstone and clears the steps. The content goes
  later with `purge_ended`, after the space's loop stopped: jobs (not running ones, nor `space_unmount`), journal
  events, assets with their files in batches of 200, other blobs, upload sessions, index journals, the remaining tables,
  the space's own directories of local blobs, and `space_sync_state` last, so a purge cut short finds its work again.
  `dismiss` refuses (`space_sync_pending`, `cleanup`) until nothing is left.
- **Device removed from the personal vault**: the device that removes it notes a re-key in every mounted space, only
  once the vault's own keys rotated, because the new space keys are published under them (`DeviceRemovedPort`). The
  removed device deletes the keys of every space, invitation and join it knows (`forget_all`), also with the vault
  closed. `forget_all` deletes all it can even if a listing or a deletion fails, and `space.forget_pending`, written
  before it waits for the operations under way, makes
  `reconcile` come back for the rest, unless the device was paired again. While `device_removed` is set nothing creates,
  joins or carries on with a space, so no key is written between the space keys going and the vault's. A re-key that could not be noted travels in its
  job.

**Local blobs.** The same bytes in two spaces are two assets, each with its own upload and Telegram original, so their
local blobs are separate too. A personal one keeps its id `local_<kind>_<sha256>` and its file
`blobs/<kind>/<aa>/<bb>/<sha256>`; one of a shared space is `local_<kind>_<space_id>_<sha256>` in
`blobs/<kind>/<space_id>/<aa>/<bb>/<sha256>`. The file is not shared either: the upload of one space deletes or
adopts its file when it ends, which must not race with another space that is storing the same bytes. Rows of a shared space with the
old id can only come from development data: they are read as before, and what another space uses of them becomes that
space's when the space is purged.

**Worker.** `SpaceSupervisor` (`bento_worker::spaces`) runs `reconcile`, starts and stops one sync loop per mounted
space, then runs `purge_ended`, always after the loops of ended spaces stopped. It runs one second after start, every 60
seconds, and every 3 seconds (doubling to 60) while something is under way; a change in the personal entities or a
device removal wakes it. A failure or panic in one loop restarts that loop alone. The jobs `space_rekey` and
`space_unmount` are wake-ups that survive a restart: the work is written down elsewhere, except for the re-key above.

**Recovery (S35-R1 to S35-R9).** The [design](../design/shared-spaces.md#stage-35a-lifecycle-in-the-engine) states each
requirement.

- **R1, a keys message is gone.** A keys message above the next epoch signed by a member, or an accepted header whose
  snapshot was sealed at a later epoch, is noted (`space.epoch_gap`, at most 32, the owner's first). At the end of the
  channel the device starts again from the owner's snapshot, if there is a later one it can open, and queues again its
  own batches the others passed over. Without one, what the owner signed stops the space (`space_keys_missing`); what
  only a member signed proves nothing and the pull goes on. While the owner's proof stands, this device posts nothing to
  the space. Owner devices make a snapshot soon after every new epoch, so there is one to start from. *Limits*: an owner
  device stuck behind a deleted message needs the snapshot of another owner device; members cannot tell that a re-key
  of the owner was deleted until a later message or header shows it.
- **R2, a key the owner lacks.** Whoever holds the key of an epoch missing from the owner's grant posts it once, sealed
  to each active member:

  ```json
  {"bento": "space-key-share", "v": 1, "space_id": "spc_…", "epoch": 3, "sender": 7,
   "shares": {"<user_id>": {"key_version": 1, "sealed": "<b64url, aad = \"bento/v1/space-key-share|<space_id>|<epoch>\">"}}}
  ```

  It is a `.binv` document without a signature: its key is only taken when it matches the commitment of the signed keys
  message. Whoever moved past the epoch remembers it (`space.lost_epochs`), and with the key goes back to that message
  and applies what it had to pass over. A share sealed to a later version of one's member keys is passed over, and read
  again once that version grew: its version may be made up. *Limits*: it needs a holder who comes online, and a
  holder posts nothing once a share gives them the key, so one that leaves other people out can go uncorrected.
- **R3, chained bad epochs.** "Reparar acceso" with a key missing removes whoever posted that epoch (never this person)
  from Telegram first, then repairs until this device holds the key of the channel's epoch, then posts the removals.
  Admissions stay blocked meanwhile and the new epoch gets a snapshot. `SpaceOverview::repair` tells the owner
  beforehand whom that would be, with the same rule.
- **R4, waiting for a key.** The loop reports `space_keys_missing` and `space_keys_unreadable` as paused, with the
  error, and polls every 5 seconds without growing its backoff.
- **R5, released versions.** See [below](#personal-snapshots-and-released-versions).
- **R6, the owner's next commitment.** While looking for a missing key, the commitment of the owner's next epoch is kept
  for the rest of the scan and tested against every later grant and the keyring held.
- **R7, a removal that loses its epoch** stays a step and is posted again at the next one. `SpaceOverview` lists it in
  `pending_removals` until it is accepted.
- **R8, a deleted message** has its own code, `sync_message_missing`. A pull skips it; an outage still stops the pull.
  Only an explicit `messageEmpty` with the requested id counts as deleted. An id absent from the answer, an answer of
  another shape or a message without a document is `storage_unavailable`, and the cursor stays.
  This also holds for the personal space and does not depend on the flag.
- **R9, authorship below the floor.** A batch of someone else that lands below the floor is opened once. If an active
  member signed it, the folders, assets and albums it creates are reserved for them (`space.reserved_creators`, at most
  10,000, of them at most 2,000 of one person; removing somebody frees theirs) and ops of anyone else on those items are refused and counted in `skipped_ops`, until the author sends them
  again. *Limits*: no reservation when the author's keys changed before the batch was read, or on a device that
  bootstrapped past it.
- **Own batches.** A batch below the floor that this device posted is signed and sent again, so it has to be sure it is
  its own. It keeps the digest of each document it posts (`space.own_digests`) and takes a message for its own only when
  the document is that one or, for messages from before the digests, when this person's keys signed it. Anything else in
  its place is skipped with reason `signature`.

#### Personal snapshots and released versions

The snapshot parser is the same in every release of the Rust engine from v0.2.1 to v0.5.0: the first 212 lines of
`sync/snapshot.rs` are identical in all their tags (SHA-256 starts with `ec925eca67dd`), and none of them knows `space`,
`space_membership` or `space_invite`. Reading them shows that an unknown entity in `states` or `purged` rejects the
whole snapshot, after which the device replays the channel from its first message; that unknown top-level keys are
ignored; and that an unknown entity rejects the whole batch it comes in. v0.1.0 and v0.1.1 are the former Python backend
and were not examined.

- Snapshots therefore carry these entities in a top-level `"secret_states"` list, with the items of `states`, omitted
  when there are none. An item that cannot be read is dropped alone. Inside `states` they are still accepted.
- A snapshot made by an older release lacks them, so whoever bootstraps from it would never learn of this person's
  spaces. The entities are published again when a device appears in the personal vault or another device's snapshot is
  newer than the last one seen (`space.entity.devices`, `space.entity.snapshot_at`).

## Invitations

One protocol for in-person and remote invitations. The link is the only thing the two people exchange.

### Link

```txt
bento://invite?v=1&d=<base64url>            (QR and in-app)
https://<site>/invite#v=1&d=<base64url>     (fragment never reaches a server; the page offers "Abrir Bento")
```

A pasted web link is also read as `/invite/#…` (the site redirects there), `/en/invite#…` and `/en/invite/#…`.

`d` is canonical JSON:

```json
{"i": "inv_…", "s": "spc_…", "k": "<32 random bytes, b64url>", "ls": "<sync invite hash>", "lf": "<files invite hash>",
 "o": {"u": 1, "kv": 1, "p": "<owner sign_pub>", "n": "Ana"}, "n": "Familia", "c": "green", "x": 1767225600}
```

- `ls` and `lf` come from `messages.ExportChatInviteRequest(request_needed=True, expire_date=x, title="bento:<invite_id>")` on each channel. The MTProto adapter cuts the title to the 32 characters Telegram takes; nothing reads it back.
- `k` authenticates the invitee's keys to the owner; `o.p` authenticates the owner's grant to the invitee. Neither decrypts anything by itself: whoever reads the link in transit learns no key and cannot read the space.
- An invite admits **one** account. It ends when a member is admitted, when the owner cancels it or changes keys, or at `x`; the owner's device then revokes both Telegram links.

### Flow

1. **Invitee** opens the link ("Unirme"). The device checks `x`, the limits and that it is not a member, calls `messages.CheckChatInviteRequest` on both hashes (must be broadcast channels that ask for approval), generates member keys at version 1, and calls `messages.ImportChatInviteRequest` on both (`INVITE_REQUEST_SENT`). State `waiting_approval`.
2. **Owner** devices learn of the request (`messages.GetChatInviteImportersRequest(requested=True)` on each pass of the reconciler while invites are open; `UpdatePendingJoinRequests` is not listened to yet) and show who is asking, from Telegram: name, username, photo, and whether the account is one of the owner's contacts. "Admitir" runs `messages.HideChatJoinRequestRequest(approved=True)` and `channels.EditAdminRequest(post_messages)` on both channels and records `approved_user_id`. "Rechazar" dismisses the request.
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

   `grant_json` = `{"keyring": {...}, "layout": {...}, "created_at": "…", "name": "…", "color": "…", "owner": {"user_id", "key_version", "keys": {...}}, "member_key_version": 2 | null}` (`member_key_version`: the version the guest's keys have in the registry, when it is not the hello's; `owner` as in `space_membership`; its current key must be the `o.p` of the link). The invite becomes `completed`, its Telegram links are revoked and other pending requests on it are dismissed.
5. **Invitee** device verifies `sig` with `o.p` (after a re-key of the owner no such grant can come, and the join ends with `space_invite_stale` once the links are closed), opens the grant, checks that `layout` holds the channels it joined, stores the keys, publishes its personal `space_membership`, mutes and archives the channels, and bootstraps. It deletes its own hello (best effort).

Steps 3–5 need no interaction. When both people are in the app they take seconds; otherwise each step runs the next time that side's device syncs. Sync loops skip `.binv` documents; the spaces service reads them with its own cursor. Edited invite messages are ignored.

### What the invitation protects

- Someone who only sees the link cannot join without the owner admitting their Telegram account, and learns no key.
- An account admitted by mistake that does not hold `k` gets no grant. An approved account that has posted no valid hello when the invite expires or is cancelled is removed from both channels by the owner's device.
- An active attacker who both reads the link **and** can alter Sync messages (Telegram itself, when the link was sent through Telegram) could swap the invitee's keys in step 3. The **safety emojis** detect it: ten emojis from the pairing list, taken from `HKDF-SHA256(SHA-256(space_id | min(sign_pub_a, sign_pub_b) | max(...)), info = "bento/v1/space-safety")` (60 bits), the same on both people's screens for a pair of members. Comparing them is optional, except to give a member [new keys](#readmission), and marks the member as verified on that device; a member whose keys change loses the mark. A link shown as a QR and scanned in person never leaves the room.

## Leaving, removal, deletion

- **Remove a member** (owner): demote and remove the account from both channels (`channels.EditAdminRequest` with no rights, then `channels.EditBannedRequest(view_messages=True)`), publish `member.removed_at`, rotate with `removed_user_ids`. Unlike a removed device of one's own account, a removed member loses access to the ciphertext too; what their devices already downloaded stays with them.
- **Being removed**: a device that applies an owner keys message listing its user, or that Telegram refuses in both channels in three consecutive checks spanning at least 10 minutes, unmounts the space with reason `removed` (or `closed` when it applied `space.deleted_at`) and publishes the tombstone.
- **Leave** (member): refuse while something is unsent unless told to discard it, publish `member.left_at`, wait for it to be posted (at most a day), `channels.LeaveChannelRequest` on both, publish the tombstone with reason `left`. What the person added stays in the space.
- **Delete** (owner): publish `space.deleted_at`, wait for it to be posted (at most a day), `channels.DeleteChannelRequest` on both, publish the tombstone with reason `closed`. The owner cannot leave without deleting.
- **Unmounting** removes the space's keys from the key store, its catalog rows, sync state, cache and search entries from the device. The `space_joins` rows stay too. The `spaces` row stays in state `left`, `removed` or `closed` until the person dismisses the notice.
- **Device removed from the personal vault**: it drops the personal keyring and every space key (`forget_keys_after_removal`); the removing device re-keys each shared space (table above).

## Sync engine

- `SpaceContext` replaces `VaultContext`: `{space_id, kind, layout, keyring, device, account, member}` where `member` (the signer and the registry reader) is null for the personal space.
- One sync loop per mounted space in the worker, sharing the Telegram client and the per-channel budgets. The personal loop runs first after start, because it can mount, re-key or unmount the others.
- Every piece of sync state is keyed by space: the outbox, field clocks, purge list, applied batches, and the state keys (cursor, epoch floor, HLC stays per device). Change capture routes each changed row to its space's outbox through the row's `space_id` (or its parent's).
- `space_id` is a local routing column. It is never a synced field: an op belongs to the log it arrives in.
- Cross-space references are invalid: a folder's parent, an asset's folder and an album's items are in the same space. An op that points elsewhere is applied with the existing "missing reference" rule (treated as root or ignored until it resolves in that space).
- Deterministic photo folder ids (`bento_domain::photo_layout`) include the space id for shared spaces, so the same month in two spaces is two folders.
- Peer indexing (`index_peer_assets`) and the Telegram-origin rule apply per asset exactly as today; other members' assets are peer assets.

## Likes and comments

Design and open steps: [`design/space-reactions-comments.md`](../design/space-reactions-comments.md).

- They travel in `<uuid>.bsoc` documents of the space's Sync channel, sealed with `SealPurpose::Social` (5) and signed
  as `BSGN` like a batch, with the payload `{"bento": "space-social", "v": 1, "space_id", "device_id", "ops": [...]}`
  (at most 200 ops, 64 KiB). Never inside a `.bsync` batch: releases up to 0.8.1 drop a whole batch with an unknown
  entity, while they do not list a `.bsoc` document at all.
- Ops: `like` (`asset_id`, `on`), `comment` (`comment_id` `cmt_` + 22 base64url characters, `asset_id`, `text` of 1 to
  2,000 characters), `comment_edit`, `comment_delete`, each with an `hlc`. An op that does not read is dropped alone.
- The signer must be an active member at their current key version, as for a batch. A like is keyed by item and signer,
  so only that person writes it; the later clock wins. The first `comment` with an id names its author; only the author
  edits (later clock wins); the author or the owner deletes, and a delete wins over any edit. Refused ops count in
  `skipped_ops`.
- Comments are ordered by the message that brought them. Rows live in `space_likes` and `space_comments` (migration
  0022), go with their asset when it is purged and with the space when it ends.
- The pull applies them in channel order and keeps `space.social_cursor`. Without one, it first reads every `.bsoc`
  document from the first message up to its cursor. Own ops wait in `space_social_outbox`, are applied here at once,
  and are posted at the start of every flush; one that lands below the epoch floor is posted again. Every device posts
  one document per space (empty if it has nothing yet); receivers keep its signer in `space.social_readers`.
- Documents read out of order (a catch-up) may be signed with a member key that a keys message replaced since, when
  sealed below that message's epoch (`space.retired_member_keys`), or by someone removed since, when sealed below the
  epoch that removed them. At most 300 comments and 2,000 likes per person, space and UTC day are applied.
- The owner's snapshot carries a top-level `"social"` (`likes`, `comments`, `readers`) when its device read every
  `.bsoc` through the snapshot's cursor; releases that do not know the key ignore it. A device without a social cursor
  takes it from the header's snapshot and reads the documents after it.

## Moving between spaces

Copy and move are local operations of the device that asks for them (`bento_application::spaces::transfer`, contract
[§ 7](../api/shared-spaces-contract.md#7-copy-and-move-between-spaces)). Each file goes through `pending → copying →
stored → done`, and every step is written down before and after it happens:

- The id of the copy is chosen when the transfer is accepted, and the target is asked for the bytes before anything is
  stored. A repeated attempt completes the same copy.
- `stored` is only for moves: the copy exists here and waits until its original is confirmed in the target's channel.
  Then the source is trashed, never before. For a copy this person did not add, that also takes having read it: its job
  downloads it from the channel into `cache/transfers` and compares size and sha256 with the source. The item then says
  `copy_verified` (so does one whose bytes this device stored). A copy whose file had not arrived goes back to `copying`
  when it does, and its job reads it. This device never adds a file to an item of another member. The
  worker looks again after every upload and every 30 s.
- `settle` queues again the items whose job was lost, finishes undos that were cut in half, closes transfers and forgets
  the ones that ended more than 7 days ago.
- A process may stop between trashing the source and writing `done`. The item says `trashing_original` from before, so
  the next pass finishes it, and an undo or a copy that is gone by then brings the source back.
- An undo restores first and trashes the copy after, and only if the original is live again (out of the trash, and out of
  any folder that is in it), so at every moment at least one of the two is live.
- **An undo stops the uploads that wait.** While its transfer has `undone_at` and no `finished_at`, a copy it created is
  held: the upload job defers instead of sending, the backfill does not queue it and no thumbnail pack takes it. The undo
  ends each hold by trashing the copy (a trashed asset is not uploaded either) or by keeping it (`created` goes off, and
  the backfill queues it). `created` is off for bytes the target already had, so those are never held. An upload that
  passed that check before the undo was written ends normally: its blob is recorded, and purging the item deletes it.
- Each transfer gets its turn when the worker looks at what waits, so one that cannot go on does not hold back later ones.
- A copy is postponed, not failed, while the staged originals fill the backup budget or the cloud is out of reach.

The transfer rows are of this device: another device of the same person sees the items, not the transfer. Bytes are
encrypted again under the target space's keys and uploaded again. An "instant copy" that reuses the uploaded ciphertext is a later, optional stage ([design](../design/shared-spaces.md#stage-41-instant-copy-optional)).

## Fake Telegram cloud

The simulator gains what shared spaces need, and only that: several accounts (each authorization belongs to one), per-account dialogs, mute/archive/folder state and Saved Messages; per-chat members with a role and admin rights; a sender on every message; permission checks on post, edit, delete and pin; invite links with `request_needed`, expiry and revocation; join requests (list, approve, dismiss); promote, demote, remove, leave and delete channel. Two Bento instances signed in to different fake accounts behave like two people.

## Module ownership (backend)

Rust modules of the engine crates (`apps/engine/crates/bento-*/src`):

- `bento_domain::spaces` (ids, limits, roles, states), `bento_domain::space_invites` (invite link codec, the `.binv`
  documents, invitation and join rows, error codes), `bento_domain::space_rules` (registry, authorization table,
  keys-message and header validity as pure functions), `bento_domain::space_membership` (the personal entities and their
  merge), `bento_domain::space_crypto` (signed payload framing, signed messages, safety emoji input),
  `bento_domain::sync_state` (state keys); crypto primitives stay in `bento_domain::security` /
  `bento_adapters::security`.
- `bento_ports::spaces` (sessions, registry, the `spaces` table, invitations, cleanup, `SpaceTransportPort`).
- `bento_application::spaces`: `mod` (`SpaceSessions`), `keys` (`SpaceWriter`: member and space ops, keys messages),
  `membership` (the personal entities), `space_vault` (a space as a vault session, for its engine), `lifecycle`
  (`create`, `members`, `invites`, `joins`, `ended`, `reconcile`, `steps`). Stage 36b: `transfer`
  (copy and move) and `lifecycle::news` (what others did).
- `bento_application::sync`: `shared` (signatures, keys messages, snapshots, missing epochs), `key_shares` (S35-R2).
- `bento_adapters::spaces` (`repository`, `invites`, `cleanup`, `news`), `bento_adapters::telegram_mtproto::{spaces,
  space_channels}`, `bento_adapters::fake_telegram::spaces` over its accounts and membership.
- `bento_infrastructure::spaces` (the one composition and the device removal hook), `bento_worker::spaces` (supervisor
  and jobs).
- Stage 35b: `bento_http::routes_spaces` (routes and DTOs only), `bento_application::spaces::directory` (the personal
  space and the shared ones as one list) and `lifecycle::notices` (Activity). The purge rule is
  `bento_domain::trash::SharedTrashRow`, applied by `bento_application::trash`.
- Stage 36a: `bento_application::spaces::access` (which spaces a request reads and may change),
  `bento_adapters::repositories::space_filter` (the SQL condition of every listing), `bento_adapters::spaces::attribution`
  (who added what).
- Stage 39: `bento_cli::commands::{space_scope, spaces, space_transfers}` (`--space`, `bento spaces …`, copy and move).

Stage 35b notes:

- The verification mark is the exact signing key that was compared, kept only on this device. Another key makes
  `key_changed` true; nothing but `verify` writes the mark.
- A backup counts a file as already saved only when it is in the space it goes to. Each file keeps the destination it was
  found with (`backup_files.space_id`).
- Every request that changes a space runs on a task of its own and then wakes the worker's supervisor, also when it
  failed, so what was written down before the failure is taken up at once.
- The organizer's device learns about a join request in a supervisor pass: at most a minute later while nothing else is
  going on.
