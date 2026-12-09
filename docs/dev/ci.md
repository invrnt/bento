# Continuous integration

The repository is public, so GitHub Actions runs for free. Every pull request and every push to `main` gets the
merge checks automatically; heavier, emulator and scheduled checks run in separate workflows. `scripts/local-ci.sh`
remains for reproducing checks locally and for what Actions does not do, such as Android benchmarks and the
evidence a signed release needs ([local CI](local-ci.md)).

Run times are not documented here: look at a recent run on the
[Actions tab](https://github.com/invrnt/bento/actions).

## Workflows

| Workflow | File | Trigger | Required on `main` |
| --- | --- | --- | --- |
| CI | `ci.yml` | every pull request, every push to `main`, manual | yes, through `CI result` |
| Android | `android.yml` | pushes to `main` that touch Android or the backend, weekly, manual | no |
| Android Journeys | `android-journeys.yml` | pushes to `main` that touch Android or the backend, manual | no |
| Desktop native | `desktop-native.yml` | pull requests and pushes that touch desktop packaging, CLI or runtime backend code, weekly, manual | no |
| Release build | `release-build.yml` | manual only, dispatched on a `v*` tag | no |
| Site deploy | `site-deploy.yml` | every published release, pushes to `main` that touch `apps/site`, manual | no |
| CodeQL | `codeql.yml` | pull requests, pushes to `main`, weekly | no |
| Scorecard | `scorecard.yml` | weekly and on pushes to `main` | no |
| Dependency review | `dependency-review.yml` | pull requests | no |
| Labeler | `labeler.yml` | pull requests from this repository; hourly for forks and Dependabot | no |

- **CodeQL** scans Python, JavaScript/TypeScript and the workflows themselves (Actions); findings appear under the
  repository's Security tab.
- **Scorecard** is the [OpenSSF Scorecard](https://scorecard.dev/viewer/?uri=github.com/invrnt/bento) of the
  repository's supply-chain practices; its badge is in the README.
- **Dependency review** flags pull requests that add dependencies with known vulnerabilities.
- **Labeler** labels pull requests by the area they touch.
- `.github/dependabot.yml` opens grouped monthly updates for GitHub Actions, npm, uv and Gradle.

Releases are signed and published with the local release tool, never from Actions ([releasing](releasing.md)).

### CI (`ci.yml`)

It mirrors `scripts/local-ci.sh --light` plus the fast Android lane. Jobs:

| Job | What it runs | Local equivalent |
| --- | --- | --- |
| `Lint` | Ruff, Ruff format check, import-linter, Biome | `make lint` |
| `Backend` | pytest for `apps/api` on the runner's Python (3.12) | `scripts/local-ci.sh --backend` |
| `Backend (Python 3.13)` | the same pytest run on CPython 3.13, the version Android embeds through Chaquopy | `UV_PYTHON=3.13 scripts/local-ci.sh --backend` |
| `Web` | generated API types match the OpenAPI snapshot (`npm run check:api`), vitest and the production build of `apps/web` | `scripts/local-ci.sh --web` |
| `Desktop` | vitest and the main-process `tsc` of `apps/desktop` | `scripts/local-ci.sh --desktop` |
| `Engine (Rust)` | `cargo fmt --check`, `cargo check --workspace --all-targets --locked` and `cargo test --workspace --locked` in `apps/engine` | `scripts/local-ci.sh --engine` |
| `Relay` | typecheck and vitest of `apps/relay` | `scripts/local-ci.sh --relay` |
| `Site and docs` | site build and tests, including the docs link checker | `scripts/local-ci.sh --site` |
| `Release tool` | release tool unittests, `bento-release version check`, `bento-release changelog check` | `scripts/local-ci.sh --release` |
| `README` | `uv run scripts/readme/build.py --check` (the generated README is current) | the same command |
| `Android` | generators, design token, icon and OpenAPI drift checks, ktlint, detekt, unit and Roborazzi screenshot tests, `assembleDebug`; no emulator | `scripts/local-ci.sh --android-fast` |
| `DCO` | pull requests only: every commit has a `Signed-off-by` line (bot commits are exempt) | `git rebase --signoff main` adds missing lines |
| `CI result` | aggregates the jobs above | none |

`Backend (Python 3.13)` is path-scoped on pull requests: it runs when they touch `apps/api/**`,
`apps/android/python-wheels/requirements-android.txt` or `ci.yml`, and always on pushes to `main` and manual runs.
Its version follows `python` in `apps/android/gradle/libs.versions.toml`. The backend unit test
`tests/unit/test_android_pins.py` fails when the Android pins (the `android` extra and Android-only pins in
`apps/api/pyproject.toml`, and `requirements-android.txt`) differ from `apps/api/uv.lock`; deliberate deviations
carry a `# DEVIATION (uv.lock X)` note written by `python-wheels/generate_requirements.py`.

`Engine (Rust)` is path-scoped the same way: on pull requests it runs when they touch `apps/engine/**` or
`ci.yml`, and always on pushes to `main` and manual runs. It pins the toolchain (`RUST_TOOLCHAIN` in the job) and
installs `libheif-dev` and `pkg-config` from apt (`libheif-rs` is pinned to the libheif 1.17 API, which Ubuntu 24.04
ships). Clippy with `-D warnings` is not a gate yet; `check --all-targets`
keeps tests and examples compiling.

`Android` is path-scoped on pull requests and skipped on pushes to `main` (where `android.yml` already runs the
fuller superset):

- Pull requests touching Android, design tokens, `.github/actions/android-setup` or `ci.yml` (and manual dispatches)
  pull the Git LFS screenshot goldens and run the full fast Android check above.
- Pull requests touching only `apps/api/src/**`, `pyproject.toml` or `uv.lock` skip Git LFS and run only the
  API-coupled Android checks (`:core:api:checkOpenApiDrift`, `:core:api:testDebugUnitTest`,
  `:core:engine:testDebugUnitTest` and `:app:assembleDebug`).
- All other pull requests, draft pull requests (until marked ready for review) and pushes to `main` skip `Android`; a
  skipped job counts as passing in `CI result` (GitHub blocks merging drafts natively, and `ready_for_review` re-runs
  CI with `Android` enabled).
- `Android` builds the Python (Chaquopy) engine, the gate until the Rust engine passes the emulator journeys
  ([rust-migration.md](../architecture/rust-migration.md), Wave 4). A manual run can build the Rust one instead:
  `gh workflow run ci.yml --ref <branch> -f android-engine=rust` passes `-PbentoEngine=rust -PbentoCargoJobs=2`,
  and `android-setup` (input `rust-engine`) then installs the Rust toolchain with the Android targets, cargo-ndk and
  the `ndkEngine` NDK and skips the Python wheels.

### Android (`android.yml`)

The fuller Android check, still without an emulator, split into two parallel jobs:

- `checks` (with Git LFS goldens): generator tests, build-logic tests, `check` (Android lint included) and
  design-system lint tests.
- `assemble` (without Git LFS): debug, unsigned release and instrumented-test APKs for both ABIs (`arm64-v8a`,
  `x86_64`).

Local equivalent: `scripts/local-ci.sh --android-full`. The emulator journeys run in `android-journeys.yml` (and
locally via `--journeys`); benchmarks (`--benchmarks`) run only locally.

### Android Journeys (`android-journeys.yml`)

Runs the Android emulator journeys on GitHub-hosted `ubuntu-24.04` KVM runners, mirroring
`scripts/local-ci.sh --journeys`. `build-apks` builds the `x86_64` debug, `androidTest` and `:smoke` APKs once
(without pulling Git LFS screenshot goldens) and uploads them as a short-lived artifact. `journeys` then fans out
6 parallel emulator jobs (`connected`, `smoke`, `backup`, `photo-backup`, `trust`, `files`) on a fresh API 35
`google_apis` `x86_64` AVD (`bento_spike_api35`, software GPU `swiftshader_indirect`). `connected` and `smoke` run
directly through `adb install` and `am instrument` without Gradle; the four feature lanes install `uv` and run their
`e2e/run_journeys.sh` host harnesses. Any failing lane uploads its logs and screenshots as a workflow artifact.

### Desktop native (`desktop-native.yml`)

Unsigned desktop packages on `linux-x64`, `windows-x64`, `macos-x64` and `macos-arm64`, each with the desktop tests,
PyInstaller sidecar, Electron Forge makers, a smoke test of the packaged app and artifact verification. Draft pull
requests skip this workflow until marked ready for review (`ready_for_review`). On ready pull
requests and pushes to `main` (scoped to `apps/desktop`, packaging, scripts, CLI, desktop sidecar and runtime backend
paths), it runs the OS-sensitive, CLI, runtime and packaging backend tests; the weekly schedule and manual dispatches
run the full cross-OS backend test suite. OS-independent web tests stay in `ci.yml`. It catches PyInstaller hidden
imports and Windows or macOS path problems that a Linux machine cannot. Local equivalent for `linux-x64`:
`scripts/local-ci.sh --desktop-native`.
The smoke starts the app twice on one new profile and prints each run's time and how long the API sidecar took to
report its port; when a run fails it prints which one and the redacted tail of the profile's `desktop.jsonl`, which
holds the sidecars' output.
A manual run can package the Rust engine instead of the PyInstaller sidecar:
`gh workflow run desktop-native.yml --ref <branch> -f engine=rust` (see
[Desktop builds with the Rust engine](#desktop-builds-with-the-rust-engine)).

### Release build (`release-build.yml`)

Manual only, dispatched on a signed `v*` tag that is already on GitHub
(`gh workflow run release-build.yml --ref vX.Y.Z`, or `-f release=false` for a dry run on any branch). It builds every
unsigned release component in parallel across five jobs:

- `desktop-cli`: desktop + CLI on Windows x64, macOS Intel/Apple silicon and Linux x64 (Ubuntu 22.04), plus CLI on
  Linux arm64 (`--only desktop,cli` / `--only cli`, artifacts `release-desktop-cli-<id>`).
- `addons`: `bento-ocr` and `llama-server` on all five platforms (`--only addons`, artifacts `release-addons-<id>`),
  with `dist/llama-server` cached per target and pinned build script (using Ninja when available on cache misses).
- `sbom-backend`: Python/npm CycloneDX SBOMs and the `bento-api` wheel/sdist (`--only sbom,backend`, artifact
  `release-sbom-backend`).
- `android`: unsigned, zipaligned APKs (`arm64-v8a` + `universal`) and R8 mappings via
  `apps/android/scripts/release.sh --unsigned`, plus Android SBOMs via `bento-release build --for-import --only android-sbom`
  (artifact `android-unsigned-apks`).
- `stage-draft` (release mode only): runs `bento-release stage-ci` to verify every per-runner `report.json` and
  `SHA256SUMS` and merge all product assets, attaches build-provenance attestations to `staged/vX.Y.Z/*`, creates or
  replaces a **Draft** GitHub Release `vX.Y.Z` at datacenter speed (refusing to touch any already-published release),
  and uploads only the small `release-metadata` artifact (~50 KB).

`-f engine=rust` bundles the Rust engine in the desktop packages
([below](#desktop-builds-with-the-rust-engine)); the default is `python`.

Everything built here is unsigned and retained for 14 days. It receives only public build values plus the Telegram
`api_id`/`api_hash`, which ship inside every binary anyway; those two are secrets of the GitHub environment
`release-build`, which only `v*` tags may use. It never holds signing keys, never creates tags, and never publishes:
signing (`SHA256SUMS.sig`, update manifests, and Android APKs via `release.sh --sign-only`) and publishing happen on
the maintainer's machine ([releasing](releasing.md#building-on-windows-and-macos)).

### Desktop builds with the Rust engine

`release-build.yml` and `desktop-native.yml` take a manual input `engine` (`python` | `rust`, default `python`;
pull requests, pushes and the schedule always build `python`). With `rust`, the desktop jobs run
`.github/actions/rust-engine-setup` and then the usual build with `BENTO_ENGINE=rust`, so `build-sidecar.mjs`
calls `scripts/build-engine.sh` instead of PyInstaller and `build-config.json` records `"engine": "rust"`:

- Rust toolchain pinned to the same version as `Engine (Rust)` in `ci.yml` (keep both in step), with
  `Swatinem/rust-cache` keyed per target.
- libheif >= 1.17 with libde265, bundled next to `bento-sidecar` through `BENTO_LIBHEIF_PREFIX`. Linux (Ubuntu 22.04
  ships 1.12) and macOS build it with `scripts/build-libheif.sh` from pinned, SHA-256-checked release tarballs, cached
  per target and script hash; macOS compiles for `MACOSX_DEPLOYMENT_TARGET=12.0`. Windows installs
  `libheif[core]:x64-windows` from a pinned vcpkg commit (binary cache per target) and copies `heif.dll` and
  `libde265.dll` beside the `.exe`.
- No PDFium yet (PDF previews and PDF text are skipped; see the Packaging section of
  [desktop runtime settings](../architecture/desktop-runtime-settings.md#packaging)).
- `verify-artifacts.mjs` fails unless the package's `build-config.json` says `rust`, there is no PyInstaller tree
  and both libraries sit next to `bento-sidecar`.

Only the desktop component changes: in `release-build.yml` the CLI, the addons, the SBOMs and Android are the same
as with `python`. The packages stay unsigned.

## The required check

A repository ruleset on `main` requires the `CI result` check and linear history. Pull requests are squash-merged;
maintainers may fast-forward a mechanical multi-commit pull request, and admins can bypass the ruleset for that
push. The other workflows report status but do not block merging.

## Caching

- Gradle: `gradle/actions/setup-gradle` caches the Gradle user home (dependencies, wrapper, build cache).
- uv: `astral-sh/setup-uv` caches downloads, keyed by `apps/api/uv.lock`.
- npm: `actions/setup-node` caches the npm cache, keyed by the `package-lock.json` of each app.
- Android Python wheels: the cp313 wheels that Chaquopy embeds are not in git. They are cached, keyed by the wheel
  build scripts, and built with the NDK only on a cache miss.
- Git LFS: the Roborazzi goldens are cached, keyed by the list of LFS objects, so screenshot tests do not download
  them on every run.
- Android emulator system image: `android-journeys.yml` caches `system-images;android-35;google_apis;x86_64` across
  runs.
- Rust: `Swatinem/rust-cache` caches `~/.cargo` and `apps/engine/target`, keyed by the toolchain and `Cargo.lock`.
  Only pushes to `main` and manual runs save it; pull requests restore it without writing their own. Rust-engine
  desktop builds use their own per-target keys, plus caches for the libheif prefix (Linux, macOS) and vcpkg's binary
  cache (Windows). The Android Rust engine (`android-setup` with `rust-engine`) uses the `android` key, and caches the
  `cargo-ndk` binary separately, keyed by its version and the toolchain.
- `llama-server`: `release-build.yml`'s `addons` job caches `dist/llama-server` per platform and mode, keyed strictly
  by `scripts/build-llama-server.sh` and `scripts/build-llama-server.ps1` (no fallback restore key).

The Android setup shared by `ci.yml`, `android.yml` and `android-journeys.yml` lives in
`.github/actions/android-setup`.

A cache miss only makes a run slower; no job depends on a cache being present.

### Site deploy (`site-deploy.yml`)

Deploys [bentocloud.app](site.md) to Cloudflare Pages whenever a release is published (`release: published`, so both
`vX.Y.Z` and `android-vX.Y.Z`), whenever `apps/site` changes on `main`, and on demand
(`gh workflow run site-deploy.yml`). It always checks out `main`, runs `scripts/sync-release.mjs` to point the
download buttons and APK hashes at the newest published releases, runs the site tests, then builds with
`--production`, deploys with `wrangler pages deploy` and pings IndexNow. Runs never overlap. Its only secrets,
`CLOUDFLARE_API_TOKEN` (an API token limited to *Cloudflare Pages: Edit*) and `CLOUDFLARE_ACCOUNT_ID`, belong to the
GitHub environment `site-deploy`, which only `main` and `v*`/`android-v*` tags may use.

## Security

- Every workflow declares least-privilege `permissions`, read-only by default; a job gets write access only to what
  it needs (for example `security-events` for CodeQL, or `contents: write`, `id-token: write` and `attestations: write`
  on `release-build.yml`'s `stage-draft` job to attest and stage a Draft GitHub Release on `v*` tags).
- Third-party actions are pinned to full commit SHAs with the version in a comment, and Dependabot keeps them
  current.
- No workflow uses `pull_request_target`, which GitHub turns off by default on public repositories. Pull requests
  from forks and Dependabot get a read-only token, so the labeler labels them from an hourly run on `main` that
  never checks out or runs their code.
- The repository has no repository-level Actions secrets. The Telegram `api_id`/`api_hash` belong to the GitHub
  environment `release-build`, which only `v*` tags may use, and the Cloudflare Pages token to `site-deploy`, which
  only `main` and release tags may use. Pull requests, including those
  from forks, get no secrets. First-time contributors' workflow runs wait for a maintainer's approval.
- **Signing keys never go into GitHub Actions of this public repository.** The release SSH key (signs
  `SHA256SUMS`), the update-manifest Ed25519 key, the Android keystore and any future Apple or Windows
  certificates stay on the maintainer's machine. All signing (`bento-release sign`, `import` and
  `build --release` on Linux, Android APK signing) happens there. Everything Actions builds is unsigned.

## Re-running

From the run page on GitHub: **Re-run failed jobs** or **Re-run all jobs**. With the GitHub CLI:

```sh
gh run list --workflow ci.yml --branch <branch>
gh run rerun <run-id> --failed
gh workflow run android.yml --ref main        # any workflow with a manual trigger
```

Pushing a new commit to the pull request also starts a fresh run.

## Reproducing a job locally

Use the local equivalent in the job tables above. `scripts/local-ci.sh` runs each component in a throwaway
worktree of the commit under test, so it reproduces what CI sees rather than your working tree:

```sh
scripts/local-ci.sh --auto origin/main        # only the components your branch touches
scripts/local-ci.sh --merge                   # what ci.yml runs, Android included
scripts/local-ci.sh --ref <sha> --backend     # one component at a specific commit
```

Toolchain differences between a runner and your machine (Node, uv, JDK versions) are listed in
[local CI](local-ci.md#1-what-the-script-does).
