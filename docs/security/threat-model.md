# Threat model

Describes Bento 0.1.x as implemented on `main` (2026-12-07).
Formats and protocols are specified in [`docs/architecture/telegram-first.md`](../architecture/telegram-first.md).
The user-facing summary is [privacy and security](../user/en/privacy-and-security.md). Bento has **not** had an
external security audit; one is planned before 1.0 ([ROADMAP](../../ROADMAP.md)).

## What Bento is, in one paragraph

Bento keeps your files in private channels of your own Telegram account. Before anything leaves a device, Bento
encrypts it there. Each device (desktop, Android, CLI) is an independent Telegram session with a local SQLite
library. Devices replicate through an encrypted log in a Telegram channel. Bento runs no servers that hold user
data. The only hosted component is a stateless pairing relay, used for a few minutes while a device is added.

## Assets

| Asset | Where it lives |
|---|---|
| File contents (originals, thumbnails, previews) | Local blob store; Telegram "Bento · Archivos" (encrypted) |
| Library metadata (names, folders, albums, MIME, dates, EXIF, GPS, favorites, OCR text, embeddings) | Local SQLite; Telegram "Bento · Sync" (encrypted batches and snapshots) |
| Vault keyring (one random 256-bit master key per epoch) | Each device's key store; Telegram header, wrapped by the recovery code; per-device grants |
| Device identity (X25519 private key) | Each device's key store |
| Telegram session (MTProto authorization for the **whole** account) | Each device's key store |
| Device wrapping key (unlocks the key store) | OS secret store (Keychain, DPAPI, Secret Service/KWallet, Android Keystore), or a 0600 file |
| Recovery code (160 bits) | Only with the person, on paper or in a password manager. Never stored on devices |
| Pairing code (20-bit room name + 40-bit secret) | Shown on screen for at most 10 minutes |

## Cryptography summary

- Vault subkeys: `HKDF-SHA256(VMK_epoch, salt = vault_id, info = "bento/v1/<purpose>")`.
- Files: segmented AES-256-GCM (STREAM). Each file has its own key from a random 16-byte salt, 1 MiB segments, and
  a nonce made of a random prefix, the segment index and a last-segment flag, with the header as AAD. Reordering,
  truncation and extension are detected. Every synced blob reference pins a hash of its ciphertext header, so one
  valid ciphertext cannot be swapped for another.
- Sync batches, snapshots: AES-256-GCM envelopes with the purpose and epoch authenticated.
- Header: plaintext JSON, HMAC-SHA256 under a header-MAC subkey.
- Recovery: the keyring is AES-256-GCM-wrapped under `HKDF(160-bit secret)`. No password KDF is needed because
  there is no low-entropy secret.
- Device grants: an ephemeral X25519 sealed box to each device, authenticated with a static-static X25519 HMAC from
  the sending device.
- Pairing: SPAKE2 over the 40-bit secret, key confirmation, then AES-256-GCM with counter nonces, plus a 24-bit
  emoji SAS. The fallback through the Sync channel uses commit-then-reveal X25519 and a mandatory SAS confirmation
  on the new device.
- Libraries: pyca/`cryptography` and `spake2`. Android currently uses an older `cryptography` (42.0.8).

## Adversaries

### 1. Telegram (the operator, or anyone who compromises its servers)

**Can see:**

- That you use Bento: channel titles, descriptions, the chat folder.
- Your phone number and account, as for any Telegram use.
- Each Bento device's session: device model `Bento (<id suffix>)`, OS version, IP address.
- The time and **exact size** of every encrypted upload and download. The ciphertext size gives the plaintext size
  exactly; there is no padding.
- The per-photo pattern of original, thumbnail and preview, which reveals roughly how many photos, videos and
  documents you have and when you take photos.
- The plaintext vault header: vault id, creation time, channel layout, number of key rotations, the wrapped
  keyring, and snapshot message ids.
- Fallback pairing requests: device name, platform and public key.
- Anything you choose to send unencrypted: "Share via Telegram", and the inbox until it is imported.

**Cannot see:** file contents, file and folder names, MIME types, dates, EXIF, GPS, albums, favorites, OCR text,
embeddings, searches.

**Can do:**

- Delete or withhold your data, restrict or ban your account, or revoke Bento's API id. Bento cannot prevent or
  repair any of this.
- Silently drop individual sync messages. Omission and rollback of recent changes are **not detected**; edits are.
- Serve different ciphertext. This is detected by GCM tags, the pinned header hashes and the snapshot digests.

### 2. Network attacker

Sees TLS or MTProto-encrypted traffic to Telegram and Cloudflare, with sizes and timing as above. Gains nothing
beyond what Telegram sees. The pairing secret travels only in the URL fragment or through the user's eyes; the
relay connection carries only the 4-character room name.

### 3. Pairing relay operator (Bento's Cloudflare Worker, or Cloudflare)

**Sees:** both devices' IP addresses, the 4-character room name, timing, and the number and size of frames. It
stores nothing beyond room state, which expires within 10 minutes. It logs only event names, counts and error
codes.

**Cannot:** read pairing messages, learn the 40-bit secret, or impersonate a device. An active attacker gets one
online guess per code (2^-40), and a failed guess burns the code.

**Can:** refuse service. The fallback through the Sync channel still works. The relay can be self-hosted
(`BENTO_RELAY_URL`) or disabled.

### 4. Stolen or lost device

**What Bento encrypts at rest:** only the key store, `<data_dir>/secure/*.bin`: the vault keyring, the device
identity and the Telegram session, each AES-256-GCM-wrapped under the device wrapping key. With an OS secret store,
that key is held by the OS store or the Android Keystore, so a powered-off disk image does not yield the vault keys
or the Telegram session.

**What Bento does not encrypt at rest:** the SQLite library (a plain `sqlite:///` file) and the local blob store
(blobs are cached unencrypted). Anyone who can read the data folder sees file and folder names, albums, dates,
EXIF and GPS, OCR text, embeddings, thumbnails, previews and every cached or offline original. That data is
protected only by OS file permissions and by full-disk encryption (FileVault, BitLocker, LUKS, Android file-based
encryption). Without disk encryption, a stolen powered-off laptop exposes the library even though the keys stay
wrapped.

**Unlocked, or file mode:** Bento has no desktop app password. The local library (names, thumbnails, cached
originals) is readable by the logged-in user, and while Bento runs, by anything that can call its local API
(adversary 9). In file mode (headless CLI, Linux without a keyring), the wrapping
key is a file next to the data, so the disk or a backup of it yields the vault keys **and a full Telegram session**.
Android has an optional biometric/PIN app lock.

**Response:** remove the device from another device. See adversary 6 for what that does and does not achieve.

### 5. Stolen Telegram session (from any client: Bento, the official apps, or a phished QR login)

**Gets:** the whole Telegram account. It can delete or corrupt Bento's channels (denial of service), read the
plaintext header and see the metadata listed under Telegram.

**Does not get:** the vault keys. They exist in Telegram only wrapped by the recovery code or sealed to device
keys.

**Combined with the recovery kit:** full access to every file, and the ability to enrol a device that will receive
future key grants (see adversary 8).

### 6. Malicious removed device

Removal does three things: it marks the device removed; it tries to end its Telegram session; and it rotates to a
new key epoch, granted only to the remaining devices, with a new recovery code.

- **Protected:** everything uploaded after the rotation. Other devices reject batches, snapshots and headers that
  are sealed with an old epoch and posted after the rotation.
- **Not protected:**
  - Everything uploaded **before** removal. Old data is not re-encrypted, and the removed device keeps the old keys.
    If it still has a Telegram session, it can download and decrypt all of it.
  - Ending its session is best effort. Telegram refuses when the removing session is less than 24 hours old, and the
    session is matched using identifiers the device itself reported, so a hostile device can keep its session.
  - Anything the device already downloaded.
  - While it keeps a session, it can delete or edit channel messages. Edits are detected and rejected; deletions are
    a denial of service.
- **Advice:** after removing a device, check Telegram › Settings › Devices and end any session you do not recognise.

### 7. Someone with the recovery kit (and nothing else)

They get nothing without access to your Telegram account: the kit only unwraps a copy of the keyring that lives
in Telegram. With account access, they get everything.

Generating a new kit makes the old code useless only once the old header message is gone. Deletion is best effort,
and the keys themselves are **not** rotated by a new kit. If a kit may have been exposed together with account
access, rotating keys (today: by removing a device) is the stronger response.

### 8. A current device or key holder acting maliciously

Any holder of the current keys can add device rows through sync, and those devices then receive future grants.
Mitigations: a new-device review prompt, and the option to exclude unknown devices when rotating.

### 9. Another process, user or host that can reach the local API

The API listens on HTTP. Its protection depends on how it was started:

| Mode | Bind | Authentication |
|---|---|---|
| Desktop app | Loopback, OS-chosen port (anything else is refused) | Per-launch bearer token and the exact renderer `Origin` (`DesktopSecurityMiddleware`); the CLI uses a separate per-launch token |
| CLI daemon (`bento daemon`) | Loopback, OS-chosen port (`api --ephemeral`) | Per-run `BENTO_API_TOKEN` bearer token |
| Android | Loopback, OS-chosen port | Per-start bearer token; responses carry an `X-Bento-Proof` signature |
| Headless (`python -m bento.interfaces.http.main`, `uvicorn`, `make up` / Docker Compose) without `BENTO_API_TOKEN` | `HOST` (default `127.0.0.1`; Compose sets `0.0.0.0` inside the container and publishes on `127.0.0.1` only) | None |

In the last mode, `LocalRequestGuard` only checks that `Host` is a loopback name (or one listed in
`BENTO_ALLOWED_HOSTS`) and that unsafe methods carry `X-Bento-Client: web`. That stops web pages (DNS rebinding,
cross-site forms and `no-cors` requests: a page can only add the header through a CORS preflight, and CORS trusts
only `http://127.0.0.1:<WEB_PORT>` and `http://localhost:<WEB_PORT>`). It does **not** stop a local program or
another OS user on the same machine: both headers are trivial to send. They can browse and download the library,
change or delete it, and drive the Telegram account through Bento (share, import, log out). A non-loopback `HOST`
is not refused in this mode, so binding `0.0.0.0` outside a container exposes the same API to the network.

**Mitigation:** set `BENTO_API_TOKEN` (at least 32 characters, for example `openssl rand -base64 32`). Every HTTP
and WebSocket request then needs `Authorization: Bearer <token>` (`401 api_token_required` otherwise). The CLI
sends it when `BENTO_API_TOKEN` is set next to `--api-url` / `BENTO_API_URL`. The browser web client does **not**
send a bearer token, so a token-protected headless API cannot be used from the browser UI; use the desktop app for
a UI, and the plain headless mode only on a single-user machine you trust. Keep `HOST` on loopback.

## Out of scope

- Malware running as the same OS user, or a rooted or jailbroken device. It can read the key store through the OS
  secret store like Bento does.
- Physical access to an unlocked device.
- Vulnerabilities in Telegram, Cloudflare, GitHub or the OS, unless Bento uses them unsafely.
- Traffic analysis beyond what is described above.

## Known limitations

1. File sizes and upload timing are visible to Telegram; there is no padding.
2. Key rotation does not re-encrypt old data. Removed devices keep read access to everything uploaded before their
   removal, as long as they can reach the account.
3. A new recovery code does not rotate vault keys ([#153](https://github.com/invrnt/bento/issues/153)).
4. Sync has no hash chain, so Telegram or any account session can drop messages undetected (denial of service and
   rollback of recent changes, not disclosure).
5. Approving a device grants it a full Telegram account session. Pairing is vulnerable to "scan my code" social
   engineering, and in the fallback flow to careless emoji confirmation.
6. Headless and file-mode installs keep the wrapping key next to the data. Backups of the data folder are sensitive
   ([#155](https://github.com/invrnt/bento/issues/155)).
7. Availability depends entirely on Telegram: no SLA, possible bans, possible revocation of the API id, and account
   deletion after inactivity.
8. Desktop builds for Windows and macOS are not code-signed yet; verify them with the signed `SHA256SUMS`.
9. Android uses an older `cryptography` build than desktop.
10. No external audit yet.
11. The library and the local blob cache are not encrypted by Bento; at-rest protection relies on disk encryption
    (adversary 4).
12. The headless API without `BENTO_API_TOKEN` trusts every local process and OS user (adversary 9).
13. Confirming a saved recovery kit only asks for its last group, so a kit copied with mistakes can pass the check
    ([#154](https://github.com/invrnt/bento/issues/154)).

## Reporting

Private vulnerability reporting on GitHub (see [SECURITY.md](../../SECURITY.md)).
