# CLI

Status: shipped (2026-11-24). Design note for the agent-first `bento` CLI.

## Goal

A complete, agent-first `bento` CLI for every OS that can run the backend (Debian/Ubuntu and other Linux, macOS, Windows), with zero-config setup and Stremio-like device pairing, plus headless daemon mode. Binding docs: [`product/cli.md`](../product/cli.md), [`architecture/cli-runtime.md`](../architecture/cli-runtime.md), [`api/cli-endpoints.md`](../api/cli-endpoints.md). Desktop needs Node 24 (see [`design/telegram-first.md`](telegram-first.md)).

## Key decisions

- The CLI (`interfaces/cli`) talks to the local API over HTTP; headless use is authorized by `BENTO_API_TOKEN`, and the desktop app publishes a per-launch token (`BENTO_DESKTOP_CLI_TOKEN`) in `<userData>/bento-desktop/cli-endpoint.json` so the CLI can discover it.
- Path-addressed drive access through `/drive/resolve|tree|paths`, `/drive/folders/ensure` and `/assets/lookup` (also used by the Android app); `bento-sidecar api --ephemeral` for throwaway runs.
- `--json` everywhere, with NDJSON progress events on stderr for `login`, `pair --wait` and `join`; stable exit codes; `commands --json`, `guide` and `api` for agents; es/en.
- Resumable folder uploads with content-hash dedupe, recursive downloads, terminal QR, setup wizard, per-profile daemon supervisor and service files.
- Distribution: PyInstaller onedir (`packaging/bento-cli.spec`, `scripts/build_cli.py`), `scripts/install/{install.sh,install.ps1,build_deb.sh}`, `.github/workflows/cli-release.yml` (tags `cli-v*`); user docs in `docs/user/{es,en}/cli.md`, developer notes in [`dev/cli.md`](../dev/cli.md).

## Status

Shipped (2026-11-24): every command group in `product/cli.md`, backend drive-path services, desktop endpoint file, installers and user docs. Verified by backend, CLI, desktop and site suites, including a two-daemon fake-Telegram e2e journey with relay pairing. Manual smoke on Linux: daemon start, QR login, vault create, upload tree (re-run uploads nothing), mkdir -p/mv/rename/rm/tree/find/download, second profile `join CODE` via relay double.

## Not verified / maintainer actions

- A real Telegram account (same pending action as the Telegram-first launch checklist).
- `build_deb.sh` (no `dpkg-deb` on the dev machine), `install.ps1`, the CLI release workflow on GitHub runners, and macOS/Windows daemons on real machines.
