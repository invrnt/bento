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

## Not verified

- `install.ps1` and the daemon on real macOS and Windows machines.
