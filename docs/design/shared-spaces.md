# Shared Spaces

Status (2026-12-25): Stages 32–39 are merged, on the engine, the web, the desktop, Android and the CLI; the security review is done, and `spaces_enabled` is `true` by default. **Still unverified on real Telegram:** the [pass on real Telegram](../../scripts/spaces-real-telegram/README.md) of Stage 40 has not been run, and neither was the Stage 31 spike, so its assumptions (T1–T9) rest on the documentation and the fake cloud. The flag was turned on before that pass; `BENTO_SPACES_ENABLED=false` turns it off again. Design document and program plan for shared spaces, the "family cloud" that was deferred in [`product/telegram-first-experience.md`](../product/telegram-first-experience.md).

Binding docs: [`architecture/shared-spaces.md`](../architecture/shared-spaces.md) (Telegram layout, keys, signatures, membership, invitations), [`api/shared-spaces-contract.md`](../api/shared-spaces-contract.md) (storage, HTTP, ports, CLI, error codes), [`product/shared-spaces.md`](../product/shared-spaces.md) (screens and copy).

## Goal

Several people, each with their own Telegram account and their own private Bento, share one library that all of them see and add to from any device, end-to-end encrypted, with no server of ours holding anything. It must be as easy as sending a link and tapping "Admitir".

## The design in ten lines

1. A device mounts its **personal space** plus up to four **shared spaces**. Each space has its own Telegram channels, keys, sync log and trash; the catalog tables gain a local `space_id`.
2. A shared space is two private broadcast channels owned by the **organizer**. Members are channel admins that can only post.
3. Trust is per **person**: one signing key and one encryption key per member and space, shared by that person's devices.
4. A person's memberships and keys live, encrypted, **in their personal vault**. New devices and the recovery kit bring the shared spaces along. There is no second kit.
5. Every change in a shared space is **signed** by its author inside the encryption. Devices enforce who may do what: only the organizer manages people; only the organizer or whoever added an item can delete it for good; everyone can add, organize, trash and restore.
6. **Invitations** are a link or QR. Telegram asks the organizer to admit the account; the keys then travel sealed to the new member over the space's own channel. Neither the link nor Telegram ever carries a usable key.
7. **Removing** a member removes the account from the channels (they can no longer download anything) and rotates the keys.
8. Only the organizer's devices write snapshots, so a new device never has to trust another member's summary of the library.
9. Copy and move between spaces re-encrypt and upload again in v1.
10. Everything was built behind `spaces_enabled`, so `main` stayed releasable. It is on by default now, and stays as an off switch.

## Decisions for the maintainer

These are product choices the contracts already assume. Each has the recommended answer; changing one before Stage 34 is cheap, after Stage 36 it is not.

| # | Decision | Recommended (assumed in the contracts) | Alternative |
|---|---|---|---|
| D1 | What the feature is called and how many | "Espacios compartidos", first one suggested as "Familia"; up to 4 per person, 10 people each | A single fixed "Familia" space |
| D2 | Roles | Organizador and Miembro only; no transfer of the organizer role in v1 | Co-organizers (Telegram does not let a second admin remove people the creator promoted, so this needs its own design) |
| D3 | History for newcomers | A new member sees everything already in the space | Only what is added after joining (needs keys per period and hides old photos, which defeats a family library) |
| D4 | Deleting for good | Anyone trashes and restores; only whoever added an item, or the organizer, deletes it forever; 30-day trash | Any member can delete forever |
| D5 | Favorites in a shared space | Shared by the group ("Favoritos de Familia") | Private per person (a new personal entity; a later addition that does not break the contract) |
| D6 | Moving between spaces | Uploads again in v1; instant copy is the optional Stage 41 | Block the release on instant copy |
| D7 | Invitations | One link/QR, valid 7 days, one person, organizer admits the Telegram account; emoji verification optional for someone new, required to give a member new keys (readmission; decided in the review of Stage 35a) | Mandatory emoji comparison before access (safer against an active Telegram, much worse for relatives who are not together) |
| D8 | Release | Behind a flag until Stage 40 passes; first shown in the first release after Stage 40 (`main` is at 0.5.0 today) | Ship pieces as they land |
| D9 | Notifications | "Carlos añadió 24 fotos a Familia", at most one per person per day, on by default, switch per space | Off by default |
| D10 | Phone backup into a space | Per backup folder, chosen explicitly, new photos only | A single "share all my camera photos" switch |

## Why this shape (alternatives considered)

- **Per-person keys instead of a device registry per space.** A device registry shared by several accounts needs every member's device list, certificates and removals replicated to everybody, and makes "add my new phone" a group event. Keeping devices inside each person's vault makes joining a device free and makes the recovery kit cover everything. Cost: a person's shared-space keys are as safe as their personal vault, which is already the trust root of that person.
- **Signatures inside the envelope.** A shared symmetric key cannot tell members apart, so without signatures any member device (or a stolen one) could delete the whole library for everyone or rewrite the member list. Signing is what makes the roles real. It costs 64 bytes per batch.
- **Broadcast channels, not a group.** Members with only `post_messages` cannot edit, delete or pin what others posted: Telegram itself protects everyone's uploads. A supergroup would let anyone post without being promoted, but it adds a chat type the vault has never used, exposes read state and typing, and its defaults differ.
- **Telegram join requests instead of the pairing relay.** The relay needs both people online in the same 10 minutes, which is wrong for relatives in another city. A join request waits for days, shows the organizer the real Telegram identity, and adds no hosted component.
- **No key in the link.** A link that could decrypt the space would hand the library to anyone who carries it, and people will send it through Telegram. The link only authenticates public keys; the keys themselves are sealed to the invitee.
- **One database, `space_id` column.** A database per space would duplicate search indexes and make "search all my spaces" and a single upload queue hard. Android has one catalog and a tight memory budget.
- **Organizer-only snapshots.** A snapshot is a claim about the whole library. Letting any member write it would let one compromised device rewrite history for every device that joins later.

## Residual risks (also in the [threat model](../security/threat-model.md#shared-spaces))

- A member can leak everything they can read, trash (not destroy) everything, and rename or move things. The trash, the bulk-deletion alert and attribution are the mitigations. The days in the trash count from when each device saw the item there, so a false date does not shorten them.
- A member can replace the preview, thumbnail or recognised text of someone else's item, and Bento does not show who did. Only whoever added the item, or the organizer, can change or replace its original.
- An item a member adds may claim the sha256 of another file. A full download finds out; a range of a large video is not checked. A move reads such a copy before it trashes the original, and "Liberar espacio" ignores it, but a *copy* counts as done without reading it, and an upload of the same file is taken as a duplicate.
- A member can fill the space with junk and use up everyone's storage, traffic and processing. There is no quota per person.
- A member can keep things in the trash longer than 30 days by restoring and trashing them again, or by moving something new into a trashed folder. "Vaciar papelera" still deletes what the person may delete.
- The alert of many deletions counts by each device's clock: one that was off for days may tell at once what was trashed over them. A member can also write a false creation date so that what they add is not told as new, and hide a trashed item from the alert by adding a live file of their own as its edited copy, one for each.
- Emptying the trash by hand deletes whatever this person may delete, including what somebody else put there a moment ago.
- Bento reads and deletes messages of a space only in that space's Files channel, and deletes only documents that carry the name of the blob. A part it leaves alone may stay in the channel for ever, encrypted.
- Telegram together with a removed member who kept the old keys may be able to present old-epoch batches of theirs to a device that is still reading the space for the first time. Plausible, not traced fully.
- An attacker who reads the invitation link **and** can rewrite Sync messages (Telegram, for a link sent through Telegram) can substitute the invitee's keys unless the two people compare the safety emojis.
- Any member who holds an open link can introduce keys of their own in another person's name. For a member, that only
  works if the organizer says that emojis match which do not. For someone new, whose comparison is optional, the
  invitation would go to the impostor's keys and the real guest would get nothing; the emojis show it. The first hello
  of an account wins, so an impostor can also spoil an invitation for the person it was meant for: cancel it and send
  a new one to that person only.
- The organizer admits a Telegram account by its name and photo, which can be imitated. The card says whether the account is a contact.
- A device that a person is removing from their personal vault, if it is hostile and still has its Telegram session, can race that person's re-key in a shared space and take over their membership there. The organizer's remedy is to remove that person. The removed account cannot rejoin that space in this version, so sharing goes on in a new space or with another Telegram account of theirs. (The personal vault has the same class of race between a removed device and a rotation.)
- A removed member keeps what their devices downloaded. Old ciphertext is not re-encrypted, but they can no longer fetch it.
- A person's personal recovery kit plus their Telegram account opens the shared spaces they belong to.
- If the organizer loses every device **and** the kit, nobody can invite or remove; if the organizer's Telegram account is deleted or banned, the space is gone for everyone. Members do not keep it: once Telegram refuses both channels for long enough, the space ends on their devices, and its keys, items and cached files are deleted there ([The end of a space](../architecture/shared-spaces.md#stage-35a-implementation-notes)). Only what someone copied to their own space, or downloaded out of Bento, stays. (No ownership transfer in v1.)
- Telegram learns which accounts share a space and, as today, sizes and timing.
- Until an organizer device comes online, a re-key by a member is not reflected in the header; new devices then replay the log instead of using the snapshot (slower, not unsafe).

## Program

Stages 31–41. `main` stays green and releasable after each one; the contracts are amended in the same pull request when a stage has to deviate. Each stage follows the repo's parallel method: contracts and stubs first, then one wide wave of writers with exclusive files, then the orchestrator runs lint, types and tests once and hands the failures out.

### Stage 31. Real-Telegram spike (gate)

Two real accounts (the maintainer's secondary plus one more), a throwaway program in `scripts/spikes/` on the engine's MTProto adapter, and a dated report in `docs/research/measurements/`. Nothing else starts on Telegram-facing code until these are answered:

| # | Assumption | If false |
|---|---|---|
| T1 | A non-creator admin with only `post_messages` can upload documents of the same sizes as the creator and receives realtime updates for the channel | Add the missing right; revisit the "members cannot touch others' messages" claim |
| T2 | That admin can delete its **own** posts and cannot edit or delete others' | If it cannot delete its own: only the organizer removes remote data; adjust the purge rule text, not the protocol |
| T3 | An admitted admin reads the whole channel history from before joining, and can download those documents | Fall back to a supergroup with visible history |
| T4 | `ExportChatInvite(request_needed, expire_date)` on a private broadcast channel; `ImportChatInvite` answers `INVITE_REQUEST_SENT`; `CheckChatInvite` works before joining | Use single-use links without approval and move the organizer's confirmation to after the key exchange |
| T5 | The creator gets `UpdatePendingJoinRequests` and can list requesters with name, username and contact flag; `HideChatJoinRequest` then `EditAdmin` works immediately | Poll only |
| T6 | Removing: demote + `EditBanned(view_messages)` makes the channel and its documents unreachable for that account at once; old file references stop working | Document the gap; rotation still protects new data |
| T7 | A member can mute, archive and add to its `Bento` folder channels it does not own; `LeaveChannel` works; `DeleteChannel` by the creator makes members get a clean error | Adjust tidy-up and detection |
| T8 | Flood limits when four accounts post to one channel resemble the single-account ones | Per-space budgets |
| T9 | A user with post rights can re-send an existing document by reference into another channel without uploading (only needed for Stage 41) | Drop Stage 41 |
| T10 | Something reliably tells the organizer which account posted a given message in a broadcast channel (the channel's admin log, `from_id` with author profiles on, anything else), for how long, and whether an admin can hide it | Nothing changes: a hello stays unattributed and readmission keeps needing the emojis. If it holds, the organizer's device can refuse a hello whose author is not the account it names |

The spike has not run. Stage 35a was written against Telegram's documented behaviour, and these details of its MTProto
adapter (`telegram_mtproto::spaces`) are **unverified** until it does:

| # | What the code assumes | Status |
|---|---|---|
| T1 | An admin with only `post_messages` gets `updateNewChannelMessage` for the channel | Unverified |
| T2 | That admin can delete its own `.binv` documents (a refusal is ignored) | Unverified |
| T3 | An admitted admin reads the whole history, and a deleted message comes back empty to a member too | Unverified |
| T4 | `exportChatInvite` takes approval and expiry together; importing again answers `INVITE_REQUEST_SENT` again; a dead link gives only `INVITE_HASH_EXPIRED`, `INVITE_HASH_INVALID` or `INVITE_HASH_EMPTY`; `chatInviteAlready` carries a usable access hash; revoking an expired link is accepted | Unverified |
| T5 | `getChatInviteImporters(requested)` returns full users with and without a link; `HIDE_REQUESTER_MISSING` means that nobody waits; `editAdmin` works right after the approval. `UpdatePendingJoinRequests` is not used: requests are polled | Unverified |
| T6 | `editAdmin` without rights demotes; a `view_messages` ban with `until_date` 0 is permanent, repeatable and effective at once; the kicked list returns access hashes. A ban with an `until_date` between 30 seconds and 366 days ends by itself ([`chatBannedRights`](https://core.telegram.org/constructor/chatBannedRights)), and empty rights lift it, after which the account can ask to join again | Unverified |
| T7 | Muting, archiving and foldering work on channels the account does not own; an outsider gets `CHANNEL_PRIVATE` (400 or 406), `CHANNEL_INVALID` or `USER_NOT_PARTICIPANT` | Unverified |
| T8 | The dialog walk, with one `getFullChannel` per owned channel titled `Bento…` (now also the shared ones), and the participant lists stay within the flood limits | Unverified |
| T9 | Nothing yet (Stage 41) | Not used |

Exit: a go/no-go note in this document's Status, and contract edits for every "if false" taken.

### Stage 32. Space-scoped foundations

A refactor with no new behaviour: the personal space becomes "a space".

- Migration `0015_spaces` (contract § 2), tested on a copy of a real 0.1.0 library and on empty, local-only and removed-device states.
- `SpaceContext`, `SpaceSessionPort` (personal only), per-space outbox, clocks, purge list, applied batches and state; change capture routed by `space_id`; one sync loop per space in the worker; blob store and upload sessions resolve keys by space; job payloads carry `space_id`.
- `space` parameter accepted everywhere with the single value `personal`.
- Gate: the whole existing suite, the multi-process e2e journeys (`bento-cli/tests/e2e_*.rs`, `--ignored`), `scripts/local-ci.sh --merge`, and an upgrade journey (0.1.0 data → this build → two devices still converge).

This is the riskiest stage for existing users and goes in alone.

### Stage 33. Fake Telegram with several accounts

In parallel with Stage 32 (different files): accounts, membership and rights, senders, permission checks, invite links, join requests, leave/remove/delete (architecture § Fake Telegram cloud). Test harness: `World` gains people (`world.person("ana").device("laptop")`), `make two-people` smoke script. Gate: the simulator's own suite plus every existing suite unchanged.

### Stage 34. Keys, signatures and rules

Pure and adapter-level, no HTTP: member keys and signed payloads, safety emojis, the authorization table in `apply`, attribution columns, space keys messages, owner-only snapshots and header, the two secret personal entities and their merge. Property tests for the authorization rules and for keys-message validity; integration tests on the fake cloud with three people, including forged and reordered messages. Gate: an internal security read of this stage before any client work depends on it.

### Stage 35. Lifecycle and API

Split in two so that the lifecycle can be reviewed before anything is reachable from outside.

#### Stage 35a. Lifecycle in the engine

Built behind `BENTO_SPACES_ENABLED`; nothing outside the engine reached it in this stage.

- Create, mount, unmount and the deletion of what an ended space leaves; invitations and joins end to end; member
  removal, leave, delete, repair; re-key after a device removal.
- `SpaceTransportPort` over MTProto and on the fake cloud; one composition per process, the worker's supervisor with one
  sync loop per mounted space, and the jobs `space_rekey` and `space_unmount`.
- S35-R1 to S35-R9 (below).

Rules, limits and formats: [architecture](../architecture/shared-spaces.md#stage-35a-implementation-notes),
[contract](../api/shared-spaces-contract.md). Known gaps:

- What is under way is known only to the device it was asked on. If that device is lost, a removal that Telegram already
  carried out may still need its keys message: ask for it again from another owner device.
- A member's Telegram account that disappears without leaving the space is not detected.
- An account that introduced itself with an invitation that then ended without registering it, or that loses to another
  approval of the same invitation after that, is banned from that space until the organizer lifts the ban in Telegram.
  One that never introduced itself is only put out, and can be invited again.
- Former members cannot come back with the same account. The readmission protocol would be safe for them too; what is
  missing is lifting the Telegram ban, a second life for the tombstone in their vault, and waiting for the purge.
- A readmission is carried out only by the owner device it was approved on; if that one is lost, approve it on another.
- An organizer whose devices stay off for more than 30 days after an invitation expired leaves its guest without keys;
  a new invitation solves it.
- The space jobs share the worker's queue with every other job. They only wake the supervisor, which has its own timer.

#### Stage 35b. API and events

Built behind `BENTO_SPACES_ENABLED`: `bento-http/src/routes_spaces.rs` with the error statuses, the flag on the routes,
Activity kinds, the `spaces` event topic, the purge rule, the OpenAPI contract
(`apps/engine/contracts/openapi.json`) with its Android snapshot and web types, and the verification mark. No client
screen uses it.

Gate: `bento-http/tests/api_spaces.rs`, and multi-process e2e on the fake cloud for journeys S1–S8 below
(`bento-cli/tests/e2e_spaces.rs`). What the e2e does not cover:

- S1 and S6: what a client shows.
- The ten minutes that lost access must last are shortened by ageing the stored refusals.

Taken early from Stage 36, because S1 needs it: uploads accept the `space_id` of an open shared space, and duplicates
are looked for within one space.

#### Requirements left by the Stage 34 security reviews

| # | Requirement | Status in 35a |
|---|---|---|
| **S35-R1** | **A deleted valid keys message.** Devices that were offline when it was posted never see that epoch and refuse every later one (`epoch`). Detect the gap and bootstrap again from the owner's snapshot | Built. Members cannot tell that a re-key of the owner was deleted until something later shows it; an owner device stuck behind a gap needs another owner device's snapshot |
| **S35-R2** | **An epoch the owner does not hold and others do.** The owner's repair leaves that epoch out, so what was sealed with it is lost for whoever lacks the key. Recover the key from a member who holds it | Built, with `space-key-share`. Needs a holder who comes online; a hostile share can be incomplete, never wrong |
| **S35-R3** | **Chained bad epochs.** An offender can post another bad keys message between the owner's repair and its arrival. Take them out of Telegram first, repair until the floor holds a key the owner has, block admissions meanwhile, publish an owner snapshot right after | Built |
| **S35-R4** | **The worker and `space_keys_missing`.** A stopped space that a repair resumes: no error backoff, no snapshot, a visible error; the same for `space_keys_unreadable` | Built. `Space.error` and `POST /spaces/{id}/repair` since 35b; the clients must show them |
| **S35-R5** | **Released versions and personal snapshots.** Verify how each released version handles a personal snapshot with `space_membership` or `space_invite` before anything emits them | Read, not run, for v0.2.1 to v0.5.0: they reject such a snapshot, so these entities travel in `secret_states`, which they ignore. v0.1.x (Python) not examined |
| **S35-R6** | **The owner's next commitment.** Someone admitted by an owner device that saw neither a bad epoch nor its repair gets no grant for the repair's epoch and stays stopped. Remember that commitment and test later keyrings against it | Built |
| **S35-R7** | **A removal that loses its epoch.** Another keys message can take it and still grant the removed person. Post it again until it is accepted, and never show it as done before | Built. `Space.pending_removals` since 35b; the clients must show it |
| **S35-R8** | **Deleted batches.** Both transports answered `storage_unavailable` for a deleted message, the same as an outage | Built: `sync_message_missing`, only for an explicit `messageEmpty` with that id. Whether real Telegram answers so for members too is unverified (T3) |
| **S35-R9** | **Authorship of a batch below the floor.** Whoever reads its asset id could post that asset first and be recorded as its creator | Built, by reserving the ids for whoever signed the batch. No reservation when that person changed keys before it was read, or on a device that bootstrapped past it |

### Stage 36. The library inside a space

Scoping of every listing, search and creating route; `space_mismatch`; photo placement ids per space; thumbnails and packs per space; trash rules and `kept` counts; copy/move transfers; backup destination; `space_events`; usage per space. Gate: journeys S9–S12, and the search and timeline benchmarks do not regress in the personal space.

Split in two pull requests.

**36a. The existing library in each space. Built**, behind the flag:

- One scope type (`bento_domain::spaces::SpaceScope`) and one place that resolves it and decides who may write
  (`bento_application::spaces::access::SpaceAccess`), used by every listing, search and creating route, the jobs and the
  imports. Contract § 3 lists them.
- `space_mismatch`, checked before anything changes; duplicates, dated folders, usage, trash and Activity per space;
  `added_by` and `deleted_by`.
- Queries take their condition from `bento_adapters::repositories::space_filter`. The personal space keeps the indexes it
  used: tests assert the query plans of the timeline, the month index, the drive, the trash and search. No migration.
- Vector search filters inside the nearest-neighbor query. It costs one lookup while there is no shared content.

Gate: `bento-http/tests/api_spaces_library.rs` (every route of its `SCOPED` table over three look-alike spaces; a listing
route of the OpenAPI contract that is in neither table fails the test) and `the_family_organizes_its_library_together` in
`bento-cli/tests/e2e_spaces.rs`. The search and timeline benchmarks have not been run.

**36b. Transfers, backups and news. Built**, behind the flag. The HTTP contract is frozen; clients start at its
[§ 13](../api/shared-spaces-contract.md#13-for-the-clients).

- Copy and move with undo. A move trashes the original only once the copy is confirmed in the target's channel: waiting
  for the upload costs time, and losing the only good copy because a space ended would cost the file.
- Backup folders with a destination (D10). A shared one takes only new files, pauses when its space ends and never falls
  back to the personal space. Two decisions of the review of PR #301:
  - A file's destination is fixed the first time it is seen. Changing it for a folder affects only files never seen
    before; edits of a known file go where that file already goes. Otherwise cropping an old photo would share it.
  - Nothing is sent to a shared space that the person did not choose for those files. When a space ends, its files are
    handed over by themselves only to the personal space, if the folder goes there by then. Otherwise they wait for a
    choice, and the client says how many will be sent.
- "Liberar espacio" needs a live, verified original in the personal space or in a mounted one, and that the photo on the
  phone is still the version that was backed up.
- `GET /spaces/{id}/events` is derived from the items, so the `space_events` table of 0015 is not used. What each device
  showed and announced is in `space.news`.
- `space_bulk_trash`, told once.

Gate: `bento-worker/tests/t3_remote_upload_jobs/transfers.rs` (every crash point), `bento-infrastructure/tests/spaces_news.rs`
and, across real processes, `files_move_between_a_library_and_the_family_space` in `bento-cli/tests/e2e_spaces.rs` (S9 and
the engine side of S12). S10 and S11 are the `s10_*` and `s11_*` tests of
`bento-infrastructure/tests/spaces_lifecycle_keys.rs`, since Stage 35a: whole devices in one process.

Known limits of 36b:

- An item says when it was added, not when it arrived. What somebody added while offline, before this device first caught
  up with the space, is history here and not news.
- Changing the time zone regroups the days, and an entry can count as new once more.
- A transfer is known only to the device that started it, so only that one can undo it as a whole.
- A file moved to another phone folder, or renamed in a desktop folder, counts as new for the folder that finds it, and
  goes to the destination of that folder.
- Between the preview of "Liberar espacio" and the system's delete there is a moment in which an edit is not seen: the
  client reads the preview again right before asking.

For the clients (Stages 37–39): pass `space` on every listing and drop the cursors when it changes; `added_by` is absent
when unknown.

Known limits: the text ranking (bm25) counts the words of every space, so shared content can shift the order of close
personal hits, never which ones appear. Two people who create a folder with the same name while apart keep both.

### Stages 37–39. Clients (one wide wave once Stage 36 freezes the OpenAPI)

- **37 Web and desktop**: switcher, `/spaces/<id>/…` routes, create, invite and admit, join screen, Personas, transfer menus, trash rows, attribution, Novedades, Ajustes › Espacios, `bento://invite`, Send-to destination, `space-*` tokens in `apps/web/src/styles/tokens.css`.
- **38 Android**: space chip and sheet, the same flows in Compose, backup destination, share-sheet destination, notifications, App Link `/invite`, Roborazzi goldens, emulator journeys.
- **39 CLI, site, user docs**: `bento spaces …` and `--space` with `docs/user/{es,en}/cli.md` (39a, built), `/invite` page, the other guides in `docs/user/{es,en}/`.

Suggested split for the wave (each writer owns its files, nobody else edits them): web shell and routing · web spaces feature (create, Personas, invites) · web join and deep link · web library surfaces (menus, trash, info panel, uploads) · web i18n and tests · desktop main and Send-to · Android navigation and data · Android spaces feature · Android library surfaces and backup · Android strings and screenshots · CLI · site. Shared files (`routeConfig.ts`, `dictionary.ts`, `Routes.kt`, `bento-cli/src/commands/mod.rs`) get stubs from the orchestrator beforehand.

#### Stage 37a. Web foundation and the frame for the rest of the web

Built: the switcher, `/spaces/<id>/…` over today's paths, `api/spaces.ts`, and every listing, search, upload and
creation of `apps/web` bound to the space on screen. How it works:

- `features/spaces/spacesStore.ts` reads `GET /spaces` and `GET /spaces/joins`, again on the topic `spaces`. With
  `enabled: false`, or a 404, no entry point shows and the app sends the same requests as before spaces. An engine that
  does not send `enabled` is asked for the joins once; after `spaces_disabled` it is not asked again.
- `lib/spacePath.ts` maps addresses. Mi espacio has no prefix; `/settings`, `/activity`, `/join` and `/invite` are of
  the device and never have one. `navigateTo` stays in the space on screen, `navigateToSpace` goes to another. The space
  on screen is of each window; `localStorage` only says where a new window starts. The pages of the device show nothing
  of a space and open even when `GET /spaces` fails.
- `useSpaceApis()` (`features/spaces/SpaceContext.tsx`) gives the API clients bound to a space, so an upload keeps the
  one it started in. While spaces are on, Mi espacio is named too (`space=personal`), so a folder of another space
  opened under its address is refused with `space_mismatch`. Photos and albums are asked for by id: `useEntitySpace`
  moves the page to the address of their space. A refusal reaches `onApiError` with the space it was asked for. The
  page is remounted when the space changes: cursors, selection, clipboard and late answers go.
- The link of an invitation lives in the memory of `App` only: `/invite#…` becomes `/invite` at once, a link from the
  desktop host waits until spaces are known to be on, and setup comes back to it when it ends.
- `Ctrl/⌘ 1…5` works, and is announced, in the desktop app only: a browser keeps those keys for its tabs.
- The trash of a shared space and the `space_*` notices of Actividad are built here (`features/trash/usePurgeRule.ts`,
  `features/activity/activityModel.ts`), so no other piece has them.
- `useCurrentSpace()` gives the space on screen and the others; `spaceModel.ts` has the names, states and texts.

The rest of Stage 37 fills these pieces in place. They are mounted, with their final props, and show nothing or almost
nothing until then; those of Library are built. Each owner edits only its own directory and i18n module
(`i18n/{es,en}/<module>.ts`); nobody edits `App.tsx`, `routeConfig.ts`, `dictionary.ts` or the pages of Fotos and Drive.

| Piece | File (`apps/web/src/`) | Props | i18n module | Owner |
|---|---|---|---|---|
| `CreateSpaceDialog` | `features/spaces/create/CreateSpaceDialog.tsx` | `open, onClose, onCreated(space)` | `spacesPeople` | People |
| `SpacePeoplePage` (`/spaces/<id>/people`) | `features/spaces/people/SpacePeoplePage.tsx` | `space` | `spacesPeople` | People |
| `SpacesSection` (Ajustes › Espacios) | `features/settings/spaces/SpacesSection.tsx` | `onNavigate(href)` | `spacesPeople` | People |
| `InvitePage` (`/invite`, also before the first run) | `features/spaces/join/InvitePage.tsx` | `link, member, onBack, onOpenSpace(id), onSetUp` | `spacesJoin` | Join |
| `InvitationNote` (first run, when an invitation waits) | `features/spaces/join/InvitationNote.tsx` | `link` | `spacesJoin` | Join |
| `SpaceNewsStrip` (Fotos), built | `features/spaces/news/SpaceNewsStrip.tsx` | `space, onOpenAsset(id)` | `spacesNews` | Library |
| `useSpaceTransfers` (menus and selection bars of Fotos and Drive), built | `features/spaces/transfers/useSpaceTransfers.tsx` | `{onDone}` → `{dialogs, itemsFor(selection)}` | `spacesTransfers` | Library |
| `BackupDestinationPicker`, built | `features/settings/backup/BackupDestinationPicker.tsx` | `source, onChanged, client?` | `spacesBackup` | Library |

Built: the People and Join pieces. How they work:

- `features/spaces/people/useLiveResource.ts` reads what these screens show, again on the topic `spaces` and on a slow
  poll; what was asked for later wins. `spaceErrors.ts` turns the codes of the
  [contract § 12](../api/shared-spaces-contract.md) into texts. `InviteDialog` is used by the creation and by Personas,
  and becomes the admission when somebody asks.
- A creation whose answer was lost is not sent again as another space: the dialog keeps the name and color, looks for
  the space the engine may have finished, and only then retries.
- An approval sends the `sign_pub` whose emojis were on screen. A readmission needs "Coinciden" first; another key asks
  for the comparison again. A verification sends the emojis that were on screen.
- `POST /spaces/joins/preview` does not say the id of its space, nor a join which invitation it used. `/invite` matches
  by name (and organizer and expiry, for a join); when "you are already in it" is not clear, it opens Mi espacio.
- Being a member does not say that an invitation went well: `wasInBefore` and `admissionOutcome` (`usePeople.ts`) follow
  `was_member_before` of the engine, and also decide what cancelling an admitted person means.
- `/invite` takes a pasted link only on a device with a cloud: setup comes back only to a link that `App` holds.

"Añadido por" (`features/spaces/addedBy.ts`) already shows in both information panels; its texts and the switcher's
are in `spacesCore`, which only the foundation edits.

For the owners:

- The link of an invitation is a secret: never log it or store it.
- When the emojis of a verification do not match, the copy must say that removing the person is final for that Telegram
  account in this version: it cannot join the same space again.
- The web answers the news with `seen` only; the desktop host posts the notifications and answers `notified`.

How the pieces of Library work:

- `itemsFor` takes `{assetIds, folderIds}` or, for "select all" of a timeline, `{selectionId, count}`: the selection the
  engine holds, sent alone. `onStarted` runs once the engine accepts it; Fotos lets its selection go there.
- `features/spaces/transfers/transfersStore.ts` belongs to the window, not to a page. It reads `GET /spaces/transfers`
  (on `jobs`; every 2 s while files are copied and 10 s while only the upload is left, or 10 and 30 s with the change
  stream open), stops and forgets everything on `spaces_disabled`, and follows what is running through a change of page or space, an undo
  included. The cards of Fotos and Drive show it; anywhere else its end is a toast. A list asked for before an action
  never overwrites the answer of that action.
- The engine keeps moves for 7 days: "Deshacer movimientos…", in the same menus, lists those that can still be undone,
  also when no other space is left. The card offers the undo at any moment the engine says `undoable`, next to Cancelar
  while files are being copied. Undoing trashes the copies in the target; a queued upload of one is not sent, but one
  already in progress ends and stays with its file in that space's trash.
- The confirmations of a transfer and of a backup destination cannot be closed while their request is out: the card
  cancels or undoes. "Elegir una carpeta" needs a real folder, since the top of Drive is no `target_folder_id`.
- The transfer cards go above any tray in the corner marked with `data-corner-tray` (Fotos, Drive and Downloads).
- The news strip hides what was dismissed even when the mark could not be saved, until the entry grows. Its `samples`
  say what each file is, its name and its folder: one that is not a photo or a video is shown in its folder of Drive.
- The backup picker reads the folder again before it lets the person confirm (the files an ended space left behind may
  have changed) and sends `space_id` alone, or with `since_ms: null` when going back to Mi espacio with what was there.
  When the folder's own space ended, the engine keeps its start point, so the picker names that date. It checks the
  answer (`space_id`, `space_ended_files`, `error`) before it says that the change is done.

#### Stage 38a. Android foundation and frame

Done: the data layer, the space on screen, the chip and its sheet, "Todos mis espacios" in Buscar, the links, and the
places below, already wired and showing nothing or a plain "not ready yet" page. Two writers fill them without touching
shared files (`Routes.kt`, `BentoNavGraph.kt`, `BentoApp.kt`, the manifest, `SpacesHost.kt`, the library's screens).
Paths are under `apps/android`; screens are in `feature/spaces/src/main/kotlin/dev/bento/feature/spaces/`.

| Piece | File | Parameters | Owner |
|---|---|---|---|
| `SpaceCreateScreen` | `SpacePeopleScreens.kt` | `onBack`, `onCreated(spaceId)` (the shell switches and opens Invitar) | People (done) |
| `SpacePeopleScreen` | `SpacePeopleScreens.kt` | `spaceId`, `navigation: SpacesNavigation`, `onBack` | People (done) |
| `SpaceInviteScreen` | `SpacePeopleScreens.kt` | `spaceId`, `onBack` | People (done) |
| `SpaceAdmitScreen` | `SpacePeopleScreens.kt` | `spaceId`, `inviteId?` (null: every request), `onBack` | People (done) |
| `SpaceInvitationScreen` | `SpaceInvitationScreen.kt` | `link?` (null: malformed), `inSetup`, `actions: InvitationActions` (the shell fills where it leads) | People (done) |
| `SpacesSettingsScreen` | `SpacesSettingsScreen.kt` | `navigation: SpacesNavigation`, `onBack` | People (done) |
| `SpaceSlots.newsStrip` | `SpaceLibrarySlots.kt` | `onOpenItem(assetId)`; Fotos, under the top bar | Library (done) |
| `SpaceSlots.transferActions` | `SpaceLibrarySlots.kt` | `label`, `icon`, `onSelect(selection, onStarted)` with `SpaceTransferSelection(assetIds, folderIds, selectionIds, count)`; viewer, photo selection, Archivos item and selection | Library (done) |
| `SpaceSlots.addedBy` | `SpaceLibrarySlots.kt` | `SpaceAttribution(userId, name, addedAt)`; information panel | Library (done) |
| `SpaceSlots.backupDestination` | `SpaceLibrarySlots.kt` | `folder: SpaceBackupFolder` (`sourceId`, `label`, `spaceId`, `error`, `endedFiles`, `sinceMs`), `onSelect(spaceId)`, `reload()`; folders of the backup chooser that are on or that an ended space left waiting | Library (done) |
| `SpaceSlots.shareDestination` | `SpaceLibrarySlots.kt`, in `ShareSpaceSlots` | `selected`, `onSelect(spaceId)`; share sheet, handled by `ShareViewModel.setSpace` | Library (done) |
| `SpaceSlots.movesToUndo` | `SpaceLibrarySlots.kt` | none; Papelera, under its title, while a move can be undone | Library (done) |
| `SpaceSlots.messages` | filled by `SpacesHost` | `BentoSnackbarHostState` over every screen, for results and undo; null in Compartir con Bento | Library (done) |

- `transferActions` stay offered when a selection covers photos that are not loaded: those come as `selectionIds`, the
  tokens of `POST /photos/selection`, for the `selection_id` of `POST /spaces/transfer`. `onStarted()` clears the
  selection.
- `backupDestination`: `onSelect` suspends and answers `SpaceBackupAnswer` (the folder as the engine has it now, or why
  it refused). Call it whenever the person picks, also the space it already had; the shell sends the
  `PATCH` alone (contract §13). Call `reload()` just before asking about `endedFiles`.
- Strings: `strings_spaces_people.xml` and `strings_spaces_join.xml` are People's, `strings_spaces_library.xml` is
  Library's, `strings_spaces.xml` is shared and finished (`values` and `values-en`).
- Every `/spaces` operation is already in `SpacesRepository` (`core/data`); its errors are `ApiProblem.code`. Tiles and
  colors: `SpaceTile`, `spaceColors` (`core/designsystem`), the only place that maps a color to its `space-*` tokens.
- `rememberSpaceSlots` runs only while shared spaces are on. A slot left empty composes nothing, so the goldens of
  existing screens do not change.
- People came with Stage 38b, the library with Stage 38c and what was left with Stage 38d.

#### Stage 38b. People on Android

Create, Personas, Invitar, Solicitudes, the invitation page and Ajustes › Espacios, in `feature/spaces`.

- **One view model per thing that lives on its own.** `SpacePeopleViewModel` holds the people, their requests and the one
  question open over them (`PeopleDialog`); Personas, Solicitudes and the card in Invitar share it. The life of one
  invitation is `SpaceInviteViewModel`. The invitee's side is `SpaceInvitationViewModel`.
- **An answer is bound to what was on screen.** Emojis or a key that change under an open dialog leave only `Comparar otra
  vez`; any other question whose subject changed closes and says that nothing was done. An invitation is read again just
  before it is cancelled. While an answer is on its way its dialog neither closes nor fires again.
- **What was said about the emojis of a request** belongs to one key and is shared by Personas, Solicitudes and Invitar
  (`ComparedEmojis`, in memory). When a compared request comes with another key, it says so and has to be compared again.
- **What cannot be undone has its own strings** (`spaces_ban_*`). Whether somebody let in can be invited again depends on
  whether their Bento had already answered (`introduced`): when it had, the text says that it is final; otherwise it may
  answer meanwhile, so both cases are said, as on the web. `Reparar acceso` names whom it takes out from
  `error.details.repair`.
- **An invitation is followed with `GET /spaces/{id}/invites/{invite_id}`.** "Ya está en Familia" is only said for
  `granted` to whoever was let in on this phone; each other `outcome` has its own text.
- **Lost answers.** Every retry of a form carries the same `creation_id`, so creating is never done twice. `Pedir entrar`
  looks for the request it may have sent, by `space_id` and expiry.
- **Leaving** asks the engine again without `discard_pending` before discarding: if there is more than what was shown, it
  shows it and asks again.
- **The invitation link** stays in memory: never logged nor saved, copied as sensitive for five minutes, and the code and
  the field to paste it are in a window that cannot be captured. Pasting a whole message sends only its link, which the
  navigator keeps like one that was opened, so it is there when first run ends.
- **System notifications** come from the engine's `attention` events (contract § 8), once per thing that happened. The
  events carry no name and no space, so the text is generic and a tap opens the place that says which space it is: Ajustes
  › Espacios or Actividad (Stage 38d). They are taken down when
  the list of spaces shows that nothing is left behind them (`SpaceNotices`): the requests were answered, the ended space
  was dismissed, or there is no space any more. What others add has its own notifications (`SpaceNewsNotifier`, Stage
  38c); `Avisarme de novedades` is only the preference that the engine and that notifier follow.
- **One dialog shell** (`SpaceDialogCard`) for people and library. `SpaceQuestion` puts on it the two buttons, the
  progress and the error that every question about people has.

#### Stage 38c. Library on Android

The Library rows of the table above, over every screen of the app (`SpaceLibraryOverlay`):

- **Copy and move** (`SpaceTransfers`, one per process). One request per server selection plus one for what was picked
  by hand, so nothing more and nothing less than the selection goes; over 2,000 loose photos become a selection of
  exactly those ids first. The phone remembers which transfers were started together and shows them as one. If only a
  part was accepted, the dialog says so and tries again with what is left; an expired or too big selection offers no
  retry, only selecting again. What is left to send is written on the phone before the first request (`UnsentPart`): if
  the app is closed in between, the card says that part was not sent and stays in its space. The question cannot be
  closed while it is being sent. Progress, cancel, failures and undo are a card over every screen; undo follows the engine's `undoable`,
  also while it copies, and stays reachable from the menus and Papelera ("Deshacer movimientos…") without any other
  space. The list is read again on `ACTIVITY` events only while something runs.
- **No folder is not the root.** Without a folder the engine files photos by date; only a real folder can be picked.
- **News** (`SpaceNews`): the strip shows the newest unseen event with the `media_count` wording. Opening it
  shows the event's `samples` without asking for anything else: photos and videos open in the viewer, the rest shows its
  kind and name and opens in its folder.
- **Large fonts.** What a question is doing or what went wrong stays above its buttons, outside the text that scrolls. A
  progress card keeps its title and buttons in sight, and may cover more of the screen above a 130 % font.
- **Notifications** (`SpaceNewsNotifier` in `core/data`, `SpaceNewsPoster` in `core/background`): the engine decides
  with `notify`; each event is posted once and marked `notified`. It follows the events while the process lives and runs
  once after each periodic sync. The channel is created with the first notification. Tapping one switches to that space;
  on a cold start the list is asked for a few times before saying it could not be opened. What the engine could not be
  told is remembered on the phone and not posted again, a locked screen shows no names, and the notifications of a space
  go away when it ends or is left. "Avisarme de novedades" is applied by the engine, and the app skips spaces with
  `notify: false`.
- **Backup destination** (`SpaceBackupChoices`): asks first, with the waiting files and the start date read again, and
  claims success only when the engine's answer has the new space.
- **Vaciar papelera** in a shared space waits for the people and then counts; until the numbers are known it cannot be
  confirmed, and if they cannot be read it offers to try again.
- **Compartir** starts with the space of the last share that was saved, always named, with who will see it and on the
  button ("Guardar en Familia"); Direct Share stays in Mi
  espacio. If that space is gone it goes back to Mi espacio and says so.
- **Papelera** of a shared space: who deleted each item, `Eliminar para siempre` only by the purge rule (the engine has
  the last word), and how many items emptying leaves.

#### Stage 38d. The rest of Android

- **Actividad** (`SpaceAttentionItems.kt` in `feature/activity`) has a text, an icon and one action for each `space_*`
  kind of contract § 8. The action is the one the engine sends (`open_space`, `open_space_people`, `open_space_trash`,
  `dismiss_space`); a kind or an action this version does not know shows the generic text and no button, never its
  identifier. `space_joined`, `space_member_joined` and `space_bulk_trash` are under "Novedades" and do not mark the
  avatar.
- **Taps** (`OpenTargetRouter` in `app`) only move the navigator, so they work the same from a cold start, with the app
  open or behind the lock. A request, a removal, an ended space and unreadable keys open Ajustes › Espacios, which marks
  the space; an admission, someone new, a changed key and a full trash open Actividad; news open Fotos of their space.
  The last tap wins, the same screen is never opened twice in a row, and no tap on a notice about spaces interrupts
  first run, whatever it opens; resetting the phone also clears the notices. News of a space that is not here any more
  say so and leave the app where it was. Coming back from Recents repeats no tap.
- **Avanzado** (`SpacesSyncGroup`) shows the state and the last sync of each space, from `spaces` of `GET /sync/status`,
  read every 5 s while on screen. The web does not show this yet.
- **Emulator journeys** S1, S2, S4, S11, S12 and S12b (`SpacesJourneysTest`, [harness](../../apps/android/feature/spaces/e2e/README.md)).
- The recovery kit and its page say that they also recover the shared spaces, and the favorite button of a shared space
  says that everyone sees the mark.
- Removing a device says that it also renewed the access to the shared spaces, to who is in one. When a backup folder
  goes back to Mi espacio, "Incluir lo que la carpeta ya tenía" moves its start point to the beginning too.

### Stage 40. Integration gate

- Left by the reviews of Stages 35a and 36a, done (rules in [`architecture/shared-spaces.md`](../architecture/shared-spaces.md)):
  the pace of `admit_account`, a lock per space instead of one for all, the entities passed over with the flag off, stale
  access hashes, grants signed with retired owner keys, and purged dated folders that come back. What each one leaves:
  - **The pace is not measured.** It was chosen without real limits: at most two channel lists every 30 minutes per
    approved guest once it slows down. Check it in the real-Telegram pass.
  - **Within one space, operations still wait for each other**, Telegram's answers included. Tidying the Telegram folder
    is the one thing spaces share while Telegram answers.
  - **Dated folders.** Releases up to 0.5.0 still drop the ops of a folder that came back; none of them shows shared
    spaces. The personal space keeps purges final: releases already in use would disagree with newer ones. Once a
    dated folder was purged only the owner may purge it again, because devices may disagree about who made it since; the
    name shown as its creator may differ too. One rare case remains, without losing a photo: two purges of one folder
    made while apart, with a new creation between their clocks. A device that already has one purge refuses the other
    unless the owner signed it, so a device may show those photos in the folder and another at the root. Folders of
    years outside 1900–2099 are like any other folder.
- **Index for large spaces** (Stage 36a). The first page of the timeline of a shared space with 20,000 items took
  20–40 ms in the review. An index on `assets (space_id, mode, deleted_at, taken_local, id)` would avoid the sort. It
  needs a migration and costs every write, the personal ones included, so measure on a phone first.
- The journeys below on the fake cloud (multi-process) and, for the Android ones, on the emulator.
- An independent security review of Stages 34–35, findings fixed.
- `docs/security/threat-model.md` and the user privacy pages updated; `docs/testing/critical-journeys.md` and `android-journeys.md` gain the journeys.
- A real-Telegram pass with two people and three devices: S1, S2, S4, S10. **Pending.** A maintainer runs it by hand with
  secondary accounts: [runbook](../../scripts/spaces-real-telegram/README.md). It also records what it can of T1–T8.
- `spaces_enabled` defaults to `true`, the changelog and roadmap are updated, and the deferred lists drop the item. Done,
  ahead of the real-Telegram pass, which stays pending.

### Stage 41. Instant copy (optional)

Copy between spaces without uploading: re-send the uploaded documents by reference into the target channel and store the file key wrapped under the target space's keys (a new blob `encryption_mode`, specified when the stage starts, only if T9 holds). It changes nothing a user can see except speed, so it can follow the release.

## Journeys the program must pass

| # | Journey |
|---|---|
| S1 | Ana creates "Familia", invites Carlos, admits him; Carlos uploads a photo; Ana sees it with "Añadido por Carlos" |
| S2 | Carlos pairs a second device; "Familia" appears and fills in without any action |
| S3 | Carlos loses everything, signs in on a new device with his recovery kit; "Familia" is back |
| S4 | Ana removes Carlos; his devices show the notice and lose the space; Ana and a third member keep working; a batch Carlos posts with old keys is ignored |
| S5 | Carlos removes his lost phone from his personal vault; his laptop keeps working in "Familia"; the phone's keys no longer open new data |
| S6 | Carlos cannot delete Ana's photo forever (UI and a forged purge op); he can trash it and Ana restores it |
| S7 | Carlos leaves; his uploads stay; the organizer's next sync rotates the keys |
| S8 | Ana deletes the space; members get the notice; nothing of it remains on their devices |
| S9 | Copy and move between Mi espacio and Familia in both directions, with undo for the move |
| S10 | Asynchronous invitation: Ana's device is offline between admitting and granting; it completes when she returns |
| S11 | A hello with substituted keys: the safety emojis differ on both sides; a hello without the link secret gets no grant |
| S12 | An Android backup folder pointed at "Familia" uploads new photos there and nowhere else |
| S13 | Upgrade: a 0.1.0 library migrates intact with the default, and with the flag off nothing about shared spaces is visible |

## What the maintainer needs to do

- Decide D1–D10 (or accept the recommendations).
- Stage 31: a second and third real Telegram account for the spike.
- Stage 40: the real-Telegram pass, and the go-ahead to flip the flag.

## Non-goals

Transferring or sharing the organizer role, read-only members, permissions per folder, a shared Inbox, comments and reactions, sharing one album without a space, automatic sharing rules, public links, and iOS.
