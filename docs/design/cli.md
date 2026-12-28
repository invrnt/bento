# CLI

Design note for the agent-first `bento` CLI.

## Goal

A complete, agent-first `bento` CLI for every OS that can run the backend (Debian/Ubuntu and other Linux, macOS, Windows), with zero-config setup and Stremio-like device pairing, plus headless daemon mode. Binding docs: [`product/cli.md`](../product/cli.md), [`architecture/cli-runtime.md`](../architecture/cli-runtime.md), [`api/cli-endpoints.md`](../api/cli-endpoints.md). Desktop needs Node 24 (see [`design/telegram-first.md`](telegram-first.md)).

## Key decisions

- The CLI (`bento-cli` crate, binary `bento`) talks to the local API over HTTP; headless use is authorized by `BENTO_API_TOKEN`, and the desktop app publishes a per-launch token (`BENTO_DESKTOP_CLI_TOKEN`) in `<userData>/bento-desktop/cli-endpoint.json` so the CLI can discover it.
- Path-addressed drive access through `/drive/resolve|tree|paths`, `/drive/folders/ensure` and `/assets/lookup` (also used by the Android app); `bento-sidecar api --ephemeral` for throwaway runs.
- `--json` everywhere, with NDJSON progress events on stderr for `login`, `pair --wait` and `join`; stable exit codes; `commands --json`, `guide` and `api` for agents; es/en.
- Resumable folder uploads with content-hash dedupe, recursive downloads, terminal QR, setup wizard, per-profile daemon supervisor and service files.
- Distribution: the Rust `bento` binary built by `scripts/build-engine.sh` (`apps/engine/crates/bento-cli`), `scripts/install/{install.sh,install.ps1,build_deb.sh}`; release archives and `.deb` packages are built by `.github/workflows/release-build.yml` with the desktop app (`v*` tags). User docs in `docs/user/{es,en}/cli.md`, developer notes in [`dev/cli.md`](../dev/cli.md).

## WebDAV (`bento serve webdav`)

A local, read-only WebDAV server so the library opens as a network drive in Windows Explorer, macOS Finder, GNOME
Files/KDE Dolphin and rclone. It lives in the CLI (`bento-cli/src/webdav/`) and reads the library through the same
local HTTP API as every other command, so decryption still happens in the engine and nothing new is exposed.

- **Tree.** `/Files/…` is the Drive (`GET /drive/items`, every page). `/Photos/<year>/<month>/…` is the photo timeline
  by capture date: `GET /photos/timeline/index` gives the months and each month's first cursor, and a month folder reads
  `GET /photos/timeline` from that cursor until the month ends. Files show their capture date as the modification
  date there.
- **Names.** Drive names are not unique among siblings and may contain `/`. Each listing gives every item a WebDAV
  name: `/`, `\` and control characters become `_`, and repeated names (compared without case, as Windows and macOS
  do) get ` (2)`, ` (3)`… before the extension, the oldest item keeping the plain name. A request path is resolved by
  walking listings and matching those names after NFC normalization (Finder sends NFD), never by passing the path to
  the engine, so listing and resolution always agree. Listings are cached for 5 seconds because file managers send
  bursts of PROPFINDs.
- **Protocol.** RFC 4918 class 1 (`DAV: 1`): OPTIONS (with `MS-Author-Via: DAV` for Windows), PROPFIND with Depth 0
  or 1 (a missing or `infinity` Depth gets `403` with `propfind-finite-depth`), GET and HEAD. Properties:
  `displayname`, `resourcetype`, `creationdate`, `getlastmodified` (RFC 1123), and for files `getcontentlength`,
  `getcontenttype`, `getetag` (content hash and size). A `prop` request gets unknown properties in a `404` propstat.
  hrefs are absolute paths with everything but RFC 3986 unreserved characters percent-encoded.
- **Read-only on purpose.** PUT, DELETE, MKCOL, MOVE, COPY and PROPPATCH get `403`; LOCK and UNLOCK `405`. Without
  class 2 (locking) macOS Finder mounts the share read-only, which is the honest presentation; Windows and rclone only
  read. No write path means no risk of losing data through a client's quirks. Writes (PUT into `/Files`, MKCOL, MOVE)
  are a follow-up that would need LOCK support for Finder and Office.
- **Ranges.** GET honours one `bytes` range (and `If-Range` against the ETag), validated against the known size
  (`416` otherwise; multi-range requests get the whole file), and forwards it to `GET /assets/{id}/download`. The
  engine's body is streamed through without buffering the file.
- **Security.** Binds `127.0.0.1` by default and then only accepts loopback `Host` headers (DNS-rebinding protection,
  the same check as the engine's request guard). A non-loopback `--bind` requires `--allow-remote` and turns on Basic
  auth with a random password printed once (never logged), compared in constant time. Plain HTTP, so the docs say to
  use it only on trusted networks. Path segments are percent-decoded as UTF-8; `.`/`..`, control characters and more
  than 64 segments are refused with `400`.
- **Dependencies.** axum/hyper (already in the workspace) and `roxmltree` (already in the lockfile through resvg) to
  read PROPFIND bodies; no WebDAV crate. The XML written is built by hand and escaped.

## Not verified

- `install.ps1` and the daemon on real macOS and Windows machines.
- `bento serve webdav` with the real Windows WebClient and macOS Finder (verified with curl, rclone and the protocol
  rules those clients document; Windows limits downloads through WebClient to 50 MB unless `FileSizeLimitInBytes` is
  raised).
