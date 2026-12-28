# CLI Runtime

How the `bento` CLI finds or starts a Bento instance, authenticates, and is packaged. Product behavior: `product/cli.md`. HTTP additions: `api/cli-endpoints.md`.

## Layers

- The CLI is the `bento-cli` crate of the engine workspace (`apps/engine/crates/bento-cli`) and an **interface** like `bento-http`: argument parsing, output rendering, HTTP client, local file walking/hashing, daemon supervision. Its commands must not call `bento-application`, adapters or repositories; they talk to the API over HTTP only (so they work the same against the desktop app and the daemon, and a second process never opens the SQLite DB or the Telegram session).
- The engine crates are linked for two entry points only: the profile daemon (`daemon.rs`, which hosts the API and the worker in-process) and the hidden `_sidecar` subcommand (`desktop/launcher.rs`, the same launcher as the `bento-sidecar` binary). Commands may also use `bento_adapters::process_secrets` and pure `bento_domain` helpers that have no IO. Nothing else.
- Dependencies: `clap` for parsing (driven by the command catalog), `reqwest` for HTTP with streaming uploads/downloads, `qrcode` for the terminal QR.

## Modules (`apps/engine/crates/bento-cli/src/`)

```txt
bin/bento.rs       entry point `bento`; bin/bento_sidecar.rs is the desktop sidecar binary
main.rs            dispatch; `_sidecar` hidden subcommand delegates to desktop::launcher
app.rs             global flags, command registry, dispatch, exit codes
catalog.rs         command metadata used by the clap parser, `commands --json`, and completion
completion.rs      shell completion scripts
context.rs         per-invocation state: parsed flags, output, profile, lazily resolved API
client.rs          BentoClient: base URL, bearer token, X-Bento-Client header, error mapping, retries for idempotent GETs
errors.rs          CliError(code, message, details, exit_code) + mapping from API error codes
output.rs          JSON/human renderers, tables, sizes/dates, TTY detection, progress (stderr)
i18n.rs            es/en message dictionary (CLI strings only)
paths.rs           parse/format Bento paths and `id:` refs
profiles.rs        profile directories, endpoint files, desktop endpoint discovery
target.rs          `--target` resolution (auto, desktop, daemon)
daemon.rs          start/stop/status/run of the in-process engine (API + worker tasks), service files
qr.rs              terminal QR rendering from the API's QR matrix
local_files.rs     local tree walking, filters, junk list, symlink policy, hashing
transfer.rs        upload/download engine (lookup, ensure folders, concurrent uploads, resume)
webdav/            `bento serve webdav`: path.rs (request paths, unique names, hrefs) and xml.rs (PROPFIND,
                   multistatus) are pure; library.rs reads the local API; server.rs is the axum front
desktop/           sidecar launcher (api, worker, migrate, probe), desktop-mode routes and security middleware
commands/          one module per group: account.rs, vault.rs, setup.rs, pairing.rs, devices.rs, drive.rs,
                   transfer_cmds.rs, search.rs, photos.rs, trash.rs, backup.rs, sync.rs, telegram.rs,
                   settings.rs, addons.rs, runtime.rs, agent.rs, serve.rs (shared helpers in common.rs)
commands/guide.md  packaged agent guide (`bento guide`)
```

## Profiles and data

`BENTO_HOME` overrides the CLI home; defaults:

| OS | CLI home |
|---|---|
| Linux/BSD | `${XDG_DATA_HOME:-~/.local/share}/bento-cli` |
| macOS | `~/Library/Application Support/Bento CLI` |
| Windows | `%LOCALAPPDATA%\Bento CLI` |

A profile `<home>/profiles/<name>/` (default `default`, `--profile`/`BENTO_PROFILE`) holds `data/` (the instance `DATA_DIR`, same layout as the launcher creates), `endpoint.json`, `daemon.pid`, `logs/daemon.log` (supervisor and engine `tracing` lines), `config.json` (non-secret CLI preferences such as `lang`). Directories `0700`, files `0600` on POSIX.

A profile daemon is a **separate Bento device** (its own identity, keys, and local replica) that joins the person's vault through `bento setup`/`bento join` like any other device. The device wrapping key is file-based (`data/secure/wrapping.key`, `0600`) because a headless machine has no OS keychain the backend can use; `bento doctor` reports it as a warning, as the backend doctor already does.

## Target resolution (`--target auto`)

1. `--api-url` / `BENTO_API_URL` (with `BENTO_API_TOKEN`): use as-is.
2. Desktop: if `--profile` was not given, read the desktop endpoint file; if its PID is alive and `GET /api/health` with its token succeeds → use the desktop app (same library and device the person sees).
3. Profile daemon: read `<profile>/endpoint.json`; if alive → use it.
4. Otherwise, unless `--no-start`, start the profile daemon (`daemon start`) and wait for readiness (default 60 s) → use it. Errors → exit `5`.

`--target desktop` fails (exit 5, `desktop_not_running`) instead of falling back; `--target daemon` skips step 2. `bento status` always says which target is in use.

### Desktop endpoint file

Desktop main writes `<userData>/bento-desktop/cli-endpoint.json` (`0600`, atomic temp+rename) every time the API sidecar becomes ready, and deletes it when the sidecar stops or the app quits:

```json
{
  "version": 1,
  "kind": "desktop",
  "url": "http://127.0.0.1:53211",
  "token": "<cli token>",
  "pid": 4242,
  "app_version": "0.3.0",
  "started_at": "ISO"
}
```

`pid` is the Electron main process. The token is a fresh per-launch `BENTO_DESKTOP_CLI_TOKEN` (never the renderer token). `<userData>` per OS: Linux `${XDG_CONFIG_HOME:-~/.config}/Bento`, macOS `~/Library/Application Support/Bento`, Windows `%APPDATA%\Bento`; `BENTO_DESKTOP_USER_DATA` overrides it (tests, portable installs).

### Daemon

`bento daemon run` (foreground, used by services and by `start`):

1. Ensure profile dirs; set `DATA_DIR=<profile>/data`, `BENTO_RUNTIME_MODE=headless`, `HOST=127.0.0.1`, `STORAGE_BACKEND=telegram` unless already set (env `STORAGE_BACKEND=fake` is honored for tests/demos), Telegram build credentials from the bundled build config or env. The detached daemon runs with the profile folder as their working directory, so the `.env` of the folder `bento` was called from is never read.
2. Run migrations in-process (the launcher's `migrate`).
3. Generate a per-run API token (32 bytes, urlsafe base64; kept in the process and `endpoint.json` only, never logged), build the engine services, start the HTTP server on an ephemeral loopback port and the worker loops as tokio tasks of the same process, and verify `/api/health` with the token.
4. Write `endpoint.json` `{"version":1,"kind":"daemon","url","token","pid":<supervisor pid>,"app_version","started_at","profile"}` and `daemon.pid`.
5. Supervise: restart a task that ends unexpectedly with backoff (1 s → 30 s); on SIGTERM/SIGINT/SIGHUP (Windows: Ctrl-C/Ctrl-Break) or a `stop.request` file, stop the tasks in order, delete `endpoint.json` and `daemon.pid`.

`daemon start` spawns `daemon run` detached (POSIX: new session, stdio to `logs/daemon.log`; Windows: `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`) and waits for `endpoint.json` + health. A second `run` for the same profile exits with `daemon_already_running` (PID lock). `daemon stop` signals the supervisor PID from `daemon.pid` and waits.

Desktop and a daemon must never share a data directory; the daemon refuses a `DATA_DIR` that contains a desktop `bootstrap.json` marker.

`daemon install-service` writes `~/.config/systemd/user/bento.service` (or `bento@<profile>`) with `ExecStart=<abs path to bento> daemon run --profile <p>` and prints the `systemctl --user enable --now` / `loginctl enable-linger` commands (it does not run `sudo`); macOS writes `~/Library/LaunchAgents/app.bento.cli.<profile>.plist`.

## Auth headers

Every request carries `Authorization: Bearer <token>` (when the target has one), `X-Bento-Client: web` (accepted by both guards; required by the headless guard when no token), and `User-Agent: bento-cli/<version>`. The token is never printed, logged, or included in error output; `bento api` redacts it from `--verbose` traces.

## Uploads

- Walk local inputs (files and directories), apply filters, build the plan `[(local_path, relative_dir)]` (with `--flatten`, all into `--to`).
- Hash files (SHA-256, streaming, 1 MiB chunks) with a small thread pool; `POST /assets/lookup` in batches of 500; existing contents are reported as `duplicate` with their path, without transfer.
- Ensure each destination directory once (`POST /drive/folders/ensure`), parents first, cached by relative dir.
- Upload remaining files with `--jobs` concurrent streaming multipart requests (`POST /assets/upload`, `folder_id`); retry transient failures (connection errors, 5xx, 429) 3 times with backoff; `telegram_flood_wait` is not an error for local upload (remote upload happens in the worker).
- The API accepts the file locally and the worker encrypts/uploads to Telegram in the background; `bento activity` / `bento sync status` show remote progress. `upload --wait` waits until `activity.uploads` is idle.

## Packaging and distribution

- **From source:** `cargo install --path apps/engine/crates/bento-cli --bin bento --locked` (needs libheif >= 1.17 through pkg-config; see `scripts/build-engine.sh`).
- **Standalone binary:** the Rust `bento` binary from `scripts/build-engine.sh --out DIR` (`cargo build --release -p bento-cli --locked`), with the native libraries it links (libheif, libde265, optional PDFium) copied next to it; the hidden `_sidecar` subcommand runs the API and worker inside the same executable. `build-config.json` (Telegram build credentials, relay URL, public site URL) is placed next to the executable at build time, exactly like the desktop build config; the CLI exports it to the daemon environment.
- **Archives:** `bento-cli-<version>-<os>-<arch>.tar.gz` (Linux, macOS) / `.zip` (Windows), plus `bento-cli_<version>_<arch>.deb` for Debian/Ubuntu (built with `dpkg-deb`, installs to `/opt/bento-cli` with `/usr/bin/bento` symlink). `scripts/install/install.sh` installs the right archive into `~/.local/share/bento-cli/app` with a `~/.local/bin/bento` symlink after verifying `SHA256SUMS.sig` against the embedded release key (when `ssh-keygen` 8.1+ is available) and the SHA-256 checksum; `scripts/install/install.ps1` for Windows.
- **CI:** `.github/workflows/release-build.yml` (`bento-release build --only cli`, job `desktop-cli`) builds the Rust binary and
  smoke-tests (`bento --version`, daemon start/status/stop with `STORAGE_BACKEND=local`) on linux-x64, linux-arm64,
  macos-x64, macos-arm64, windows-x64; artifacts are unsigned and signed locally (`docs/dev/releasing.md`).
