# Bento CLI (developer guide)

`bento` is an agent-first command-line client and headless daemon for Bento. Contracts: [`docs/product/cli.md`](../product/cli.md) (commands, JSON, exit codes), [`docs/architecture/cli-runtime.md`](../architecture/cli-runtime.md) (profiles, daemon, discovery, packaging) and [`docs/api/cli-endpoints.md`](../api/cli-endpoints.md) (HTTP additions and auth). User guide: [es](../user/es/cli.md) · [en](../user/en/cli.md).

## Architecture

- The CLI lives in the `bento-cli` crate (`apps/engine/crates/bento-cli`) and is an **interface** like `bento-http`: argument parsing (clap), rendering, a `reqwest` client, local file walking/hashing and daemon supervision. Its commands never call `bento-application`, adapters or repositories; every rule is reached over the local HTTP API, so the CLI behaves the same against the desktop app and against its own daemon, and a second process never opens the SQLite database or the Telegram session.
- The engine crates are linked only for the daemon and the hidden `_sidecar` subcommand (`src/desktop/launcher.rs`, which runs the API, worker and migrations inside the same executable); otherwise the CLI uses `bento_adapters::process_secrets` and IO-free `bento_domain` helpers (`file_io`, `APP_VERSION`).
- Output contract: `--json` (or `BENTO_JSON=1`) prints exactly one JSON document on stdout; errors are one JSON document on stderr with a stable `error.code` and the exit codes listed in the product doc. `bento commands --json` prints the command catalog; `bento guide` prints the packaged guide for automation (`src/commands/guide.md`).

## Agent guide and skill

- `bento guide` (`apps/engine/crates/bento-cli/src/commands/guide.md`) is the full guide for AI agents. It ships in the binary, so it always matches the installed version.
- `skills/bento/SKILL.md` is the [agent skill](https://agentskills.io/specification) people add with `npx skills add invrnt/bento`, which reads the default branch. Keep it short: when to use Bento, how to install and check it, and the safety rules. Details belong in `bento guide`; a change to a safety rule goes in both.

## Target resolution

`--target auto` (default) tries, in order: `--api-url`/`BENTO_API_URL` with `BENTO_API_TOKEN`; the running desktop app; the profile daemon; and finally starts the profile daemon (unless `--no-start`). `bento status` always says which target is in use.

### Desktop endpoint file

The Electron main process (`apps/desktop/src/main/cli-endpoint.ts`, wired in `index.ts`) publishes the running desktop API to local CLIs:

- `SidecarSupervisor` issues a fresh `BENTO_DESKTOP_CLI_TOKEN` (32 random bytes, base64url, same source as the renderer token) on **every** API sidecar start and passes it only through the API child's environment. It is stripped from the inherited environment of every sidecar, added to the per-launch redaction list, and never logged.
- When the API is authenticated-ready the supervisor emits `api-endpoint` `{port, cliToken}`; when the API stops, restarts or crashes it emits `api-endpoint` `null`.
- `CliEndpointFile` follows those events and writes `<userData>/bento-desktop/cli-endpoint.json` (`0600`, directory `0700`, temp file + rename, writes serialized), or deletes it. It is also deleted at startup (stale file from a crash) and on quit after the sidecars stop.

```json
{
  "version": 1,
  "kind": "desktop",
  "url": "http://127.0.0.1:53211",
  "token": "<cli token>",
  "pid": 4242,
  "app_version": "0.3.0",
  "started_at": "2026-11-23T10:00:00.000Z"
}
```

`pid` is the Electron main process; the CLI checks it is alive and that `GET /api/health` succeeds with the token before using the desktop. The backend's `DesktopSecurityMiddleware` accepts the CLI token only on requests **without** an `Origin` header, so a web page cannot use it. `<userData>`: Linux `${XDG_CONFIG_HOME:-~/.config}/Bento`, macOS `~/Library/Application Support/Bento`, Windows `%APPDATA%\Bento`; `BENTO_DESKTOP_USER_DATA` overrides it for the CLI (tests, portable installs).

## Profiles and the daemon

`BENTO_HOME` overrides the CLI home (Linux `${XDG_DATA_HOME:-~/.local/share}/bento-cli`, macOS `~/Library/Application Support/Bento CLI`, Windows `%LOCALAPPDATA%\Bento CLI`). Each profile (`--profile NAME`, `BENTO_PROFILE`, default `default`) is a separate Bento **device** with its own `data/` (the instance `DATA_DIR`), `endpoint.json`, `daemon.pid`, logs and `config.json`.

`bento daemon run` migrates and hosts the HTTP API and the worker loops as tokio tasks of one process (no sidecar children), with a per-run API token that lives only in that process and `endpoint.json`. It writes `endpoint.json` once `/api/health` answers, restarts a task that ends unexpectedly with backoff and stops in order on SIGTERM/SIGINT/SIGHUP or a `stop.request` file. `daemon start` runs it detached; `daemon install-service` writes a systemd user unit (Linux) or a launchd agent (macOS) and prints the enable commands without running `sudo`. A daemon refuses a data directory that belongs to the desktop app. It runs in the profile folder, so a `.env` in the caller's directory never reaches the headless settings.

Headless devices keep the device wrapping key in `data/secure/wrapping.key` (`0600`) because there is no OS keychain the backend can use; `bento doctor` reports it as a warning.

## Running from source

```sh
cd apps/engine
cargo run -p bento-cli --bin bento -- --version
cargo run -p bento-cli --bin bento -- --json commands

# Isolated profile on the fake Telegram cloud (no real account needed):
export BENTO_HOME="$PWD/../../data/dev/cli-home" STORAGE_BACKEND=fake ENVIRONMENT=local
export BENTO_FAKE_TELEGRAM_DIR="$PWD/../../data/dev/fake-telegram"
cargo run -p bento-cli --bin bento -- setup
cargo run -p bento-cli --bin bento -- upload ./some-folder --to /Inbox
cargo run -p bento-cli --bin bento -- --profile second join CODE   # a second device of the same account
```

Install it for your user: `cargo install --path apps/engine/crates/bento-cli --bin bento --locked` (needs libheif >= 1.17
through pkg-config).

## Packaging

### Standalone binary

`scripts/build-engine.sh --out DIR` builds the Rust `bento` and `bento-sidecar` binaries (`cargo build --release -p
bento-cli --locked`) and, with `--libheif-prefix` and `--pdfium`, copies the native libraries they link next to them.
`bento-release build --only cli` assembles the release bundle from that output:

```sh
# Optional: public build configuration, validated by the desktop validator (writes apps/desktop/resources/build-config.json).
# Release builds also export BENTO_TELEGRAM_API_ID/BENTO_TELEGRAM_API_HASH and pass --require-telegram.
BENTO_RELAY_URL=wss://relay.example BENTO_PUBLIC_SITE_URL=https://bento.example \
  node apps/desktop/scripts/write-build-config.mjs        # Node 24

scripts/release/bento-release build --only cli
```

- The bundle is a single `bento/` directory: the `bento` binary (`bento.exe` on Windows), its native libraries and
  `build-config.json` with only the four public build keys (`BENTO_TELEGRAM_API_ID`, `BENTO_TELEGRAM_API_HASH`,
  `BENTO_RELAY_URL`, `BENTO_PUBLIC_SITE_URL`; values are never printed). The CLI exports them to the daemon environment.
- Archives: `bento-cli-<version>-<os>-<arch>.tar.gz` (`.zip` on Windows) with that top-level `bento/` directory;
  `<os>` is `linux|macos|windows`, `<arch>` `x64|arm64`.

### Debian package

```sh
scripts/install/build_deb.sh BUNDLE_DIR 0.1.0 dist/cli-release amd64   # BUNDLE_DIR: the bento/ bundle; needs dpkg-deb
sudo apt install ./dist/cli-release/bento-cli_0.1.0_amd64.deb
```

Installs to `/opt/bento-cli` with a `/usr/bin/bento` symlink. The native libraries travel next to the binary, so the
package declares no dependencies.

### Installers

- `scripts/install/install.sh` (POSIX `sh`, Linux/macOS): detects OS/arch, downloads `bento-cli-<version>-<os>-<arch>.tar.gz`, `SHA256SUMS` and `SHA256SUMS.sig`, verifies the signature against the release key embedded in the script (a copy of `scripts/release/allowed_signers`; `scripts/release/test/installers.test.ts` fails if they drift) and then the SHA-256, installs to `~/.local/share/bento-cli/app` (or `$XDG_DATA_HOME/bento-cli/app`) by swapping the directory, symlinks `~/.local/bin/bento` and prints `bento setup` as the next step. Never uses `sudo`.
- Signature check: required whenever `ssh-keygen` supports `-Y verify` (OpenSSH 8.1+: macOS, current Linux distributions, Windows 10/11); a missing or bad `SHA256SUMS.sig` aborts before anything is installed. Without such an `ssh-keygen` the installers keep the SHA-256 check only and print a one-line note. `install-desktop.sh` does the same for Bento Desktop (not for `--local`).
- `scripts/install/install.ps1` (Windows): same flow into `%LOCALAPPDATA%\Bento CLI\app` and adds it to the user `PATH`. Windows on Arm uses the x64 build.
- Variables: `BENTO_CLI_VERSION` (default: the latest Bento release, `releases/latest`), `BENTO_CLI_BASE_URL` (default `https://github.com/invrnt/bento/releases/download/v<version>`; a custom base must serve the archives, `SHA256SUMS`, `SHA256SUMS.sig` and, without `BENTO_CLI_VERSION`, a `VERSION` file), `BENTO_ALLOWED_SIGNERS` (an `allowed_signers` file to use instead of the embedded release key, for builds signed with another key), `BENTO_INSTALL_DIR`, `BENTO_BIN_DIR` (sh only).

Local test of the installer against a build:

```sh
cat dist/cli-release/*.sha256 > dist/cli-release/SHA256SUMS
# Sign with a throwaway key and trust only that key for this run.
ssh-keygen -q -t ed25519 -N '' -f /tmp/bento-test-key
ssh-keygen -Y sign -f /tmp/bento-test-key -n bento-release dist/cli-release/SHA256SUMS   # writes SHA256SUMS.sig
echo "bento-release namespaces=\"bento-release\" $(cut -d' ' -f1,2 /tmp/bento-test-key.pub)" > /tmp/bento-test-signers
HOME="$(mktemp -d)" BENTO_CLI_VERSION=0.1.0 BENTO_CLI_BASE_URL="file://$PWD/dist/cli-release" \
  BENTO_ALLOWED_SIGNERS=/tmp/bento-test-signers sh scripts/install/install.sh
```

### Releases

CLI archives, the `.deb` packages and both installers are assets of the product release `vX.Y.Z`, built locally by
`scripts/release/bento-release` (`--only cli` on each platform; smoke test `--version` and daemon
start/status/stop) and listed in its signed `SHA256SUMS`. The installers read `releases/latest`, which is
always the product release; there are no `cli-v*` tags. See [releasing](releasing.md).

Windows, macOS and Linux arm64 CLI archives come from the manual `release-build.yml` workflow (unsigned, staged on a
Draft release and signed with `bento-release publish-remote`); see [releasing](releasing.md#building-on-windows-and-macos) and [continuous integration](ci.md).

Linux builds (x64 and arm64) are made on Ubuntu 22.04 runners by `release-build.yml` (glibc 2.35), so the bundle runs on Debian 12, Ubuntu 22.04+ and Raspberry Pi OS bookworm. macOS binaries are not signed or notarized ([#67](https://github.com/invrnt/bento/issues/67)): when downloaded through a browser, Gatekeeper may block them (`xattr -d com.apple.quarantine`); the `curl | sh` installer is not affected.

## Testing

```sh
(cd apps/engine && cargo test -p bento-cli)                 # CLI unit/integration tests
npm --prefix apps/desktop ci && npm --prefix apps/desktop test          # Node 24; includes cli-endpoint tests
sh -n scripts/install/install.sh && sh -n scripts/install/build_deb.sh
(cd scripts/release && bun test test/installers.test.ts)    # embedded release key + signature checks
```

The desktop tests cover the CLI token (fresh per API start, API-only environment, redaction) and the endpoint file (schema, `0600`, atomic replace, removal on stop/crash/restart).
