# Threat model

Describes Bento 0.7.x, where [shared spaces](#shared-spaces) are in beta.
Formats and protocols are specified in [`docs/architecture/telegram-first.md`](../architecture/telegram-first.md).
The user-facing summary is [privacy and security](../user/en/privacy-and-security.md). Bento has **not** had an
external security audit; one is planned before 1.0 ([ROADMAP](../../ROADMAP.md)).

## What Bento is, in one paragraph

Bento keeps your files in private channels of your own Telegram account. Before anything leaves a device, Bento
encrypts it there. Each device (desktop, Android, CLI) is an independent Telegram session with a local SQLite
library. Devices replicate through an encrypted log in a Telegram channel. Bento runs no servers that hold user
data. The hosted components are a pairing relay, which joins two devices for a few minutes while one is added and,
for phone sign-in, keeps the push addresses of the devices that asked for it, and a
receiver of usage statistics: content-free counters and size ranges under a random pseudonym, unencrypted beyond
HTTPS, which the user can turn off ([field list](../user/en/telemetry.md)). Whoever runs or breaks into that receiver
learns how much a pseudonymous installation uses each feature, never files, names, keys or the Telegram account.

## Assets

| Asset | Where it lives |
|---|---|
| File contents (originals, thumbnails, previews) | Local blob store; Telegram "Bento · Archivos" (encrypted) |
| Library metadata (names, folders, albums, MIME, dates, EXIF, GPS, favorites, OCR text, embeddings) | Local SQLite; Telegram "Bento · Sync" (encrypted batches and snapshots) |
| Vault keyring (one random 256-bit master key per epoch) | Each device's key store; Telegram header, wrapped by the recovery code; per-device grants |
| Device identity (X25519 private key) | Each device's key store |
| Telegram session (MTProto authorization for the **whole** account) | Each device's key store |
| Device wrapping key (unlocks the key store) | OS secret store (Keychain, DPAPI, Secret Service/KWallet, Android Keystore), or a 0600 file, optionally sealed with a passphrase (Argon2id) |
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
- Shared spaces: every change also carries a strict Ed25519 signature of its author, inside the encryption.
- Libraries: the RustCrypto crates (`aes-gcm`, `hkdf`, `hmac`, `sha2`, `subtle`), `x25519-dalek`, `ed25519-dalek` and `spake2`,
  the same build on desktop, CLI and Android.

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

**Keeps, for phone sign-in ("Entrar con mi teléfono"):** mailboxes addressed by a 16-bit bucket of the hashed phone
number, which many accounts share. A device that can be asked registers there a random device id, the SHA-256 of its
mailbox secret and a push address (an FCM token or a UnifiedPush endpoint); the registration lasts 30 days after its
last renewal and is deleted when the device turns phone sign-in off or the address stops working. A new device
leaves a request sealed under a key derived from the full phone number, which lasts 10 minutes. The relay learns the
bucket, request times and push addresses, never the phone number or the device name in clear
([pairing relay contract](../api/pairing-relay-contract.md#phone-mailboxes)). It can withhold requests or send
empty wake-ups; a wake-up carries no request, bucket or name. A request only reaches a device that knows the number,
and approving it still needs the number shown on the new device, typed on an existing one.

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

Generating a new kit rotates the keys, as removing a device does but with nobody removed: a new vault key epoch is
granted to every active device, this person's member keys are renewed in every shared space, and the new header is
wrapped by the new code only. The old code still opens a copy of an old header that survived (deletion is best
effort), but that copy holds only the old epochs: nothing written after the new kit. Old data is not re-encrypted, so
a kit exposed together with account access still reveals what was stored before it was replaced.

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
| Headless (`bento-sidecar api`, `make up` / Docker Compose) without `BENTO_API_TOKEN` | `HOST` (default `127.0.0.1`; Compose sets `0.0.0.0` inside the container and publishes on `127.0.0.1` only) | None |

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

## Shared spaces

Shared spaces are on by default; `BENTO_SPACES_ENABLED=false` turns them off. This section describes them as
implemented. Until someone creates or joins one, nothing about them is posted to Telegram.

A shared space is a library that several people use, each with their own Telegram account and their own Bento. It
has two private channels, separate from everyone's personal vault, and its own keys. Every person has a signing key
and an encryption key per space. The person who creates the space is its organizer. The format is in
[shared spaces](../architecture/shared-spaces.md).

Being in a shared space never gives access to anyone's personal vault or to their other spaces.

### What Bento guarantees

- Telegram and people outside the space cannot read its content.
- Every change is signed by the person who made it, and every device checks the signature and that person's rights.
  The app is not trusted to have hidden a button.
- Only the organizer adds or removes people, renames or deletes the space, and publishes its snapshots.
- Only the person who added an item, or the organizer, can delete it for good. Items stay in the trash for the
  retention time, counted from when each device saw them there, whatever date the change claims.
- What other people send never chooses which Telegram messages your account reads or deletes: a file's pieces are only
  looked for in the Files channel of its own space, and only the documents that very file uploaded are deleted.
- Ids, numbers, dates and lists that other devices send are checked before they are stored. A value that makes no sense
  is dropped; it does not stop the others, a listing or a purge.
- After a removal, new content uses keys that the removed person does not get.

### 10. A current member acting maliciously

They can read, copy and leak everything in the space. They can rename, move and send to the trash anything, and
replace the preview, thumbnail or recognised text of someone else's item; Bento does not show who replaced those. They
cannot replace the original of somebody else's item, put a file of theirs under it or delete it for good. What they
add themselves may not be the file its fingerprint says; Bento finds out when it reads the whole file, not while a large
video plays. So a file of yours never goes on the word of someone else: moving it into the space reads their copy first,
and freeing up space on the phone does not count it. A *copy* into the space does not read theirs, and says it is there.
They can fill the space with junk: there is
no quota per person. They can keep things in the trash longer than the retention time, and give what they add a false
date so that it is not told as new. **Mitigations:** the trash, the notice about bulk deletions, the name of who added
or trashed each item, and removal by the organizer. The notice counts by each device's clock, so a device that was off
for days may tell at once what was trashed over them.

With a modified app they can also make the space stop syncing for other people. Devices notice, keep what they already
have, and wait: usually until the organizer uses **Repair access** in People, which renews everyone's keys and may
remove the member whose app caused it. What was added with a missing key is lost if nobody recovers it. This stops
the space, not anybody's own library or their other spaces
([what devices do](../architecture/shared-spaces.md#stage-34-implementation-notes)).

### 11. A removed member

They keep what their devices downloaded and the old keys. Old content is not encrypted again; what protects it is
that Telegram no longer lets them into the channels. If Telegram gave them the old messages, they could read them.
Telegram together with a removed member might also present changes signed before the removal to a device that is
still downloading the space for the first time.

### 12. Someone who has an invitation link

The link is a secret, valid for 7 days and for one person. It does not open the space: the organizer has to admit
the Telegram account, whose name and photo can be imitated. A current member who has the link can introduce their
own keys in the guest's name, so that the invitation goes to the wrong keys or is spoiled. Telegram can substitute
the guest's keys if it can read the link, for example because it was sent in a Telegram chat. **Comparing the
safety emojis detects both.** It is optional for someone new and required to give a member new keys.

### 13. Telegram, for a shared space

It knows which accounts share a space, and the sizes and times of what they post. It can withhold or delete
messages. It cannot read content, sign as a member or change roles. If the organizer's account is deleted or banned,
the space ends for everyone.

### 14. A stolen or hostile device of a member

Until it is removed it can do whatever that person can. Removing it changes that person's keys in every shared
space. If it is hostile and still has its Telegram session, it can race that change and take over the membership;
the organizer then has to remove that person, whose account cannot come back to the same space.

### 15. A malicious organizer

There is no protection inside a space against its organizer: **join only the spaces of someone you trust**. They manage
its members and keys, so they decide who can read everything in it, including what was added before that person came
in. They can remove anyone, rename or replace what others added, delete it for good, and end the space for everyone.
New devices start from a snapshot that only the organizer signs, and take from it what the space holds and who added
it. The role cannot be passed to anybody else.

They cannot reach anyone's personal vault or their other spaces, or erase what somebody already copied to their own
space or saved outside Bento. **Mitigation:** keep in your own space a copy of what you do not want to lose.

### What the safety emojis show

The ten emojis come from two people's signing keys in that space: the one your device holds for you and the one it has
for the other person. If both see the same ones, in the same order, nobody put other keys in between, not even the
organizer.

They do **not** show:

- that the person, or the app they use, behaves well, or that their devices are not stolen;
- who they are, unless you compare in person or on a call where you recognise them;
- anything about the other people in the space: each pair compares its own.

The verified mark stays on the device where you compared. If that person's keys change, the mark goes and Bento asks
you to compare again.

### Limits to know

- A person's recovery kit and their Telegram account together open every shared space they belong to.
- If the organizer loses every device and the kit, nobody can invite or remove people. Ownership cannot be
  transferred.
- When a space ends, Bento deletes its keys, items and cached files from the members' devices. Only what somebody
  copied to their own space or downloaded stays.
- Emptying the trash by hand deletes at once whatever that person may delete, however recently it got there.
- Messages Bento may not or does not dare to delete can stay in the space's channel, encrypted.
- Shared spaces have had an internal code review, not an external audit.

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
3. Sync has no hash chain, so Telegram or any account session can drop messages undetected (denial of service and
   rollback of recent changes, not disclosure).
4. Approving a device grants it a full Telegram account session. Pairing is vulnerable to "scan my code" social
   engineering, and in the fallback flow to careless emoji confirmation.
5. Headless and file-mode installs keep the wrapping key next to the data unless the person sets a passphrase
   (`bento key protect`, [#155](https://github.com/invrnt/bento/issues/155)). Without one, backups of the data folder
   are sensitive; with one, the daemon cannot start unattended after a reboot unless the passphrase is in a file
   (`BENTO_KEY_PASSPHRASE_FILE`), which then needs the same care.
6. Availability depends entirely on Telegram: no SLA, possible bans, possible revocation of the API id, and account
   deletion after inactivity.
7. Desktop builds for Windows and macOS are not code-signed yet; verify them with the signed `SHA256SUMS`.
8. No external audit yet.
9. The library and the local blob cache are not encrypted by Bento; at-rest protection relies on disk encryption
   (adversary 4).
10. The headless API without `BENTO_API_TOKEN` trusts every local process and OS user (adversary 9).

## Reporting

Private vulnerability reporting on GitHub (see [SECURITY.md](../../SECURITY.md)).
