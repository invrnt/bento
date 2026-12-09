# Telegram-First

Design document for the MTProto vault, sync and pairing.

## Goal

An end-user product that uses the user's Telegram account as unlimited encrypted storage and syncs any number of devices with a QR/code/link. Binding docs: [`architecture/telegram-first.md`](../architecture/telegram-first.md), [`api/telegram-first-endpoints.md`](../api/telegram-first-endpoints.md), [`api/pairing-relay-contract.md`](../api/pairing-relay-contract.md), [`product/telegram-first-experience.md`](../product/telegram-first-experience.md).

## Scope

- MTProto account sign-in (QR, phone, 2FA) with Bento's build credentials; automatic vault (three private channels in
  a muted `Bento` chat folder). There is no Bot API code.
- End-to-end encryption: keyring with epochs, v2 streaming blob format (range reads, resumable parts), sealed
  envelopes, recovery codes, device identities, wrapped key store (`bento-domain/src/security.rs`).
- Multi-device sync: change capture, encrypted batches, LWW per field with HLC, snapshots with header-pinned digests,
  trash/purge, key rotation with sender-authenticated grants, epoch floors, removed-device lockout, edited-message
  rejection, clock-skew warnings, size caps.
- Pairing: SPAKE2 over the Cloudflare relay (`apps/relay`, Worker + SQLite Durable Object, per-/64 and per-nameplate
  limits) with SAS emojis and login-token acceptance; Sync-channel fallback with commit-then-reveal, guest
  confirmation, and SAS-bound grants.
- Storage pipeline: local-first ingestion, background encrypted uploads, bounded cache, Range streaming, folder backup
  (watchdog), trash with remote deletion, Activity, Inbox channel, share to Telegram, import from Telegram (never fed
  to OCR/embeddings, per API terms §1.5).
- Tests: multi-process fake-cloud journeys (`apps/engine/crates/bento-cli/tests/e2e_*.rs`, ignored by default; run with `cargo test -p bento-cli --test e2e_journeys -- --ignored`).

Dependencies (Rust engine): `grammers` (MTProto; it reuses the Telethon session file format), `spake2`, `qrcode`, `notify`, `tokio-tungstenite`. Desktop needs Node 24 (npm 12 on Node 26 refuses a git dependency).

Shared-registration rules: `JobType` in `bento-domain/src/jobs.rs` is append-only (`account_reload`, `inbox_import`, `sync_snapshot`, `backup_scan`, `backup_upload`, `trash_purge`, `cache_evict`); `bento-adapters/src/media/**` and `bento-application/src/indexing/**` are touched by sync only for `asset_index` emission.

## Fake Telegram cloud and contract notes

**Fake Telegram cloud** (`bento-adapters/src/fake_telegram/`, `bento-infrastructure/src/runtime.rs`)

- Env: `STORAGE_BACKEND=fake` (rejected in production), `BENTO_FAKE_TELEGRAM_DIR` (default `<data_dir>/fake-telegram`), `BENTO_FAKE_TELEGRAM_MANUAL_LOGIN=1` (no 2 s QR auto-approve), `BENTO_FAKE_TELEGRAM_2FA=1` (password `bento-demo`, hint `demo`), `BENTO_FAKE_TELEGRAM_SESSION_TOO_NEW=1` (terminate raises `telegram_session_too_new`), `BENTO_FAKE_TELEGRAM_ACCOUNT` (`FakeTelegramOptions.account`: user id, short name or username of the account this instance's QR signs in to; empty = `ana`). Phone code `12345`; a phone login with a seeded number signs in to that account.
- Runtime: `get_telegram_runtime(settings, key_store)` (cached per backend+dir), `reset_telegram_runtime()`, uncached `create_fake_telegram_runtime(directory, key_store, options=FakeTelegramOptions(...), clock=...)` for two devices in one process, `approve_fake_telegram_logins(settings)`. For `telegram` it calls `bento_infrastructure::mtproto::runtime::create_mtproto_runtime(settings, key_store) -> TelegramRuntime`.
- Test setup: `FakeTelegramCloud(dir).post_message(chat_id, text=..., document=DocumentUpload(bytes|Path, filename, mime?, kind?), pin=..., actor=...)` simulates forwarding to the Inbox; `create_channel`, `read_chat`, `message`, `dialogs`, `folders`, `approve_pending_logins`, `add_account(short, name=...)` (idempotent by short name; added ids start at `777000101`). Test doubles: `bento-adapters/tests/t3_fake_telegram_a/support.rs` and `bento-infrastructure/tests/sync_support/mod.rs` (`MemoryKeyStore`, `ManualClock`, `make_device`, `cloud`); multi-process e2e harness in `bento-cli/tests/e2e_support/mod.rs` (`World`, `person_device("carlos", "laptop")`).
- Seeded people (short name, user id, phone): `ana` 777000001 "Ana Demo" +573000000001 (the default account), `carlos` 777000002 "Carlos Ruiz" +573000000002, `beto` 777000003 "Beto Gómez" +573000000003, `dani` 777000004 "Dani Torres" +573000000004 (no photo, no contacts). Each has Saved Messages (chat id = own user id) and a simulated phone session that approves that account's QR logins; `POST /api/dev/fake-telegram/approve-login` approves every pending QR with the phone of the account that asked. Group Familia `-400000001` (Carlos, Ana, Beto); channels `-1001000000001…`; message ids start at 1 per chat.
- Accounts: every cloud operation takes `actor=<user_id>` (default Ana) and is checked as Telegram checks it. Dialogs, Saved Messages, chat folders, mute and archive are per account. Private chats are stored per account because their id is the peer's user id: Ana's in `chats/<id>`, everyone else's in `chats/u<user_id>_<id>`; groups and channels are one shared `chats/<id>`.
- Membership (`fake_telegram/membership.rs`, broadcast channels): roles `creator | admin | subscriber`; admin rights `post, edit, delete, pin, invite, ban, change_info, add_admins`. `participants` (admins only), `invite_to_channel`, `edit_admin` (promote, change or demote; admins may only touch admins they promoted), `edit_banned` (remove and ban, or lift), `leave_channel` (the creator gets `USER_CREATOR`), `delete_channel` (members then get `CHANNEL_PRIVATE`). Invite links: `export_chat_invite` (`request_needed`, `expire_date`, `usage_limit`, `title`), `revoke_chat_invite`, `chat_invites`, `check_chat_invite`, `import_chat_invite` (joins, or files a join request and raises `INVITE_REQUEST_SENT`), `invite_importers`, `join_requests`, `hide_join_request(approved=...)`. `FakeChat.pending_join_requests` is reported only to viewers who may approve; `chat_signature(chat_id)` changes on any change to the chat, join requests included, and serves as the activity signal.
- Errors: rejections raise `StorageUnavailableError("telegram")` with the RPC error name in `details.reason` (`CHAT_ADMIN_REQUIRED`, `CHAT_WRITE_FORBIDDEN`, `CHANNEL_PRIVATE`, `MESSAGE_AUTHOR_REQUIRED`, `MESSAGE_DELETE_FORBIDDEN`, `USER_NOT_PARTICIPANT`, `USER_ALREADY_PARTICIPANT`, `USER_CREATOR`, `USER_ADMIN_INVALID`, `RIGHT_FORBIDDEN`, `INVITE_REQUEST_SENT`, `INVITE_HASH_EXPIRED`, `INVITE_HASH_INVALID`, `HIDE_REQUESTER_MISSING`, `CHAT_TYPE_INVALID`, `USER_ID_INVALID`), the same shape the MTProto adapter maps real `RPCError`s to.
- Migration: a single-account `cloud.json` (version 1) is upgraded on read and persisted at once: its account becomes `ana` (folders, authorizations and login tokens included) and the other seeded people are added.
- Messages carry `from_id`. Real broadcast channels without signatures hide the sender from other members, so Bento must not rely on it.
- Semantics: the current authorization is listed with **hash 0** (like real Telegram); with 2FA, approved/accepted logins move to `password_required`; wrong code/password come back as `AccountStatus.error_code`; wrong-state calls raise `TelegramAccountError('telegram_login_expired')`, no session → `telegram_not_authorized`, bad accept token → `telegram_login_expired` with `details.reason`, unknown/0 hash on terminate → `telegram_authorization_not_found`; missing remote messages raise `StorageUnavailableError("telegram")`; text > 4096, caption > 1024, document > 2000 MiB raise `ValidationFailedError`; `list_chats` puts Saved Messages first and hides every channel with a Bento marker (vaults and shared spaces, owned or not); `list_media` newest first with `before_message_id`; `wait_for_activity` fires for anything newer than the last listing.

**Contract additions**

- `bento-domain/src/vault.rs`: `channel_about()`, `parse_channel_marker()`, `VaultChannelCandidate`, `discover_vault_layouts()` (shared discovery rules; vault ids match `vlt_[0-9A-Za-z_-]+`).
- `bento-domain/src/sync.rs`: `SyncMessageKind.from_text()` — plaintext Sync messages must be JSON objects with a string `bento` key (`"vault-header"` → header, any other value → pairing). Fallback pairing messages therefore carry `"bento": "pair_request" | "pair_offer" | "pair_reveal" | "pair_grant"`.
- `bento-domain/src/storage.rs`: `StorageBackend.FAKE` names the configured backend only; blob refs written through the fake still use `TELEGRAM`. `BlobPart.from_remote(index, RemotePart)` / `BlobPart.remote()`.
- `bento-adapters/src/repositories/devices.rs`: `SQLiteDeviceRepository`. `bento-adapters/src/media/catalog.rs`: persists parts/epoch/format, `get(blob_id)`.
- Settings: env aliases `BENTO_<KEY>`; backup policy settings apply **live** (read them live); `inbox_keep_hours`, `trash_retention_days` restart the worker.

**Device ↔ Telegram authorization matching**

A session cannot learn its own authorization hash (current = 0). Every Bento client therefore connects with `device_model = "Bento (<last 6 chars of device_id>)"`; to close another device's session, list authorizations and match `device_model` against the target device id suffix. The guest's hash is also available to the host from `AcceptedLogin.authorization_hash`. The fake cloud records the `device_model` each instance announces.

## Residual risks (documented, accepted)

An independent security review covered crypto, key store, pairing, relay and IPC; every high/medium finding was fixed
(see the architecture doc's hardened rules). What remains:

- Emoji comparison (SAS) relies on the user; a careless confirmation can admit an attacker in the fallback flow.
- A device that is still active can register a ghost device before its removal; mitigated by the new-device review prompt and selective removal, not prevented.
- Anyone with the account session can deny service (delete/edit channel messages, answer pairing requests first); confidentiality is preserved.
- Concurrent key rotations by two devices can diverge; rare (manual removals on two devices at once).
- An external audit of the crypto and pairing protocols is pending before 1.0.

**Maintainer actions**: [`dev/launch-checklist.md`](../dev/launch-checklist.md). **Deferred features**: [`product/telegram-first-experience.md`](../product/telegram-first-experience.md) § Deferred.
