# Local CI

GitHub Actions is not used for this repository (there is no Actions billing), so nothing in `.github/workflows/` runs on pushes or pull requests. The checks CI would run happen on a maintainer's machine through `scripts/local-ci.sh`, and the result is a markdown summary that goes into the pull request body and into a local evidence log.

Linting is part of the gate too: run `make lint` (Ruff for Python, Biome for TypeScript/JavaScript/CSS) before the script; the pre-commit hooks (`make pre-commit-install`) run the same tools on every commit.

Git LFS is required: the Android Roborazzi screenshot goldens are LFS files, and `scripts/local-ci.sh` refuses to start without `git lfs` (run `git lfs install`).

## 1. The local gate

`scripts/local-ci.sh` checks out the commit under test in a throwaway detached worktree (`~/.cache/bento-local-ci/wt/<sha>-<ts>`), so it never touches your working checkout, and removes it at exit (`--keep` keeps it). Every step runs under `systemd-run --user --scope -p MemoryMax=…` at `nice 10`, with one log per step in `~/.cache/bento-local-ci/runs/<sha>-<ts>/`. At the end it writes a markdown summary (`summary.md`) with the commit, tree, toolchain, a pass/fail/duration/count row per step, and failure tails.

| Flag               | Commands                                                                                                                                                                                                                                                       | Mem cap           | Approx. time                                |
| ------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------- | ------------------------------------------- |
| `--backend`        | `uv sync --project apps/api --frozen --extra dev --extra desktop`; `cd apps/api && uv run --frozen pytest` (pytest-xdist)                                                                                                                                      | 3G                | ~0.5 min sync (warm cache) + ~2 min suite   |
| `--backend-smoke`  | `pytest tests/smoke tests/api/android`                                                                                                                                                                                                                         | 3G                | seconds                                     |
| `--web`            | `npm ci`; `npm test`; `npm run build` (`tsc -b && vite build`, which catches `tsconfig.node.json` errors that `tsc -p tsconfig.app.json` misses)                                                                                                               | 2G                | ~3 min                                      |
| `--desktop`        | `npm ci` (web + desktop); `npm test`; `npm run build:main`                                                                                                                                                                                                     | 2G                | ~3 min                                      |
| `--desktop-native` | `write-build-config.mjs`; `npm --prefix apps/desktop run make`; `smoke:packaged`; `verify:artifacts` (linux-x64 unsigned package)                                                                                                                              | 4G                | ~15-20 min                                  |
| `--site`           | `node scripts/build.mjs && node --test test/*.test.mjs` (includes the docs link checker)                                                                                                                                                                       | 2G                | seconds                                     |
| `--relay`          | `npm ci`; `npm run typecheck` (`wrangler types --check` + both tsconfigs); `npm test` (workers pool)                                                                                                                                                           | 2G                | ~1.5 min                                    |
| `--release`        | release tool: unittest suite, version and CHANGELOG checks (`scripts/release`)                                                                                                                                                                                 | -                 | seconds                                     |
| `--android-fast`   | generators `npm ci && npm test`; `:core:designsystem:verifyBentoGenerated :core:api:checkOpenApiDrift ktlintCheck detekt testDebugUnitTest verifyRoborazziDebug :app:assembleDebug`                                                                            | 5G                | ~6-8 min warm                               |
| `--android-full`   | generators; `-p build-logic :convention:test`; `check :core:designsystem-lint:test` (ktlint, detekt, lint, unit, Roborazzi, drift, requirements); `:app:assembleDebug :app:assembleRelease :app:assembleDebugAndroidTest -PbentoAbis=arm64-v8a,x86_64`          | 5G                | ~15 min                                     |
| `--journeys`       | under the emulator flock: boot the AVD if none is attached, disable animations, `:app:connectedDebugAndroidTest :smoke:connectedCheck` (without `StartupBenchmark`), shut the AVD down only if this run booted it                                               | 7G (AVD included) | ~15-20 min + lock wait                      |
| `--benchmarks`     | `:smoke:connectedCheck` with `StartupBenchmark`; `:feature:photos-benchmark:connectedCheck`                                                                                                                                                                    | 7G                | ~20-30 min                                  |

Every step also has a timeout (`--step-timeout`, default 45 min; 2 h for Android, emulator and desktop-native steps). Under memory pressure vitest/workerd can report errors and then hang instead of exiting, and a hung step must not hold the emulator lock forever.

Toolchain the script pins:

- Node 24 (default `~/.local/share/mise/installs/node/24`, override with `BENTO_CI_NODE_DIR`). Desktop's `engines` is `<26`.
- `uv` with `--frozen`.
- JDK 17 temurin (`BENTO_JAVA17`) and `-PbentoBuildPython` = uv's CPython 3.13 (`BENTO_BUILD_PYTHON`).
- Gradle with `--no-daemon --max-workers=3 -Dorg.gradle.jvmargs=-Xmx2g -Pkotlin.compiler.execution.strategy=in-process`, so no daemon is left holding memory and the Kotlin compiler stays inside the memory scope.
- The Android cp313 wheels are not in git. They are symlinked from the main checkout's `apps/android/python-wheels/dist` (`BENTO_ANDROID_WHEELS`). `local.properties` is written with `sdk.dir`.

Known gaps compared with a full CI matrix:

- Windows and macOS desktop packages cannot be built on a Linux machine, so PyInstaller hidden imports and Windows path/env issues are verified only on those systems (see [releasing](releasing.md)).
- The emulator runs one API level (35 in the defaults), not a matrix.
- Nothing runs on a schedule.

## 2. Running within a RAM budget

Lanes run in parallel by default (`--serial` turns it off): python (backend), TS (web, desktop, desktop-native, site, relay, in that order, because desktop reuses `apps/web/node_modules`), and Android (fast/full, journeys, benchmarks, serial). The TS lane starts first; each later lane starts only once `MemAvailable` covers it (python 3000 MB, TS 1500 MB, Android 4500 MB; `--min-free-mb` overrides all three). A lane keeps waiting instead of starting into low memory, so on a busy machine the run degrades to serial instead of thrashing. In `--serial` mode the script waits up to `--mem-wait` seconds (default 600) and then proceeds with a warning in the summary.

The backend lane runs pytest under pytest-xdist (`-n min(4, CPUs/2) --dist worksteal`; `--pytest-workers 0` disables it). As an example, on a 16-CPU machine the whole suite went from about 4 min serial to about 1.5 min with 4 workers.

The Android lane runs in one reusable worktree, `~/.cache/bento-local-ci/android-slot`, held under a flock (`android-slot.lock`): a second run waits for it rather than sharing it. Each run force-checks-out the commit under test and cleans untracked files except `build/`, `.gradle/`, `.kotlin/`, `node_modules/`, `local.properties` and the wheels link, so unchanged modules stay UP-TO-DATE. `--fresh-android` uses the throwaway worktree (a cold build) when an incremental result is in doubt; tracked sources always match the commit exactly.

Rules of thumb on a machine with only a few GB free:

- Do not run more than two Gradle builds at once, counting ones started outside the script. The memory gate cannot see a build started later.
- Journeys and benchmarks take the emulator lock (`BENTO_EMULATOR_LOCK`, default `~/.cache/bento-android-emulator.lock`). If another process holds it, the step waits up to `BENTO_EMULATOR_LOCK_WAIT` (3600 s) rather than failing. The AVD name defaults to `bento_spike_api35` and is set with `BENTO_AVD` (any API 35 AVD works as an example).
- Do not run `gradle --stop` on a shared machine: other builds' daemons may be live.
- Disk: each run's worktree (node_modules, `.venv` hardlinked from the uv cache) costs 1-2 GB and is deleted at exit; the Android slot keeps its `build/` outputs (several GB). Delete `~/.cache/bento-local-ci/android-slot` (and `git worktree prune`) to reclaim it. Logs stay in `~/.cache/bento-local-ci/runs`; prune them by hand when they grow past a few GB.
- Memory ceilings can be tuned with `BENTO_CI_MEM_{BACKEND,TS,GRADLE,EMULATOR,DESKTOP_NATIVE}` (systemd `MemoryMax` values such as `3G`).

## 3. What runs when

Presets: `--light` (backend web desktop site relay release), `--merge` (light + android-fast), `--full` (light + android-full + journeys). `--auto <base>` picks components from the paths changed in `<base>...<ref>`; a backend source change also selects android-fast, because of OpenAPI drift and the embedded engine. With no component flags the script runs `--auto origin/main`. `--dry-run` prints the plan without running anything.

| Moment                          | Gate                                                                                         | Command                                           |
| ------------------------------- | -------------------------------------------------------------------------------------------- | ------------------------------------------------- |
| Before every push               | `make lint`, plus the pre-commit/pre-push hooks                                              | `make lint`                                       |
| While iterating on a branch     | Only what your change touches                                                                | `scripts/local-ci.sh --auto origin/main`          |
| Docs-only change                | Site lane (runs the docs link checker)                                                       | `scripts/local-ci.sh --site`                      |
| Before opening or merging a PR  | `--light` for web/backend/desktop/relay changes; `--merge` when Android or `apps/api` changed | `scripts/local-ci.sh --merge`                     |
| Release candidate               | Full gate with journeys (and `--desktop-native` / `--benchmarks` when relevant)              | `scripts/local-ci.sh --full --record …`           |

Android work: `--android-fast` is the quick lane (generators, drift, lint, unit and Roborazzi tests, debug build); `--android-full` adds Android lint, both ABIs and the instrumented-test APK; `--journeys` and `--benchmarks` need the emulator.

## 4. Evidence log

Pass `--record <file>` to append the summary of a run to a markdown log. The log lives outside the repository so that recording a result never creates a commit:

```sh
scripts/local-ci.sh --full --record ~/.local/state/bento/local-ci.md
```

- Each entry has the commit SHA, the tree SHA, the date, the toolchain, the per-step result with counts, the script blob hash and failure tails.
- The release tool reads `~/.local/state/bento/local-ci.md` by default (`$XDG_STATE_HOME/bento/local-ci.md` if set); override with `BENTO_LOCAL_CI_LOG`. It accepts a `PASS` entry for `HEAD` or for another commit with the same tree, which is what a squash merge produces.
- Full step logs stay in `~/.cache/bento-local-ci/runs/<sha>-<ts>/`. They are redacted by the backend's own rules, but check them before attaching anything to a public issue or PR.

## 5. Reaching `main`

Work reaches `main` as a squash-merged pull request whose body carries the `scripts/local-ci.sh` summary for the PR head. The local gate is the required check; there are no Actions checks to wait for. Practical flow:

1. Rebase or merge `main` into your branch and run `make lint`.
2. Run the gate that fits the change (section 3) on the PR head and paste `summary.md` into the PR body.
3. Squash-merge. The squash has a new SHA but the same tree as the tested head, so evidence recorded for the head still applies as long as `main` did not move in between; if it did, run the gate again after merging `main`.

## 6. Local signed APK release

Releases of record go through `scripts/release/bento-release`, which runs `apps/android/scripts/release.sh` and publishes `android-vX.Y.Z` (see [releasing](releasing.md) and [Android release](android-release.md)). The manual steps it automates:

1. Prerequisites: the release keystore outside the repo and backed up offline (for example `~/.config/bento/android-release.jks`), its passwords supplied through environment variables or `~/.gradle/gradle.properties` (never in git or logs), and the production Telegram `api_id` / `api_hash` and `site_url` build values.
2. Tag the commit that is on `main`: `git tag -s android-vX.Y.Z <sha>`, with `versionCode`/`versionName` bumped in the same commit.
3. Gate: `scripts/local-ci.sh --ref android-vX.Y.Z --full --benchmarks --record ~/.local/state/bento/local-ci.md`. It must pass on exactly the tagged commit.
4. Build in a clean worktree of the tag: `./gradlew :app:assembleRelease -PbentoAbis=arm64-v8a,x86_64` with the signing properties, using the same JDK and Python as the gate.
5. Verify: `apksigner verify --verbose --print-certs app-release.apk` (the SHA-256 must equal the fingerprint in the site's `assetlinks.json`), `sha256sum` the APK, generate and sign the update-manifest entry, and install over the previous release to confirm the in-app update.
6. Publish: `gh release create android-vX.Y.Z app-release.apk SHA256SUMS <manifest> --notes-file …`, then deploy the site (`npm --prefix apps/site run deploy`, which runs `check:placeholders` first).

## 7. Script reference

```sh
scripts/local-ci.sh --help
scripts/local-ci.sh --merge --record ~/.local/state/bento/local-ci.md
scripts/local-ci.sh --ref my-branch --auto origin/main --dry-run
scripts/local-ci.sh --full --desktop-native --benchmarks
```

The exit code is 0 when every step passes, 1 when any step fails, and 2 for a usage error. When a step fails, the later steps of that component are recorded as `SKIP`, and the other components still run. Environment overrides: `BENTO_JAVA17`, `BENTO_BUILD_PYTHON`, `BENTO_ANDROID_WHEELS`, `BENTO_CI_NODE_DIR`, `ANDROID_HOME`, `ANDROID_AVD_HOME`, `BENTO_AVD`, `BENTO_EMULATOR_LOCK`, `BENTO_EMULATOR_LOCK_WAIT`, `BENTO_CI_ROOT`, `BENTO_CI_MEM_*`, `BENTO_CI_PYTEST_WORKERS`.

## 8. Releases and the dormant workflows

Releases of record are made locally with `scripts/release/bento-release` ([releasing](releasing.md)): one product version in `VERSION` (checked against every manifest by the `release` component), signed tags `vX.Y.Z` (desktop, CLI, backend) and `android-vX.Y.Z`, a dry-run build by default into `dist/release/<version>/`, `SHA256SUMS` signed with `ssh-keygen -Y sign`, CycloneDX SBOMs, release notes from `CHANGELOG.md`, and an explicit `publish` step (`gh release create --draft`, inventory check, then publish). A release build requires a `PASS` entry in the evidence log for the release commit (or one with the same tree). Windows and macOS packages are built on those systems with the same tool and merged with `bento-release import`.

`.github/workflows/*.yml` are kept but trigger only on `workflow_dispatch`, so nothing queues or fails on pushes, PRs, tags or schedules. Version bumps use `bento-release version bump`.
