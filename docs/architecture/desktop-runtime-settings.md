# Desktop Runtime And Editable Settings

## Decision

Use Electron as the desktop host because the existing React/Vite renderer can be reused and the main process can supervise the Python API and worker without moving business rules into JavaScript. Package Windows, macOS, and Linux artifacts with Electron Forge (`apps/desktop/forge.config.cjs`). Bundle the Python backend as platform-specific sidecars from the existing `bento` package.

Docker Compose remains supported for development and headless installs. A desktop user must not need Docker, Python, Node, or a manually edited `.env` file.

## Process Topology

```txt
Electron main
  -> BrowserWindow (compiled React renderer)
  -> FastAPI sidecar on 127.0.0.1:<ephemeral>
  -> worker sidecar using the same data directory and settings snapshot
```

### Backend engine

While the backend is ported to Rust ([rust migration](rust-migration.md)), main can run either engine behind the same
`bento-sidecar` command surface (`api [--migrate]`, `worker`, `migrate`, `probe`), readiness line and environment:

| Engine | Selected by | Processes |
| --- | --- | --- |
| `python` (default) | no setting | `api` (FastAPI) and a separate `worker` process |
| `rust` | development: `BENTO_ENGINE=rust`; packaged: `"engine": "rust"` in `resources/build-config.json` | one `api` process that runs the worker loops as tokio tasks; no `worker` process is spawned |

Packaged builds read the engine only from `build-config.json` (written by `write-build-config.mjs` from
`BENTO_ENGINE` at build time) and ignore the environment, like `BENTO_SIDECAR_PATH`. With `rust`, a settings change
whose restart plan names only `worker` restarts the API, and crash recovery has only the API to watch. In development
the Rust sidecar is the newest local Cargo build (`apps/engine/target/release/bento-sidecar`, then `target/debug/`);
main never compiles it, so build it first (`cargo build -p bento-cli` in `apps/engine`, or `scripts/build-engine.sh`).
`BENTO_SIDECAR_PATH` still overrides the executable for either engine.

Electron main is an interface/infrastructure host, not a domain layer. It may manage windows, native dialogs, secure storage, child processes, logs, restarts, and desktop updates. Product rules remain in Python application/domain modules and React renders state returned by typed contracts.

## Startup And Shutdown

1. Acquire a single-instance lock and route subsequent launches to the existing window.
2. Resolve the platform user-data directory and read only minimal bootstrap metadata: schema version, active data directory, and last-known-good settings revision.
3. Create an unguessable per-launch API token (a fresh one for every API process) and spawn API first, passing the token only in that process's environment. The API binds `127.0.0.1:0` itself and reports the OS-assigned port with one stdout line, `BENTO_API_READY {"port":N}`, once it accepts connections. Main never reserves a port, never passes `--port` or the token in argv, and never sends the token anywhere before that line arrives (or after that API exits).
4. Wait for a bounded authenticated readiness check against the announced port; then spawn the worker.
5. Load the bundled renderer only after API readiness. Show a native recovery window with safe diagnostics if startup fails.
6. On quit, stop accepting work, terminate sidecars gracefully with a timeout, and only then force-kill owned child processes if required.

Crashes use bounded backoff. Three failures in a short window enter recovery mode instead of a restart loop. Logs live under the platform user-data directory, are rotated, and redact settings marked secret.

## Settings Registry

Create one canonical registry in the backend. Every configurable field declares:

- stable key and legacy environment aliases;
- group, label/help i18n keys, type, default, constraints, and choices;
- whether it is secret;
- whether it is available in desktop, headless, or both;
- apply mode: `live`, `restart_worker`, `restart_services`, or `restart_app`;
- validation and optional connection-test behavior.

API, worker, doctor, `.env.example`, desktop forms, and documentation must consume or be checked against this registry. Features read configuration through the settings service, not `os.getenv`.

## Sources And Precedence

Desktop mode:

1. security/packaging policy and bootstrap arguments, including the non-secret build configuration that desktop main forwards from `resources/build-config.json` (`BENTO_RELAY_URL` → `relay_url`, `BENTO_PUBLIC_SITE_URL` → `public_site_url`; read-only, `bento.infrastructure.settings.desktop_build_policy`);
2. persisted user setting or secure-secret reference;
3. one-time imported legacy `.env` value;
4. safe default.

Headless/Docker mode:

1. explicit environment value;
2. persisted non-secret setting;
3. safe default.

The API reports each effective value's source. An environment- or policy-controlled value is read-only in the UI with an explanation. On first desktop launch, a detected `.env` can be imported deliberately; Bento never keeps silently rereading it after import. Import reports unknown keys and never echoes secret values.

## Storage And Secrets

- Runtime secrets (Telegram session, vault keyring, device keys) live in the backend key store, wrapped by
  `BENTO_DEVICE_WRAPPING_KEY` (see `desktop-bridge-telegram-first.md` and `telegram-first.md`). The desktop secret
  allowlist for settings is empty; there are no Telegram secret fields.
- Non-secret settings and their revision persist in SQLite through `SettingsRepositoryPort`.
- Secrets never appear in API responses, SQLite values, exported diagnostics, renderer storage, URLs, or logs.
- Electron main stores its own secret material (the device wrapping key) through `safeStorage` backed by the operating system and persists only encrypted payloads plus opaque references under its user-data directory.
- The backend receives required secret material only in the spawned process environment for the lifetime of that revision. A renderer cannot request the plaintext value; it sees only `configured`, `missing`, or `changed`.
- Headless mode keeps secrets environment-only unless a separately reviewed `SecretStorePort` adapter is added.
- Configuration export excludes secrets. Resetting a secret deletes its secure-store entry only after the new configuration commits successfully.

## Apply Transaction

1. Renderer submits a draft and current revision to the desktop settings bridge.
2. Electron main separates secret mutations from ordinary fields and asks the backend to validate ordinary fields plus secret presence markers, never plaintext secret echoes.
3. Optional probes test writable paths, model files, ffmpeg, and OCR before enabling dependent features.
4. Backend commits non-secret settings with optimistic concurrency and returns a restart plan.
5. Electron commits secure-secret mutations, creates a new effective snapshot, and restarts the smallest affected process group.
6. Health checks confirm the revision. Failure restores the last-known-good revision and secret references, restarts once, and shows a recovery summary.

Browser/headless UI may edit non-secret settings through the API. Secret editing and automatic process restart are desktop capabilities; headless users receive exact environment-variable guidance.

## Desktop Bridge And Security

- `contextIsolation: true`, renderer sandbox enabled, `nodeIntegration: false`.
- Preload exposes a narrow, typed `window.bento` allowlist for settings apply, folder/file pickers, lifecycle status, platform metadata, updates, preferences, deep links, navigation and PDF export (`desktop-bridge-telegram-first.md`).
- Validate every IPC payload on both sides; never expose generic filesystem, shell, process, or arbitrary IPC methods.
- Block new-window creation, external navigation, remote code, and unapproved protocols. Use a strict CSP and only bundled renderer assets.
- Sidecars bind to loopback on ephemeral ports and require the per-launch bearer token plus an expected desktop origin. Do not expose it in logs or persistent browser storage.
- At sidecar start the backend moves `BENTO_DESKTOP_API_TOKEN` and `BENTO_DEVICE_WRAPPING_KEY` out of `os.environ` into a process-private holder (`bento/adapters/process_secrets.py`); every external tool (ffmpeg, ffprobe) runs with an allowlisted environment (`PATH`, `HOME`, `LANG`, `LC_*`, `TMPDIR`/`TEMP`/`TMP`, plus `SYSTEMROOT`/`WINDIR` on Windows), from an absolute path resolved outside the current directory, in a Bento-owned working directory.
- Main redacts the per-launch tokens from its log and redacts sidecar output per complete line (overlong lines are dropped, never truncated).
- Packaged builds ignore `BENTO_SIDECAR_PATH`, reject `--remote-debugging-port`/`--remote-debugging-pipe`/`--inspect*` switches, disable DevTools, and install an application menu without reload or developer tools.
- App pages get a CSP whose `script-src` is only `bento://app/assets/` (the Vite bundle) and `worker-src 'none'`: the
  same origin proxies `/api`, which serves vault files with their stored MIME type, so `'self'` would let a stored `.js`
  run. Packaged builds set the `GrantFileProtocolExtraPrivileges` fuse to `false`; no page is ever loaded from `file://`.
- Quick Look builds PDF blobs with the type `application/pdf`, never with the type the server sent.
- `/api` proxy responses carry `X-Content-Type-Options: nosniff` and a `default-src 'none'; sandbox` CSP; redirects are never followed or handed to the renderer.
- Validate selected paths, prevent traversal, and never allow the data directory to be a filesystem root. A data-directory migration target must be owned by the current user and not world-writable.

## Packaging

- Build renderer once and consume the same typed API client in web and desktop modes.
- Build platform-specific Python sidecars in CI; never cross-compile them from another OS.
- Engine selection is a build-time option: `BENTO_ENGINE=rust npm --prefix apps/desktop run make` makes
  `build-sidecar.mjs` run `scripts/build-engine.sh --sidecar-only` (`cargo build --release -p bento-cli --locked` for
  the host) and copy the binary to `resources/sidecars/<platform>-<arch>/bento-sidecar/bento-sidecar[.exe]`, the path
  the PyInstaller bundle uses, and makes `write-build-config.mjs` record `"engine": "rust"` (`--keep-existing` fails if
  a kept file names another engine). Native libraries of the Rust engine: libheif is linked at build time
  (bento-adapters' default `heif` feature; `libheif-rs` is pinned to the libheif 1.17 API, so libheif >= 1.17 through
  pkg-config, or vcpkg on Windows). Release bundles carry their own: `scripts/build-libheif.sh --prefix DIR` builds
  pinned, checksum-verified libheif and libde265 (the only codec; no encoders, no plugins) on Linux and macOS, and
  Windows uses vcpkg's `libheif[core]:x64-windows`. `build-engine.sh --libheif-prefix DIR` (or `BENTO_LIBHEIF_PREFIX`)
  links against that prefix and copies both libraries next to the binary (`$ORIGIN`/`@loader_path` rpath, DLLs beside
  the `.exe`), then checks that nothing loads from the prefix or a package manager. Without it the binary needs a
  system libheif >= 1.17 (fine for local builds; Ubuntu 22.04 ships 1.12). PDFium is optional at run time:
  `pdfium-render` loads `libpdfium.so`/`libpdfium.dylib`/`pdfium.dll` from the executable's directory, then the
  system library path (`--pdfium FILE` or `BENTO_PDFIUM_LIBRARY` bundles one); without it PDF previews and PDF text
  extraction are skipped. pdfium-render 0.9.7 binds the PDFium 8179 API, so older builds such as pypdfium2 4.30's
  chromium/6462 fail to bind (logged as "incompatible PDFium version"). Desktop packaging (`build-sidecar.mjs`) bundles
  the pinned, checksum-verified bblanchon/pdfium-binaries chromium/8179 build (`--pdfium download`, the default unless
  `BENTO_PDFIUM_LIBRARY` names a file).
  `verify-artifacts.mjs` checks the layout: `engine` in `build-config.json` (and `BENTO_ENGINE` when set), no
  PyInstaller tree, and libheif plus libde265 next to `bento-sidecar` (`BENTO_ENGINE_SYSTEM_LIBHEIF=1` waives that).
  `release-build.yml` and `desktop-native.yml` take `-f engine=rust` ([CI](../dev/ci.md)).
- Artifacts: Windows Squirrel installer, macOS DMG and zip, Linux `.deb` and zip.
- Bundle or verify ffmpeg and required native libraries per platform. Large embedding models remain optional downloads with checksum, progress, cancellation, and resumability.
- Publish signed checksums, SBOM, provenance, and one immutable updater manifest per supported platform/architecture. macOS and Windows code signing is not in place yet ([#67](https://github.com/invrnt/bento/issues/67)). A remote update check reads metadata only; main downloads and verifies exact HTTPS assets by hash/size before serving any Squirrel feed from loopback. Installation is explicit and fails closed on signature, schema, target, hash, size, or feed mismatch.
- Each per-target manifest is Ed25519-signed as `<manifest>.sig` (detached, up to four signatures for rotation). Builds embed the public key as `updatePublicKey` in `resources/build-config.json` (from `BENTO_UPDATE_PUBLIC_KEY`); with a key, a missing or invalid signature fails closed before the manifest is parsed, and without one the updater keeps hash-only checks and logs a warning once. Signing runs on a maintainer's machine during `bento-release` finalize (`apps/desktop/scripts/sign-update-manifest.mjs`, key from `BENTO_UPDATE_SIGNING_KEY_FILE`), never in GitHub Actions. Process: `docs/dev/releasing.md`; key generation and rotation: `docs/desktop/releasing.md`.

## Invariants

- A fresh desktop install opens without Docker or terminal use in local-storage mode.
- Settings can replace normal `.env` editing, with clear source and restart behavior.
- Secrets stay outside SQLite, renderer storage, diagnostics, and logs.
- Bad settings cannot strand the user; last-known-good rollback and recovery mode work.
- The same core API/worker package and web UI continue to run through Docker Compose.
