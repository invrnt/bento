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

**Locked, with an OS secret store:** the library, the Telegram session and the vault keys are encrypted at rest
under the device wrapping key, which is held by the OS store or the Android Keystore. Protection is as good as the
OS login and disk encryption.

**Unlocked, or file mode:** Bento has no desktop app password. The local library (names, thumbnails, cached
originals) is readable by the logged-in user. In file mode (headless CLI, Linux without a keyring), the wrapping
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

## Reporting

Private vulnerability reporting on GitHub (see [SECURITY.md](../../SECURITY.md)).
