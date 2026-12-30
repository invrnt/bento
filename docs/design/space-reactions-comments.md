# Likes and comments in shared spaces

Status (2026-12-30): steps 1, 1b and 2 of the [program](#program) (engine protocol and routes) are built, and step 3
has the viewer on web, desktop and Android. `Me gusta` is a thumbs up, because the heart is already Favoritos (this
replaces the heart of D-S1 until the maintainer says otherwise). Decision D-S2 was taken as recommended (author and
organizer delete). It extends the shared spaces protocol
([architecture](../architecture/shared-spaces.md), [contract](../api/shared-spaces-contract.md),
[design](shared-spaces.md)); everything not restated here stays as it is.

## Goal

People in a shared space ("Familia") can like an item and talk about it, so a photo somebody added gets an answer and the
group has a reason to come back. It must keep every promise shared spaces already make: end-to-end encrypted, no server
of ours, signed by its author, and harmless for devices that run an older Bento.

Out of scope in v1: the personal space (a like there is a favorite), comments on albums or folders, replies to a
comment, mentions, more reactions than one heart, search inside comments, and read receipts.

## The design in eight lines

1. Likes and comments travel in a **new kind of document in the space's Sync channel**, `<uuid>.bsoc`, never inside a
   `.bsync` batch. Released versions do not know the suffix, so they never see these documents at all.
2. A `.bsoc` document is sealed and signed exactly like a batch (`BSGN`), with its own seal purpose, and holds a list of
   social ops.
3. Every op belongs to **one person**: a like is keyed by item and person, a comment by its own id. Only its author can
   change it, so two people never write the same row and there is nothing to merge between them.
4. A comment can be **deleted** by its author or by the organizer (recommended; see [decisions](#decisions-for-the-maintainer)).
   Edits are the author's only. A delete is final and wins over any edit.
5. The order of comments is the **order of the messages in the channel**, which Telegram sets and nobody can forge,
   not a date the author writes.
6. A device reads `.bsoc` documents with **its own cursor**. A device that learns the format later (an update) starts
   that cursor at the first message, so it catches up with everything said while it ran an older version.
7. The owner's snapshot carries the social state in a **new top-level key** that older versions ignore, so a new device
   does not have to read the whole history.
8. Everything is behind `social_enabled` (off until the gate passes) and changes no existing message, table or rule.

## What devices with an older Bento see

The question that decides the shape. Reading the code of every release that has shared spaces (0.6.0 to 0.8.1):

| Option | What a released version does with it | Verdict |
|---|---|---|
| A new entity (`comment`) inside a `.bsync` batch | An unknown entity **invalidates the whole batch**; the cursor passes over it (`engine_tests.rs`, case `unknown_entity`). If a photo upload or a rename shared that batch, the older device loses it for good | Rejected |
| A new field on `asset` (`likes`, `comments`) | Unknown fields are dropped without a clock and never read again after an update ([What a value may say](../architecture/shared-spaces.md#what-a-value-may-say)); concurrent likes would also overwrite each other | Rejected |
| A new document suffix in the Sync channel (`.bsoc`) | `SyncMessageKind::from_filename` returns `None`: the message is not listed, not counted as skipped, and nothing else changes. Same in 0.6.0 | **Chosen** |
| A third channel per space | Needs the organizer to create it and every member to be admitted again; old devices would not know about it, which is fine, but the setup is a migration of every existing space | Kept for later, if volume ever needs it |

So with an older version a person sees **nothing**: no hearts, no comments, no notice. Their photos still receive likes
and comments from the others, and they see them once they update.

To make that visible to the others, every device that reads `.bsoc` posts one such document to each space, empty if
it has nothing to say yet, and the others keep its author as a reader. Under the comments the app then says, for whoever
is not a reader yet: "Carlos todavía no ve los
comentarios: necesita actualizar Bento".

## Message format

A `.bsoc` document in the Sync channel of the space, sealed with the current epoch's sync key and signed by the author:

```txt
seal(purpose = 5 "social", epoch, "BSGN" | 1 | user_id | key_version | signature | zlib(JSON))
```

```json
{"bento": "space-social", "v": 1, "space_id": "spc_…", "device_id": "dev_…",
 "ops": [
   {"op": "like", "asset_id": "ast_…", "on": true, "hlc": "…"},
   {"op": "comment", "comment_id": "cmt_…", "asset_id": "ast_…", "text": "¡Qué linda!", "hlc": "…"},
   {"op": "comment_edit", "comment_id": "cmt_…", "text": "¡Qué linda foto!", "hlc": "…"},
   {"op": "comment_delete", "comment_id": "cmt_…", "hlc": "…"}
 ]}
```

- `SealPurpose::Social = 5` keeps a social document from ever being read as a batch or a snapshot, and the other way
  round, even if someone posts the same bytes under another name.
- At most 200 ops and 64 KiB per document. Text: 1 to 2,000 characters after trimming, no control characters except line
  breaks. An op that fails these checks is dropped alone, as in a batch.
- `comment_id` is `cmt_` + 22 base64url characters of 16 random bytes, chosen by the author's device.
- The author is the signer, never a field: `user_id` comes from `BSGN`, like `added_by_user_id` today.

## Who may write what

Checked on every receiver, against the member registry as it stands when the document is read:

1. The envelope and signature checks of a batch: epoch at or above the floor, an active member at their current
   `key_version`, a signature that verifies. Otherwise the whole document is skipped and counted.
2. Each op on its own:

| Op | Accepted from |
|---|---|
| `like` | any active member, for their own like (the row is keyed by `(asset_id, signer)`) |
| `comment` | any active member; a second `comment` with an id that exists already is dropped |
| `comment_edit` | the comment's author only |
| `comment_delete` | the comment's author or the organizer (recommended); see D-S2 for the alternative |

- A removed member's likes and comments **stay**, like the photos they added, and show their name with "(ya no está en
  Familia)". The organizer can delete their comments.
- Likes and comments on an item of somebody else are allowed: that is the point. They never change the item.

## Simultaneous changes

Because each row has a single writer (a person, through any of their devices), the only conflicts are between devices
of the same person, and between an author and the organizer on one comment:

- **Like and unlike** on two devices of the same person: the higher hybrid clock (`hlc`) wins, as for every synced field.
  The count is the number of `(asset, person)` rows that say `on`.
- **Two edits** of one comment on two devices of its author: the higher clock wins.
- **Edit and delete** at the same time: the delete wins whatever the clocks say. A deleted comment keeps only its id, its
  author and the fact that it was deleted ("Comentario eliminado" when the organizer did it, nothing when the author did).
- **A comment that arrives before its item** (the batch with the photo is later in the channel, or the device has not
  applied it yet): kept, shown when the item appears, like a file whose folder has not arrived.
- **The item goes to the trash**: its likes and comments are hidden with it and come back on restore. When the item is
  purged, each device deletes them locally; no op is needed.
- **Order of comments**: by the channel's message id, then by position in the document. A date the author writes is only
  shown ("hace 5 min"), never used to sort, and a date in the future is shown as the message's date.
- **Offline**: the device queues social ops in an outbox of their own and posts them when it can, under the epoch of that
  moment. A document that lands below the floor after a re-key is queued again, as own batches are today.

## Catching up: cursor, snapshot and updates

- The pull loop keeps reading only `.bsync`, `.bkeys` and the header. Social documents are read by a social reader with
  its own cursor (`social_cursor`), the way invitation documents are read by the spaces services today.
- A device with no `social_cursor` (first run after the update, or a new device without a usable snapshot) starts at the
  first message of the channel. A space has years of messages at most in the low thousands; the walk lists documents
  without downloading the others.
- **Snapshots**: the owner's snapshot gains a top-level `"social"` list with every like that is `on`, every live comment
  and every delete tombstone, each with its author, `key_version` and message id. Released versions ignore unknown
  top-level keys of a snapshot ([Personal snapshots](../architecture/shared-spaces.md#personal-snapshots-and-released-versions)),
  so they keep working. A device that bootstraps from such a snapshot sets `social_cursor` to its
  `covers_through_message_id`. If the snapshot was made by an older owner device and lacks the key, the reader walks from
  the first message.
- **Old signatures**: a member row holds only the current public keys. Documents signed with an earlier `key_version`
  are checked against the key history this device recorded from keys messages (a new local table, `space_member_keys`).
  A device that bootstrapped past those keys cannot check them and skips them, unless the owner's snapshot already
  carries their content. After a re-key, the author's own device posts again what is still live of theirs and was
  signed with the old key, so such gaps close by themselves.

## Notifications and Novedades

- A like or comment on an item **you added**: "Carlos comentó tu foto en Familia" / "A Carlos le gustó tu foto". Likes
  are grouped: at most one notification per item per hour ("A Carlos y 2 más les gustó tu foto").
- A comment on an item where **you commented** before: "Carlos también comentó una foto de Familia".
- Under the same switch as today (`Avisarme de novedades`, per space), with a second switch for comments. Nothing is
  sent for your own likes or comments, and nothing for what was said before the device caught up.
- Novedades adds a line "3 comentarios nuevos · hoy" that opens the first one.

## Screens (summary; copy and layout go in `product/shared-spaces.md` when built)

- **Viewer** (web, desktop, Android): a thumbs up and a speech bubble under the photo, with counts. It fills when you
  like it; the comments panel says who did. The bubble opens the comments next to the photo on wide screens and as a
  sheet on the phone, with the field to write at the bottom.
- **Grid**: a small thumbs up with the count on items with likes, only in shared spaces, and only when the setting
  `Mostrar me gusta en la cuadrícula` is on (off by default, to keep the grid calm).
- **Who can delete**: the menu of a comment shows "Editar" and "Eliminar" to its author, "Eliminar" to the organizer.

## Privacy and what Telegram learns

- Telegram can tell a `.bsoc` document from a batch by its name, so it learns **when** members react and roughly how
  much, never what or on which item. It already knew who posts and when.
- A deleted comment's text stays inside the old encrypted document in the channel: every device drops it when it meets
  the delete, but a member who kept the keys and the document could still read it. The author's device also asks
  Telegram to delete its own document when every op in it is deleted or superseded (members may delete their own
  messages, assumption T2, unverified). The copy says "Eliminado para todos en Bento", not "borrado para siempre".
- A member can flood a space with comments, as they can with files. Limit per person: 300 comments and 2,000 likes per
  day per space, counted by each receiver; the rest is dropped and counted.

## Decisions for the maintainer

| # | Decision | Recommended | Alternative |
|---|---|---|---|
| D-S1 | Reactions | One heart ("Me gusta") | A small set of emojis (the format allows it later: `on` becomes a value from an open list) |
| D-S2 | Who can delete a comment | Its author and the organizer | Also whoever added the photo (more control for them, but two people who can delete one comment) |
| D-S3 | Comments of someone who left or was removed | Stay, with their name | Hidden for everyone (would need the organizer's device to post deletes on their behalf) |
| D-S4 | Likes on the grid | Off by default, a setting turns them on | Always shown |
| D-S5 | Release | Behind `social_enabled` until the gate below passes, then on with the next minor version | Ship with the flag on from the start |

## Program

Each step keeps `main` green and releasable.

1. **Engine, protocol. Built.** `SyncMessageKind::Social` (`.bsoc`), `SealPurpose::Social`
   (`bento_domain::space_social`: op types, their checks and the rules), migration `0023_space_social` with
   `space_likes`, `space_comments` and `space_social_outbox`, the SQLite store
   (`bento_adapters::repositories::space_social`), and the pull, catch-up and posting in
   `bento_application::sync::social`. Tests: the rules and every conflict order in `space_social_tests.rs`, and three
   people on the fake cloud in `bento-infrastructure/tests/spaces_social.rs` (channel order, organizer delete, delete
   against edit, catch-up from the first message, a forged edit refused everywhere).
1b. **Engine, what step 1 left out. Built.**
   - The owner's snapshot carries `"social"` (`likes`, `comments`, `readers`) once that device read every `.bsoc`
     through the snapshot's cursor. A device without a social cursor takes it from the header's snapshot first and reads
     the documents only after it; without one, from the first message.
   - Retired member keys (`space.retired_member_keys`, recorded when a keys message re-keys or readmits someone) check
     documents sealed below the epoch that replaced them; a removed or departed member's documents count when sealed
     below the epoch that removed them (D-S3).
   - Daily limits per person and space (300 comments, 2,000 likes, by the message's UTC day), counted by every receiver.
   - Instead of a member field, every device posts one `.bsoc` document per space (empty if it has nothing to say), and
     receivers keep its signer in `space.social_readers` (also carried by the snapshot). Whoever is missing from it
     may run a version without likes and comments. This needs no change to the `member` entity.
2. **API** (built): `GET …/assets/{asset_id}/social`, `PUT …/assets/{asset_id}/like`, `POST …/assets/{asset_id}/comments`,
   `PATCH/DELETE /spaces/{id}/comments/{comment_id}` ([contract](../api/shared-spaces-contract.md#7b-likes-and-comments)),
   OpenAPI with its Android and web copies, and the daily limits checked on the sending device too (`429
   space_social_limit`). Still open, with the clients: counts in item listings and a `social` event topic.
3. **Clients**: viewer and sheet on web/desktop and Android (built: `features/spaces/social` on the web,
   `ViewerSocial.kt` on Android); still open: grid badge, notifications, Novedades line.
4. **Gate**: the multi-process e2e on the fake cloud with three people (one of them on a build without social support),
   then a pass on real Telegram together with the one shared spaces still owe (Stage 40).
