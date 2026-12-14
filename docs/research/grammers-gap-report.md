# grammers 0.12 gap report (Telethon 1.x → Rust)

Status: written during wave 1 of the Rust migration (2026-12-08), before any compile or real-Telegram run.
Scope: `apps/engine/crates/bento-adapters/src/telegram_mtproto/` and
`apps/engine/crates/bento-infrastructure/src/mtproto/`, ports of `bento/adapters/telegram_mtproto/` and
`bento/infrastructure/mtproto/`. Python has no `bento/infrastructure/telegram/`, so there is nothing to port there.

Crates: `grammers-client`, `grammers-session`, `grammers-mtsender`, `grammers-tl-types` 0.12.0 (TL layer 233).

## What grammers covers and Bento uses

| Need | grammers piece |
| --- | --- |
| Connections, auth key creation, DC table, reconnects | `SenderPool::with_configuration` + `SenderPoolRunner::run` |
| `initConnection` identity (`Bento (<suffix>)`, OS, app version) | `ConnectionParams { device_model, system_version, app_version }` |
| Raw TL calls in the home DC or another DC | `Client::invoke`, `Client::invoke_in_dc` |
| 2FA SRP check | `Client::check_password(PasswordToken::new(account.Password), pw)` |
| Flood waits not slept inside the library | `AutoSleep { threshold: 0, .. }` (`flood_sleep_threshold=0`) |
| RPC error name/value split (`FLOOD_WAIT_31` → `FLOOD_WAIT`, 31) | `RpcError` |
| Session storage | `MemorySession` (`SessionData { home_dc, dc_options[auth_key] }`) |
| Raw update stream | `SenderPool.updates` (`UpdatesLike`) |

Everything else Bento needs is written against raw TL.

## What needed raw TL or Bento code

| Feature | Why grammers is not enough | What Bento does |
| --- | --- | --- |
| Telethon session compatibility | grammers has no `StringSession` | `session_string.rs`: byte-identical Telethon `StringSession` codec (`1` + urlsafe b64 of `>B{4\|16}sH256s`), import from a Telethon `.session` SQLite file, conversion to/from `MemorySession`. The key store keeps the Telethon string, so Python and Rust processes share one session and nobody signs in again. |
| QR login | Not implemented in grammers | `auth.exportLoginToken`; `updateLoginToken` from Bento's own raw update reader; `auth.loginTokenMigrateTo` → home DC switch + `auth.importLoginToken`; `SESSION_PASSWORD_NEEDED` → 2FA. Token renewed 3 s before expiry in a background task, as `QRLogin.wait/recreate`. |
| Phone login with code length/delivery | `request_login_code` hides `auth.SentCode.type`; `LoginToken` fields are `pub(crate)` | Raw `auth.sendCode` and `auth.signIn`; `sent_code_shape` reads the `SentCodeType`. |
| Accepting a QR from another device | — | Raw `auth.acceptLoginToken`. |
| Sessions list / terminate / log out | — | Raw `account.getAuthorizations`, `account.resetAuthorization`, `auth.logOut`. |
| `*_MIGRATE` during login | `Client` follows `USER/PHONE/NETWORK_MIGRATE` only in some helpers | `MtprotoClient::invoke` retries once after switching the home DC (`MemorySession::set_home_dc_id`, old connection dropped), as Telethon `_switch_dc`. |
| Exported authorizations in other DCs | `copy_auth_to_dc` is `pub(crate)` | `auth.exportAuthorization` + `auth.importAuthorization`, cached per DC, re-exported on `AUTH_KEY_UNREGISTERED`. |
| Big file upload with parallel parts | `upload_stream` is sequential and has no progress/budget hooks | `upload.rs`: `saveFilePart`/`saveBigFilePart` (> 10 MiB), 512 KiB parts, 8 parts in flight on one connection (4 on each of 4 connections for blob parts), 2 retries per part, MD5 for small files (inline RFC 1321, no crate), progress callback feeding the token bucket and the upload meter. |
| Ranged / resumable download | `iter_download` has no start offset | `transport::download_location`: `upload.getFile` from any 512 KiB-aligned offset, `FILE_MIGRATE_X` → that DC with exported auth; parts resume at the same byte after a file-reference refresh. CDN redirects are not supported (Telethon was not asked for them either: `cdn_supported=false`). |
| Messages, albums, pin/unpin, delete, reactions, search, history, dialogs, full channel, folders, mute, archive | Typed helpers exist but return grammers' own types and hide fields Bento reads (`edit_date`, `pinned_msg_id`, `about`, service message ids) | `messages.rs` wraps the raw functions (`messages.sendMessage/sendMedia/uploadMedia/sendMultiMedia/getHistory/search/getDialogs/updatePinnedMessage/sendReaction/getDialogFilters/updateDialogFilter/deleteMessages`, `channels.getMessages/getFullChannel/createChannel/deleteMessages`, `account.updateNotifySettings`, `folders.editPeerFolders`). |
| Entity cache (`get_input_entity`) | grammers keeps peers in its session, not exposed the Telethon way | `MtprotoClient` caches `InputPeer`s from every answer's `chats`/`users`; `MtprotoSession::input_peer` falls back to a dialog walk. |
| `events.NewMessage(chats=…)` | grammers' `UpdateStream` needs its message box + `get_difference` | Raw update reader: `updateNewChannelMessage`/`updateChannelTooLong` wake per-channel listeners; gaps (`updatesTooLong`, connection closed) wake all listeners so `wait_for_activity` callers poll. |
| `is_user_authorized`, `get_me` | — | `updates.getState` (401 → signed out), `users.getUsers([inputUserSelf])`. |
| Profile photo | — | `upload.getFile` on `inputPeerPhotoFileLocation(big=true, peer=self)` in the photo's DC. |
| FLOOD_WAIT policy | — | `FloodWaitPolicy` (≤ 60 s slept + 1.5 s jitter, 3 retries; longer → recorded in `sync_state` and raised as `telegram_flood_wait`). Same numbers and keys as Python. |

## Behavior differences to know about

- Dialog listing (`chats.list_chats`, vault discovery) fetches the dialog pages first and then filters; Telethon's
  lazy iterator could stop a page earlier. Same results, possibly one extra `messages.getDialogs` page.
- Without a grammers message box, missed channel updates are not replayed; listeners are woken on any gap instead,
  and the Sync loop already polls on wake-up. Real behavior after long disconnects needs a real-account check.
- `auth.sentCodePaymentRequired` (new in recent layers) surfaces as `telegram_login_expired` with
  `reason=payment_required`; Telethon 1.x never returned it.
- A stored session string that cannot be decoded reads as `telegram_not_authorized` (Telethon raised `ValueError`).
- `MtprotoClient::invoke` retries `*_MIGRATE` once; grammers' own `AutoSleep` retries one dropped connection
  (`io_errors_as_flood_of = 1 s`); every other retry is Bento's policy.

## Risks

1. **Layer drift.** grammers 0.12 speaks layer 233, Telethon 1.x an older layer. Field-for-field equality of what
   Bento reads (`Message.edit_date`, `ChannelFull.about/pinned_msg_id`, `Document.attributes`) was checked in the
   generated types, but unseen constructors in answers (new `MessageMedia`/`Update` variants) are skipped, not
   fatal.
2. **Session hand-over.** The Telethon session stores one DC/auth key. If a Rust process migrates the home DC (QR
   login of an account in another DC), it writes the new DC/key back in Telethon format; a Python process reading
   it must accept the change (it does: `StringSession` is reloaded when the stored string changes).
3. **`check_password` panics.** grammers unwraps `current_algo`, `srp_b`, `srp_id` and panics on bad SRP
   parameters fetched twice. Bento checks the three fields first; the double bad-parameters panic remains.
4. **QR updates.** `updateLoginToken` arrives only on a connection Telegram pushes updates to. Bento's client
   issues requests on the home DC, which makes it the update connection; the timed re-export every token lifetime
   is the safety net (as Telethon).
5. **Parallel uploads over dedicated zero-gzip connections.** One grammers `SenderPool` connection was measured at
   ~2.5 MB/s from a fast cloud VM with 8 `saveBigFilePart` in flight: besides TCP/per-session ceilings,
   `grammers-mtproto` defaults to `compression_threshold = Some(512)` (running DEFLATE on every 512 KiB of
   incompressible AES-256-GCM ciphertext only to discard it) and `SenderPool` wraps packets with CRC32
   (`transport::Full`) and clones every 512 KiB body in its retry loop. Blob parts now spread over
   `UPLOAD_CONNECTIONS` (8 on desktop/CLI, 4 on Android) dedicated `FastUploadSender` connections on the same
   authorization key (`compression_threshold(None)`, `transport::Abridged`, `TCP_NODELAY`, least-loaded routing with
   immediate failover and 45 s per-part/stall timeouts), leaving the main connection free for `send_document`, Sync
   and Inbox; idle upload connections close after a minute. Up to `telegram_parallel_transfers` files go up at once.
6. **File references.** Refresh logic (re-fetch the message, resume at the same byte) is ported; the exact error
   names grammers surfaces (`FILE_REFERENCE_EXPIRED` vs the `_X` variants) are matched by prefix.

## Needs testing against real Telegram (never in automated tests)

- QR login: same DC, another DC (`loginTokenMigrateTo`), with 2FA, token renewal while waiting, `updateLoginToken`
  delivery.
- Phone login: code via app/SMS, wrong code, expired code, 2FA right/wrong password, `PHONE_MIGRATE`.
- Opening a session written by Python/Telethon and vice versa (no re-login), including after a DC migration.
- Log out, list sessions, terminate a session (fresh-session `FRESH_RESET_AUTHORISATION_FORBIDDEN`).
- Vault creation (3 channels, mute, archive, `Bento` chat folder), header pin/unpin, Sync text/document round
  trip, edited-message detection.
- Parts: single upload > 10 MiB (big file path), album of 10, `find_part` after a lost answer, range reads,
  thumbnail fast lane under load, download from a document in another DC (`FILE_MIGRATE`), file reference expiry.
- Inbox: list, download, reactions (`REACTION_INVALID` path), delete.
- Flood waits: short wait retried, long wait recorded in `sync_state` and surfaced in status.
- `wait_for_activity` wake-ups on new Sync/Inbox messages and after reconnects.
- Avatar download.
