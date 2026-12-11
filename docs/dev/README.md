# Developer documentation

Everything a maintainer needs to build, configure and ship the Telegram-first Bento: the desktop app, the Android app, the pairing relay and the public site.

| Guide                                               | What it covers                                                                                                                                                         |
| --------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| [Architecture overview](architecture.md)            | Processes, crates, data flow and where the maintained contracts live.                                                                                                  |
| [Telegram API credentials](telegram-credentials.md) | Registering Bento’s `api_id`/`api_hash` and storing them as CI secrets.                                                                                                |
| [Pairing relay](relay.md)                           | Deploying `apps/relay` to Cloudflare and setting `BENTO_RELAY_URL`.                                                                                                    |
| [Public site](site.md)                              | Building and deploying `apps/site` to Cloudflare Pages and setting `BENTO_PUBLIC_SITE_URL`.                                                                            |
| [Android](android.md)                               | Building and testing `apps/android` (JDK 17, Rust + cargo-ndk, emulator e2e with the remote fake cloud), signing fingerprint, local release.                           |
| [Multi-device development](multi-device.md)         | Running two local Bento instances against the fake Telegram cloud.                                                                                                     |
| [Launch checklist](launch-checklist.md)             | What is still pending for the owner: code signing, counsel review, manual device checks; deferred features. |
| [Android release](android-release.md)               | Local signed APK builds, the Android update-manifest entry, the dry run and the in-app updater.                                                                        |
| [Android performance](android-performance.md)       | Baseline Profiles, Macrobenchmarks and the budget report measured on the 10,000-photo library, with the emulator caveats.                                                |
| [Android engine spike](android-spike.md)            | The report on running the unchanged `apps/api/src/bento` package inside an APK through Chaquopy within the Android budgets.                                              |
| [CLI](cli.md)                                       | The `bento` command: profiles, daemon, desktop discovery, packaging and tests.                                                                                         |
| [Continuous integration](ci.md)                     | The GitHub Actions workflows, the required `CI result` check, caching, security posture and how to re-run or reproduce a job.                                          |
| [Local CI](local-ci.md)                             | `scripts/local-ci.sh`: reproducing CI locally, emulator journeys, RAM budget, the evidence log for releases, reaching `main`.                                            |
| [Releasing](releasing.md)                           | Versions and tags, the changelog, the local release tool, signing, SBOMs, Windows/macOS builds, publishing.                                                            |
| [Smart search](smart-search.md)                     | The pinned embedding model and llama.cpp build, how `llama-server` is built, packaged and found, the model mirror (`bento-release models`) and how to bump either pin. |

## Code style

- Rust is formatted with rustfmt (`apps/engine/rustfmt.toml`, edition 2024) and linted with clippy (`make clippy`, not a CI gate yet); TypeScript, JavaScript and CSS with Biome (`biome.json`). Line width is 120 everywhere.
- The engine's layer rules are enforced by the crate graph: each crate in `apps/engine/crates` can only use the crates its `Cargo.toml` depends on ([boundaries](../architecture/boundaries-layers.md)). `.editorconfig` mirrors the formatter defaults for editors.
- `make lint` checks (`cargo fmt --check` + Biome) and `make format` fixes. `make lint` is part of CI (the `Lint` job): run it before pushing.
- `make pre-commit-install` installs the git hooks (rustfmt and Biome on commit, engine, tooling and web tests on push).

## Git LFS

The Android Roborazzi screenshot goldens (`apps/android/**/screenshots/**/*.png`) are stored in Git LFS. Run `git lfs install` before cloning (or `git lfs pull` afterwards). `make doctor` and `scripts/local-ci.sh` check that it is available.

Related:

- [Desktop release and signing](../desktop/releasing.md) (Spanish).
- [User guides](../user/README.md) and [legal documents](../legal/README.md).
- [Contributing guide](../../CONTRIBUTING.md) and the [documentation index](../README.md).
- [Repository README](../../README.md) for setup commands.

## Build-time configuration at a glance

| Variable | Kind | Used by | Where to set it |
|---|---|---|---|
| `BENTO_TELEGRAM_API_ID` | secret | Engine (MTProto client) | [release environment](releasing.md#release-environment); local env for dev |
| `BENTO_TELEGRAM_API_HASH` | secret | Engine (MTProto client) | release environment; local env for dev |
| `BENTO_RELAY_URL` | public | Pairing (host and guest) | release environment; local env for dev |
| `BENTO_PUBLIC_SITE_URL` | public | Pairing dialog web link (`/join#…`) | release environment; local env for dev |
| `BENTO_UPDATE_PUBLIC_KEY` | public | Desktop and Android updaters (Ed25519 manifest signatures) | release environment |
| `BENTO_UPDATE_SIGNING_KEY_FILE` | secret (path) | `bento-release` and `release.sh` (sign update manifests) | release environment |
| `BENTO_RELEASE_SIGNING_KEY` | secret (path) | `bento-release` (signs `SHA256SUMS`) | release environment |
| `BENTO_SKIP_LLAMA_SERVER` | dev only | Desktop and CLI packaging (`1` = package without `llama-server`) | local env for dev; `bento-release build --release` refuses it ([smart search](smart-search.md#packaging-without-llama-server-development)) |

Desktop builds write these into `resources/build-config.json` at package time and pass them to the engine sidecar as environment variables; absent values are omitted. Without Telegram credentials, sign-in reports `telegram_not_available`; without a relay URL, pairing uses the Telegram Sync-channel fallback; without a site URL, the pairing dialog shows no web link.
