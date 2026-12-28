# Pairing Relay Contract

`apps/relay` is a Cloudflare Worker with two Durable Object classes, both SQLite-backed so they run on the Workers Free plan. `PairingRoom` relays opaque binary frames between exactly two Bento devices for a short time; it never stores, parses, or logs frame contents. `PhoneMailbox` (§ Phone mailboxes) holds sealed "sign in with my phone" requests for 10 minutes and the push addresses of the devices that want to hear about them.

## Endpoints

- `GET /v1/health` → `200 {"ok": true, "version": "<semver>"}`.
- `GET /v1/rooms/{nameplate}?role=host|guest[&mode=open|join]` with `Upgrade: websocket` → WebSocket.
- `/v1/mailboxes/{bucket}/…` → § Phone mailboxes. Any other path → `404`. Non-upgrade request to a room → `426`.

`nameplate` matches `^[0-9A-HJKMNP-TV-Z]{4}$` (Crockford Base32, upper case). The Worker routes to the Durable Object `idFromName("room:" + nameplate)`.

## Room lifecycle

`mode` says whether the connection opens the room (`open`) or joins it (`join`). It defaults to `open` for `role=host` and `join` for `role=guest`, the default relay flow (host shows the code). `role=guest&mode=open` / `role=host&mode=join` is the reverse flow: the new device shows the code and an existing device scans it. The SPAKE2 roles never change; only who opens the room does. Any other `mode` value → `400`.

1. The opener must connect first. If the room is open, was used in the last 10 minutes, or the nameplate's connection budget is spent (§ Limits and abuse) → `nameplate_taken`.
2. A joiner connecting to a room that is not open, or whose opener has the same role as the joiner (a host joining a host's room, a guest joining a guest's room) → `room_not_found`. A third connection → `room_full`.
3. The room expires 10 minutes after the opener connects (Durable Object alarm). Expiry sends `{"type":"closed","reason":"expired"}` and closes both sockets with code `4000`.
4. When either side sends `{"type":"close"}` or disconnects after the peer joined, the other side receives `{"type":"peer_left"}` and the room is burned (cannot be reused until expiry).
5. Room state is cleared after expiry/burn. The nameplate's attempt counter (`{started_at, count}`, no client data) stays until its 10-minute window ends, when the alarm deletes it and nothing persists.

## Frames

Server → client (text, JSON):

- `{"type":"welcome","role":"host|guest","expires_at":"ISO"}`
- `{"type":"peer_joined"}` sent to the opener when the joiner connects, and to the joiner immediately after `welcome`.
- `{"type":"peer_left"}`
- `{"type":"error","code":"nameplate_taken|room_not_found|room_full|expired|rate_limited|message_too_large|protocol"}` followed by close `4001`.
- `{"type":"closed","reason":"expired|burned"}`

Client → server:

- Binary frames are forwarded verbatim to the peer. Max 64 KiB per frame, max 128 frames per side per room. Binary frames before the peer joined are rejected with `protocol`.
- Text frame `{"type":"close"}` burns the room.
- Any other text frame → `protocol`.

## Limits and abuse

- Use the WebSocket Hibernation API (`ctx.acceptWebSocket`, `serializeAttachment`) so idle rooms are not billed for duration.
- Rate limit per client (hashed, never stored raw): 20 room connections per minute using the Workers rate limiting binding; excess returns `429` before upgrade. The key is the IPv4 address, or the IPv6 `/64` prefix (one subscriber usually controls a whole `/64`); IPv4-mapped IPv6 counts as IPv4, malformed values share one bucket.
- Per-nameplate budget, tracked in the room's Durable Object: at most 10 connection attempts (host or guest, any client, accepted or rejected) per nameplate in a fixed 10-minute window starting at the first attempt. An opener connecting while a room (live or burned) still holds the nameplate gets `nameplate_taken` without being counted: it can neither create a room nor guess a code, and counting it would let anyone who knows the nameplate spend the joiner's budget. It survives room expiry and burning, so squatting or burning cannot simply be repeated and spreading attempts over many IPs does not help. Over budget (not counted further): openers get `nameplate_taken` (clients retry with a fresh nameplate), joiners get `rate_limited`, both as an error frame followed by close `4001`.
- No authentication: security comes from SPAKE2 at the endpoints. The relay cannot decrypt or forge frames.
- Logs contain only event names, room age, frame counts, and error codes.

## Phone mailboxes

> The apps do not use mailboxes for now (`architecture/telegram-first.md` § Phone sign-in).

Used by "sign in with my phone" (`architecture/telegram-first.md` § Phone sign-in). A mailbox is addressed by a
**bucket**: the first 16 bits of `SHA-256("bento/v1/phone-mailbox/bucket\0" || phone digits)`, as 4 lower-case hex
digits. Many phone numbers share a bucket, so the relay never learns which account a request or a device belongs to.
The Worker routes to the Durable Object `idFromName("mailbox:" + bucket)` and forwards only the method, body and
`Authorization` header.

| Method | Path | Body | Response |
|---|---|---|---|
| PUT | `/v1/mailboxes/{bucket}/devices/{device}` | `{push: null \| {type: "fcm", token} \| {type: "webpush", endpoint, p256dh, auth}}` | `200 {expires_at}`. Creates or renews the registration for 30 days. `Authorization: Bearer <secret>` is required; the first PUT binds the device id to the secret (only its SHA-256 is stored), later PUTs with another secret get `403 forbidden`. `400 invalid_body`, `507 mailbox_full` past 512 devices. |
| DELETE | `/v1/mailboxes/{bucket}/devices/{device}` | – | `204`; same bearer rule. |
| POST | `/v1/mailboxes/{bucket}/requests` | `{sealed}` (base64url, 16–2048 chars) | `201 {id, expires_at}`; then every registered push address of the bucket gets a wake-up. `429 rate_limited` (`Retry-After: 600`) past 6 requests per bucket per 10 minutes, or with 16 live requests. |
| GET | `/v1/mailboxes/{bucket}/requests` | – | `200 {items: [{id, sealed, created_at, expires_at}]}`, oldest first, live requests only. |

`device` matches `^[A-Za-z0-9_-]{22,64}$` (random, 128 bits or more) and `bucket` `^[0-9a-f]{4}$`; anything else is
`404`. Requests expire after 10 minutes and registrations after 30 days (Durable Object alarm). Every mailbox call
counts against a separate rate limit of 30 per minute per hashed client (`MAILBOX_LIMITER`).

`sealed` is opaque to the relay: `base64url(nonce 12B || AES-256-GCM(key, nonce, json, aad = "bento/v1/phone-mailbox/"
|| bucket))` with `key = PBKDF2-HMAC-SHA256(phone digits, salt = "bento/v1/phone-mailbox/key", 200 000 iterations,
32 bytes)` and `json = {v: 1, code, device_name, platform}`, where `code` is the pairing code of a reverse-flow room
the new device opened.

**Wake-ups.** The payload is always `{"t":"bento_mailbox"}`: no request, bucket or device name. TTL 600 s, urgency
high. FCM goes through the HTTP v1 API with the service account in the `FCM_SERVICE_ACCOUNT` secret (FCM is skipped
without it); Web Push (UnifiedPush) is encrypted per RFC 8291 (`aes128gcm`) to the registered `p256dh`/`auth`, without
VAPID. A registration whose address is gone (FCM `404`/`400`, Web Push `404`/`410`) is deleted.

What the relay can learn: the bucket (one in 65 536), request times, and push addresses (FCM tokens or UnifiedPush
endpoints). An operator who reads storage could try every phone number of a bucket against a sealed request; the
PBKDF2 stretching and the 10-minute lifetime make that slow, and the request only holds a pairing code that still
needs the person to tap the right number on their phone.

## Inner protocol (implemented by Bento, opaque to the relay)

Binary frame = `type u8 || payload`:

- `0x01` SPAKE2 message (raw bytes from `spake2`).
- `0x02` key confirmation (32-byte HMAC).
- `0x03` application message: `AES-256-GCM(session_key_dir, nonce = 4 zero bytes || u64 BE counter, json)`; counters start at 0 per direction and must strictly increase.

Application message types are defined in `architecture/telegram-first.md` § Pairing Protocol.

## Deployment

- `wrangler.jsonc` with `compatibility_date` pinned, `durable_objects.bindings` (`PAIRING_ROOM`, `PHONE_MAILBOX`), `migrations` with `new_sqlite_classes` (`v2` adds `PhoneMailbox`), and the rate limit bindings (`ROOM_CONNECT_LIMITER`, `MAILBOX_LIMITER`).
- FCM wake-ups need a Firebase service-account key: `npx wrangler secret put FCM_SERVICE_ACCOUNT` (the whole JSON). It is a secret: never commit it or put it in CI.
- `npm run deploy` deploys; the resulting URL is configured in Bento builds as `BENTO_RELAY_URL` (e.g. `wss://bento-relay.<account>.workers.dev`).
- Tests use `@cloudflare/vitest-pool-workers`.
