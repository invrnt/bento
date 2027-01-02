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
| Android | `android.yml` | pushes to `main` that touch Android or the engine (`apps/engine`), release pull requests (they change `VERSION`), weekly, manual | no |
| Android Journeys | `android-journeys.yml` | pushes to `main` that touch Android or the engine, release pull requests, manual | no |
| Web spaces screens | `web-spaces-screens.yml` | manual | no |
| Desktop native | `desktop-native.yml` | pull requests and pushes that touch the desktop app, the CLI crate or the engine build scripts, weekly, manual | no |
| Release build | `release-build.yml` | manual only, dispatched on a `v*` tag | no |
| Release cache | `release-cache.yml` | pushes to `main` that touch the engine's dependencies or build scripts, daily, manual | no |
| Site deploy | `site-deploy.yml` | every published release, pushes to `main` that touch `apps/site`, manual | no |
| CodeQL | `codeql.yml` | pull requests (not Markdown-only), pushes to `main`, weekly | no |
| Scorecard | `scorecard.yml` | weekly and on pushes to `main` | no |
| Dependency review | `dependency-review.yml` | pull requests | no |
| Labeler | `labeler.yml` | pull requests from this repository; hourly for forks and Dependabot | no |

- **CodeQL** scans Rust, JavaScript/TypeScript and the workflows themselves (Actions); findings appear under the
  repository's Security tab.
- **Scorecard** is the [OpenSSF Scorecard](https://scorecard.dev/viewer/?uri=github.com/invrnt/bento) of the
  repository's supply-chain practices; its badge is in the README.
- **Dependency review** flags pull requests that add dependencies with known vulnerabilities.
- **Labeler** labels pull requests by the area they touch.
- `.github/dependabot.yml` opens grouped monthly updates for GitHub Actions, Cargo, npm and Gradle.

Releases are signed and published with the local release tool, never from Actions ([releasing](releasing.md)).

### CI (`ci.yml`)

It mirrors `scripts/local-ci.sh --light` plus the fast Android lane. Jobs:

| Job | What it runs | Local equivalent |
| --- | --- | --- |
| `Lint` | Biome | `make lint` (also runs `cargo fmt --check`) |
| `Web` | generated API types match the OpenAPI snapshot (`npm run check:api`), vitest and the production build of `apps/web` | `scripts/local-ci.sh --web` |
| `Desktop` | vitest and the main-process `tsc` of `apps/desktop` | `scripts/local-ci.sh --desktop` |
| `Engine (Rust)` | the backend gate: `cargo fmt --all --check`, `cargo nextest run --workspace --locked --no-fail-fast` (test binaries run side by side; doc tests through `cargo test --doc`), and `cargo clippy --workspace --all-targets --locked -- -D warnings` (non-blocking for now) in `apps/engine` | `scripts/local-ci.sh --engine`, `make clippy` |
| `Relay` | typecheck and vitest of `apps/relay` | `scripts/local-ci.sh --relay` |
| `Site and docs` | site build and tests, including the docs link checker | `scripts/local-ci.sh --site` |
| `Tooling (Bun)` | `bun test` over `scripts/` (release tool, README generator, setup, seed, doctor, smoke helpers), `bento-release version check`, `bento-release changelog check`, `bun scripts/readme/build.ts --check` | `scripts/local-ci.sh --release` |
| `Android` | generators, design token, icon and OpenAPI drift checks, ktlint, detekt, unit and Roborazzi screenshot tests, `assembleDebug` (which builds the Rust engine for Android), with `--continue` so one run reports every failure; no emulator | `scripts/local-ci.sh --android-fast` |
| `DCO` | pull requests only: every commit has a `Signed-off-by` line (bot commits are exempt) | `git rebase --signoff main` adds missing lines |
| `CI result` | aggregates the jobs above | none |

`Engine (Rust)` is the backend: there is no other backend test suite. It is path-scoped on pull requests: it runs
when they touch `apps/engine/**` or `ci.yml`, and always on pushes to `main` and manual runs. It pins the toolchain
(`RUST_TOOLCHAIN` at the top of `ci.yml`; `.github/actions/*` take the same version as an input) and installs
`libheif-dev` and `pkg-config` from apt (`libheif-rs` is pinned to the libheif 1.17 API, which Ubuntu 24.04 ships).
Clippy runs with `continue-on-error`: on 2026-12-08 the workspace had 329 warnings (mostly collapsible `if`s,
needless `clone`s, test modules not last, complex types) and one deny-by-default lint, so a failing clippy step is
shown on the run but does not fail `CI result`. Once `make clippy` is clean, drop `continue-on-error` and add clippy
back to `make lint` and the pre-push hooks.

`Lint`, `Web`, `Desktop` and `Relay` skip pull requests that change only Markdown files (`**/*.md`), and so does
the CodeQL workflow; `Site and docs` (the docs link checker), `Tooling` (changelog and generated README checks) and
`DCO` still run. Pushes to `main` and manual runs always run them.

`Android` is path-scoped on pull requests and skipped on pushes to `main` (where `android.yml` already runs the
fuller superset):

- Pull requests touching Android, the part of the engine the app embeds (`bento-ffi` and the crates it links, the
  workspace `Cargo.toml`/`Cargo.lock` and `apps/engine/contracts`; not `bento-cli`, `bento-ocr` or the conformance
  vectors, kept in step by `scripts/ci/android-filter.test.ts`), `scripts/build-android-engine.sh`, design tokens, `.github/actions/android-setup` or `ci.yml` (and manual
  dispatches) pull the Git LFS screenshot goldens and run the fast Android check above.
- All other pull requests, draft pull requests (until marked ready for review) and pushes to `main` skip `Android`; a
  skipped job counts as passing in `CI result` (GitHub blocks merging drafts natively, and `ready_for_review` re-runs
  CI with `Android` enabled).
- `android-setup` installs the Rust toolchain (plus the Android targets, `cargo-ndk` and the NDK pinned as `ndk` when
  `ndk: "true"`), caches the `uniffi-bindgen` binary, and restores the shared `android` Rust cache; Gradle builds
  `libbento_ffi.so` with the fast `android-dev` Cargo profile for debug builds (`release` with thin LTO for release
  builds) and `-PbentoCargoJobs=4`.

### Android (`android.yml`)

The fuller Android check, still without an emulator, split into parallel jobs:

- `checks` (with Git LFS goldens, `ndk: "false"`): generator tests, build-logic tests, `check` (Android lint included)
  and design-system lint tests.
- `debug` (without Git LFS): debug and instrumented-test APKs for both ABIs (`arm64-v8a`, `x86_64`), engine in the
  `android-dev` profile. It saves the `android` Rust cache that ci.yml's Android job restores.
- `release` (one job per ABI): the unsigned release APK (release engine, R8), each with its own Rust cache
  (`android-release-<abi>`; release-build.yml restores the arm64-v8a one). Manual dispatches accept optional `abis`,
  `skip_release` and `skip_checks` inputs for faster debug/test APK runs.

Local equivalent: `scripts/local-ci.sh --android-full`. The emulator journeys run in `android-journeys.yml` (and
locally via `--journeys`); benchmarks (`--benchmarks`) run only locally.

### Android Journeys (`android-journeys.yml`)

Runs the Android emulator journeys on GitHub-hosted `ubuntu-24.04` KVM runners, mirroring
`scripts/local-ci.sh --journeys`. `build-apks` builds the `x86_64` debug, `androidTest` and `:smoke` APKs once
(without pulling Git LFS screenshot goldens) and uploads them as a short-lived artifact; in parallel,
`build-host-engine` builds the host engine (`cargo build -p bento-cli --bins`: `bento` and `bento-sidecar`, which
serves the fake Telegram cloud) once and uploads the binaries as `android-journey-host-engine`. `journeys` then fans
out 10 parallel emulator jobs (`connected`, `smoke`, `no-play-services`, `backup`, `photo-backup`, `trust`, `files`, `spaces`,
`spaces-removed`, `spaces-paused`) on a fresh API 35 `google_apis` `x86_64` AVD (`bento_spike_api35`, software GPU
`swiftshader_indirect`). `no-play-services` uses the AOSP image (`default`, no Google Play services) and checks that the
engine works and that OCR and the scan shortcut say at once that they are unavailable. It, `connected` and `smoke` run
directly through `adb install` and `am instrument` without Gradle; the seven feature lanes install Bun and runtime
`libheif1`, download the prebuilt host engine binaries and run their `e2e/run_journeys.sh` host harnesses. Any failing
lane uploads its logs and screenshots as a workflow artifact.
The harnesses turn off the emulator's captive-portal check (`captive_portal_mode 0`) so Wi-Fi counts as validated
even when the runner's emulator DNS fails: the journeys only talk to the host through `adb reverse`, but JobScheduler
and the engine treat an unvalidated network as offline. `photo-backup` passes `bento.p2.budgetMs=6000`: P2's 2 s
budget holds on real devices and the local AVD, not on the software-GPU runner emulator.

### Desktop native (`desktop-native.yml`)

Unsigned desktop packages on `linux-x64`, `windows-x64`, `macos-x64` and `macos-arm64`, each with engine tests on
that OS, the desktop tests, the Rust sidecar (`bento-sidecar` with libheif + libde265 bundled, see
[below](#desktop-builds)), Electron Forge makers, a smoke test of the packaged app and artifact verification. Draft
pull requests skip this workflow until marked ready for review (`ready_for_review`), and pull requests never build
`macos-x64` (the Intel runner is the slowest by far; `main`, the schedule and manual runs still do). On ready pull requests and pushes
to `main` it runs `cargo test -p bento-cli` (CLI, desktop launcher, runtime) on each OS; the weekly schedule and
manual dispatches run the whole workspace (`cargo test --workspace`) on every OS. It catches Windows or macOS path,
locking and process problems that a Linux machine cannot. Local equivalent for `linux-x64`:
`scripts/local-ci.sh --desktop-native`.
The smoke starts the app twice on one new profile and prints each run's time and how long the API sidecar took to
report its port; when a run fails it prints which one and the redacted tail of the profile's `desktop.jsonl`, which
holds the sidecars' output.
On `linux-x64` it also packages the unpacked bundle as an AppImage with
[`scripts/install/build_appimage.sh`](../../scripts/install/build_appimage.sh) and runs the same smoke on it
(`smoke:packaged -- --appimage FILE`), through the AppImage runtime with `--appimage-extract-and-run` because runners
have no FUSE. `.github/actions/appimagetool-setup` (also used by the `linux-x64` job of `release-build.yml`) installs
the pinned, checksum-verified `appimagetool` and type2 runtime with
[`scripts/install-appimagetool.sh`](../../scripts/install-appimagetool.sh); the build passes the runtime with
`--runtime-file`, so nothing fetches the moving `continuous` releases.

### Release build (`release-build.yml`)

Manual only, dispatched on a signed `v*` tag that is already on GitHub
(`gh workflow run release-build.yml --ref vX.Y.Z`, or `-f release=false` for a dry run on any branch). It builds every
unsigned release component in parallel across five jobs. The release tool (`scripts/release/bento-release`) is
TypeScript run by Bun (`oven-sh/setup-bun`, version pinned as `BUN_VERSION`):

- `desktop-cli`: desktop + CLI (both the Rust engine) on Windows x64, macOS Intel/Apple silicon and Linux x64 (Ubuntu 22.04), plus CLI on
  Linux arm64 (`--only desktop,cli` / `--only cli`, artifacts `release-desktop-cli-<id>`).
- `addons`: `bento-ocr`, `bento-faces`, `bento-pets` (Rust) and `llama-server` on all five platforms (`--only addons`, artifacts `release-addons-<id>`),
  with `dist/llama-server` cached per target and pinned build script (using Ninja when available on cache misses).
- `sbom`: Cargo/npm CycloneDX SBOMs (`--only sbom`, artifact `release-sbom`).
- `android`: unsigned, zipaligned APKs (`arm64-v8a` + `universal`) and R8 mappings via
  `apps/android/scripts/release.sh --unsigned`, plus Android SBOMs via `bento-release build --for-import --only android-sbom`
  (artifact `android-unsigned-apks`).
- `stage-draft` (release mode only): runs `bento-release stage-ci` to verify every per-runner `report.json` and
  `SHA256SUMS` and merge all product assets, attaches build-provenance attestations to `staged/vX.Y.Z/*`, creates or
  replaces a **Draft** GitHub Release `vX.Y.Z` at datacenter speed (refusing to touch any already-published release),
  and uploads only the small `release-metadata` artifact (~50 KB).

Everything built here is unsigned and retained for 14 days. It receives only public build values plus the Telegram
`api_id`/`api_hash`, which ship inside every binary anyway; those two are secrets of the GitHub environment
`release-build`, which only `v*` tags may use. It never holds signing keys, never creates tags, and never publishes:
signing (`SHA256SUMS.sig`, update manifests, and Android APKs via `release.sh --sign-only`) and publishing happen on
the maintainer's machine ([releasing](releasing.md#building-on-windows-and-macos)).

### Desktop builds

Every desktop job in `release-build.yml` and `desktop-native.yml` (and the CLI-only Linux arm64 job) runs
`.github/actions/rust-engine-setup`, then the usual build; `build-sidecar.mjs` calls `scripts/build-engine.sh`:

- Rust toolchain pinned to the same version as `Engine (Rust)` in `ci.yml` (keep both in step), with
  `Swatinem/rust-cache`. `desktop-native.yml` uses `shared-key: desktop-<id>` (saved only on non-PR runs; the fast
  `ci-release` Cargo profile). `release-build.yml` restores `release-<id>`, the `release` profile with thin LTO,
  which only `release-cache.yml` writes (see [Release caches](#release-caches)). The `libheif` and `vcpkg` caches are
  shared per platform.
- libheif >= 1.17 with libde265, bundled next to `bento-sidecar` through `BENTO_LIBHEIF_PREFIX`. Linux (Ubuntu 22.04
  ships 1.12) and macOS build it with `scripts/build-libheif.sh` from pinned, SHA-256-checked release tarballs, cached
  per target and script hash; macOS compiles for `MACOSX_DEPLOYMENT_TARGET=12.0`. Windows installs
  `libheif[core]:x64-windows` from a pinned vcpkg commit (binary cache per target) and copies `heif.dll` and
  `libde265.dll` beside the `.exe`.
- No PDFium yet (PDF previews and PDF text are skipped; see the Packaging section of
  [desktop runtime settings](../architecture/desktop-runtime-settings.md#packaging)).
- `verify-artifacts.mjs` checks that both libraries sit next to `bento-sidecar`.

The packages stay unsigned.

### Web spaces screens (`web-spaces-screens.yml`)

Photographs the shared-spaces screens of the web UI, for a person to look at. It checks no pixels and blocks nothing.
`scripts/web-spaces-screens/run.ts` starts one engine per person (Ana, who organizes, Carlos, Beto and Dani) on one
fake Telegram cloud, serves them the production build of `apps/web`, and does with Playwright what a person would do.
Three stories run at the same time: `join` (create, invite, ask, admit, people), `library` (photos, Drive, uploads,
copies and moves, backup, trash) and `endings` (leave, remove, delete, Telegram out of reach).

The artifact `web-spaces-screens` (14 days) has the PNGs, in Spanish, light and 1280x800, with the main screens also in
dark, 390x844 and English. Its `index.json` lists, for each image, the scenario, console errors, failed requests and
texts cut with an ellipsis; and also what the keyboard found in each dialog (`focus`), the states that passed too fast
(`notCaptured`) and the steps that did not appear (`failures`, with a `FAIL-*.png`). A failed step fails its job.

Playwright is a dependency of that script only, with its own `bun.lock`. The selectors are the texts of the i18n
dictionary, so new wording does not break them.

`-f part=real-telegram-dry-run` runs something else on the same engine: the
[manual pass on real Telegram](../../scripts/spaces-real-telegram/README.md) in its dry mode, with two and with three
accounts of the fake cloud. It proves that script before a maintainer uses it; no job signs in to Telegram.

## The required check

A repository ruleset on `main` requires the `CI result` check and linear history. Pull requests are squash-merged;
maintainers may fast-forward a mechanical multi-commit pull request, and admins can bypass the ruleset for that
push. The other workflows report status but do not block merging.

## Caching

- Gradle: `gradle/actions/setup-gradle` caches the Gradle user home (dependencies, wrapper, build cache). The
  `:core:engine` Rust build tasks (`BuildRustEngine`) are `@CacheableTask` per `(profile, ABI)` and cache the host debug
  library alongside the Kotlin bindings, so runs that do not touch `apps/engine` skip Cargo entirely.
- npm: `actions/setup-node` caches the npm cache, keyed by the `package-lock.json` of each app.
- Git LFS: the Roborazzi goldens are cached, keyed by the list of LFS objects, so screenshot tests do not download
  them on every run.
- Android emulator system image: `android-journeys.yml` caches the `google_apis` and AOSP (`default`) API 35 `x86_64`
  images across runs.
- Rust: `Swatinem/rust-cache` caches `~/.cargo` and `apps/engine/target`, keyed by the toolchain and `Cargo.lock`.
  Only pushes to `main` and manual runs save it; pull requests restore it without writing their own. Desktop builds
  use their own per-target keys, plus caches for the libheif prefix (Linux, macOS) and vcpkg's binary cache
  (Windows). `release-build.yml`'s `addons` job restores `release-addons-<id>`, the journeys host engine
  `journeys-host`. The
  Android engine (`android-setup`) uses `shared-key: android` (saved by non-PR jobs with `ndk: "true"` so `ci.yml` PRs
  reuse `android.yml`'s cache), and caches `cargo-ndk` and `uniffi-bindgen` separately.
- `llama-server`: `release-cache.yml` caches `dist/llama-server` per platform, keyed strictly by
  `scripts/build-llama-server.sh` and `scripts/build-llama-server.ps1` (no fallback restore key), and
  `release-build.yml`'s `addons` job restores it.

The Android setup shared by `ci.yml`, `android.yml` and `android-journeys.yml` lives in
`.github/actions/android-setup`.

A cache miss only makes a run slower; no job depends on a cache being present.

### Release caches

`release-build.yml` builds what gets signed, so it never saves a cache (dry runs included) and restores only the
`release-*` caches that `release-cache.yml` writes. That workflow mirrors the release jobs' toolchain and environment
up to the Cargo and CMake builds (`scripts/build-engine.sh`, `scripts/build-addons.sh`), without secrets, and stops
early when its cache is already current. GitHub scopes caches by ref: a run on a `v*` tag sees its own tag's caches
and `main`'s, never those of a pull request or another branch, and pull requests cannot write `main`'s caches. So
every cached object in a release was compiled from code merged into `main`. `scripts/ci/release-cache.test.ts`
checks that no other workflow writes those keys and that `release-build.yml` saves none.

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
scripts/local-ci.sh --ref <sha> --engine      # one component at a specific commit
```

Toolchain differences between a runner and your machine (Node, Bun, Rust, JDK versions) are listed in
[local CI](local-ci.md#1-what-the-script-does).
