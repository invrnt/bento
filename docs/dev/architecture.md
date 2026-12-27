# Architecture overview

Bento is a modular monolith: one Rust engine process serves the HTTP API and runs the worker loops. The user’s own Telegram account (MTProto) is both the encrypted blob store and the replication log between devices; each device keeps a local SQLite replica as its source of truth for reads. The only hosted components are the pairing relay (which keeps nothing but sealed phone sign-in requests for 10 minutes and push addresses) and the receiver of the engine's pseudonymous usage statistics (a Pages Function on the site, see [docs/user/en/telemetry.md](../user/en/telemetry.md)).

```txt
Electron main ──► engine sidecar (bento-sidecar: axum API + worker tasks) ─┬─► MTProto client (grammers)
                                                                          └─► local SQLite + data dir
engine ──► pairing relay (wss, optional, only during pairing)
Browser ──► public site (static, /join hands codes to bento://)
```

## Repository layout

| Path | What it is |
|---|---|
| `apps/engine` | The Rust engine, one Cargo workspace for the API, the worker and the CLI: `bento-domain ← bento-ports ← bento-application`, `bento-ports ← bento-adapters`, `bento-infrastructure` (composition root), and the entry crates `bento-http` (axum), `bento-worker`, `bento-cli` (`bento`, `bento-sidecar`) and `bento-ffi` (Android, uniffi). `bento-ocr` is the desktop OCR addon. |
| `apps/android` | Kotlin + Compose app embedding the engine through `bento-ffi` ([Android](android.md)). |
| `apps/web` | React + Vite renderer used by the browser mode and packaged into the desktop app. |
| `apps/desktop` | Electron host: secure window, engine sidecar supervision, tray, deep links, updates, key provisioning. |
| `apps/relay` | Cloudflare Worker + SQLite-backed Durable Objects: relays opaque pairing frames and holds phone sign-in mailboxes with push wake-ups. |
| `apps/site` | Static public website on Cloudflare Pages, including the `/join` handoff page. |
| `docs/` | Binding contracts (architecture, API, product, testing), design records, user guides, legal and desktop docs, and these developer docs. |

## Storage backends

`STORAGE_BACKEND` selects where blobs and the sync log live:

- `local`: device only. No Telegram, no sync, no pairing. Change capture is disabled so local users pay nothing.
- `telegram`: MTProto vault in three private channels of the user’s account (`Bento · Archivos`, `Bento · Sync`, `Bento · Bandeja`). Requires `BENTO_TELEGRAM_API_ID`/`BENTO_TELEGRAM_API_HASH`.
- `fake`: a filesystem simulation of the Telegram cloud for development, demos and multi-process tests (`BENTO_FAKE_TELEGRAM_DIR`). Rejected when `ENVIRONMENT=production` and never selectable in packaged release builds.

## Key ideas

- **Everything that leaves a device is encrypted.** Blobs use a streaming AES-256-GCM format (1 MiB segments) keyed from a per-vault keyring; sync batches, snapshots and device records are sealed envelopes. Telegram learns sizes and timing only.
- **Secrets never cross the renderer or HTTP.** The Telegram session, keyring and device identity live in a key store wrapped by a device key (Electron `safeStorage` on desktop, `BENTO_DEVICE_WRAPPING_KEY` or a `0600` file headless).
- **The local API needs a bearer token, except in plain headless runs.** Desktop, the CLI daemon and Android bind loopback with a per-run bearer token. Plain headless runs (`make up`, `bento-sidecar api`) have no authentication unless `BENTO_API_TOKEN` is set; see the [threat model](../security/threat-model.md), adversary 9.
- **The library is not encrypted by Bento at rest.** SQLite and the local blob cache rely on OS permissions and disk encryption; only the key store is wrapped.
- **Sync** is last-writer-wins per field with hybrid logical clocks, batched to the Sync channel, with periodic encrypted snapshots for bootstrapping new devices.
- **Pairing** uses SPAKE2 over the relay (or the Sync channel as fallback), a 4-emoji SAS, and seals the keyring to the new device’s X25519 key. Removing a device rotates keys and issues a new recovery code.

## Maintained contracts

- [System overview](../architecture/system-overview.md)
- [Telegram-first architecture](../architecture/telegram-first.md): vault layout, cryptography, sync, pairing, devices, inbox
- [Telegram-first HTTP endpoints](../api/telegram-first-endpoints.md)
- [Pairing relay contract](../api/pairing-relay-contract.md)
- [Telegram-first product experience](../product/telegram-first-experience.md)
- [Desktop runtime and settings](../architecture/desktop-runtime-settings.md)
- [Brand and design language](../design-system/brand.md)
- [Critical journeys](../testing/critical-journeys.md)
- [Telegram-first design record](../design/telegram-first.md)
