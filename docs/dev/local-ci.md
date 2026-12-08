# Local CI

GitHub Actions runs the merge checks on every pull request and push to `main` ([continuous integration](ci.md)); the aggregate `CI result` check is what `main` requires. `scripts/local-ci.sh` runs the same checks on your machine, in a throwaway worktree and within a RAM budget, and it is the only place for what Actions does not do:

- the Android emulator journeys and benchmarks locally (`--journeys`, `--benchmarks`, `--full`; journeys also run in `android-journeys.yml` on GitHub Actions);
- the linux-x64 desktop package (`--desktop-native`) on demand, without waiting for a runner;
- a quick check before pushing;
- the recorded `PASS` evidence that `bento-release build --release` requires before a signed release ([evidence log](#4-evidence-log)).

The result is a markdown summary and, with `--record`, an entry in a local evidence log. Contributors do not need to paste the summary into pull requests; maintainers ask for it on Android changes that the emulator journeys should cover, and record it for release commits.

Linting is part of CI too: run `make lint` (Ruff for Python, Biome for TypeScript/JavaScript/CSS) before the script; the pre-commit hooks (`make pre-commit-install`) run the same tools on every commit.

| `scripts/local-ci.sh` component          | GitHub Actions job (`ci.yml` unless noted)                                        |
| ---------------------------------------- | --------------------------------------------------------------------------------- |
| `make lint`                              | `Lint`                                                                            |
| `--backend`                              | `Backend`                                                                         |
| `--web`                                  | `Web`                                                                             |
| `--desktop`                              | `Desktop`                                                                         |
| `--relay`                                | `Relay`                                                                           |
| `--site`                                 | `Site and docs`                                                                   |
| `--release`                              | `Release tool`                                                                    |
| `uv run scripts/readme/build.py --check` | `README`                                                                          |
| `--android-fast`                         | `Android` (only when Android, backend or design tokens change; always on `main`)  |
| `--android-full`                         | `android.yml` (Android lint, build-logic tests, both ABIs, instrumented-test APK) |
| `--desktop-native`                       | `desktop-native.yml` (also Windows and macOS)                                     |
| `--journeys`                             | `android-journeys.yml` (6 parallel KVM emulator jobs on `ubuntu-24.04`)           |
| `--benchmarks`                           | none: benchmarks run only locally                                                 |
| none                                     | `DCO`, CodeQL, Scorecard, dependency review                                       |

Git LFS is required: the Android Roborazzi screenshot goldens are LFS files, and `scripts/local-ci.sh` refuses to start without `git lfs` (run `git lfs install`).

## 1. What the script does

`scripts/local-ci.sh` checks out the commit under test in a throwaway detached worktree (`~/.cache/bento-local-ci/wt/<sha>-<ts>`), so it never touches your working checkout, and removes it at exit (`--keep` keeps it). Every step runs under `systemd-run --user --scope -p MemoryMax=…` at `nice 10`, with one log per step in `~/.cache/bento-local-ci/runs/<sha>-<ts>/`. At the end it writes a markdown summary (`summary.md`) with the commit, tree, toolchain, a pass/fail/duration/count row per step, and failure tails.

| Flag               | Commands                                                                                                                                                                                                                                                       | Mem cap           | Approx. time                                |
| ------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------- | ------------------------------------------- |
| `--backend`        | `uv sync --project apps/api --frozen --extra dev --extra desktop`; `cd apps/api && uv run --frozen pytest` (pytest-xdist, `--basetemp` in `$TMPDIR`, per-worker SQLite migration template)                                                                     | 4G                | ~0.5–1 min                                  |
| `--backend-smoke`  | `pytest tests/smoke tests/api/android`                                                                                                                                                                                                                         | 4G                | seconds                                     |
| `--web`            | cached/clean `node_modules`; `npm run check:api`; `npm test` + `npm run build` in parallel                                                                                                                                                                                          | 2G                | ~15–20 s                                    |
| `--desktop`        | cached/clean `node_modules`; `npm test` + `npm run build:main` in parallel                                                                                                                                                                                     | 2G                | ~5–10 s                                     |
| `--desktop-native` | `write-build-config.mjs`; `npm --prefix apps/desktop run make`; `smoke:packaged`; `verify:artifacts` (linux-x64 unsigned package)                                                                                                                              | 4G                | ~10–20 min                                  |
| `--site`           | `node scripts/build.mjs && node --test test/*.test.mjs` (includes the docs link checker)                                                                                                                                                                       | 2G                | seconds                                     |
| `--relay`          | cached/clean `node_modules`; `npm run typecheck` + `npm test` in parallel                                                                                                                                                                                      | 2G                | ~8–15 s                                     |
| `--release`        | release tool: unittest suite, version and CHANGELOG checks (`scripts/release`)                                                                                                                                                                                 | -                 | seconds                                     |
| `--android-affected` | fast branch check: drift checks, ktlint/detekt/unit/Roborazzi only for changed modules + `:app:assembleDebug` (falls back to `--android-fast` when core/build files change)                                                                                  | 5.5G              | ~30–90 s warm                               |
| `--android-fast`   | generators; `:core:designsystem:verifyBentoGenerated :core:api:checkOpenApiDrift ktlintCheck detekt testDebugUnitTest verifyRoborazziDebug :app:assembleDebug`                                                                                                 | 5.5G              | ~1.5–3 min warm                             |
| `--android-full`   | generators; `-p build-logic :convention:test`; combined `check :core:designsystem-lint:test :app:assembleDebug :app:assembleRelease :app:assembleDebugAndroidTest -PbentoAbis=arm64-v8a,x86_64`                                                               | 5.5G              | ~6–10 min                                   |
| `--journeys`       | under the emulator flock: boot the AVD if none is attached, `:app:connectedDebugAndroidTest` (without the journey classes) and then, in a separate Gradle run so the two never share the device, `:smoke:connectedCheck` (without `StartupBenchmark`); then each feature's `e2e/run_journeys.sh` (backup, photo backup, trust, files), which clears the app and starts its host harness per journey and boots its own AVD; outputs in `<run>/journeys-*` | 7G (AVD included) | ~40–60 min + lock wait |
| `--benchmarks`     | `:smoke:connectedCheck` with `StartupBenchmark`; `:feature:photos-benchmark:connectedCheck`                                                                                                                                                                    | 7G                | ~15–25 min                                  |

Every step also has a timeout (`--step-timeout`, default 45 min; 2 h for Android, emulator and desktop-native steps). Under memory pressure vitest/workerd can report errors and then hang instead of exiting, and a hung step must not hold the emulator lock forever.

Toolchain the script pins:

- Node 24 (default `~/.local/share/mise/installs/node/24`, override with `BENTO_CI_NODE_DIR`). Desktop's `engines` is `<26`.
- `uv` with `--frozen`.
- JDK 17 temurin (`BENTO_JAVA17`) and `-PbentoBuildPython` = uv's CPython 3.13 (`BENTO_BUILD_PYTHON`).
- Gradle with `--no-daemon` inside the systemd memory scope (so no idle daemon holds RAM or keeps the scope open; set `BENTO_CI_GRADLE_DAEMON=1` only when running without scopes), `--max-workers` scaled to host CPUs (up to 6 in Wave 2, 3 when overlapping), `-XX:+UseParallelGC` (`-Xmx3g` on >=14 GB hosts, `-Xmx2g` below), and `-Pkotlin.compiler.execution.strategy=in-process`.
- The Android cp313 wheels are not in git. They are symlinked from the main checkout's `apps/android/python-wheels/dist` (`BENTO_ANDROID_WHEELS`). `local.properties` is written with `sdk.dir`.

What the script does not cover, and where it is covered instead:

- Windows and macOS desktop packages cannot be built on a Linux machine. `desktop-native.yml` builds and smoke-tests them on GitHub-hosted runners; release packages for those systems come from `release-build.yml` or from those machines (see [releasing](releasing.md)).
- The emulator runs one API level (35 in the defaults), not a matrix. `android-journeys.yml` runs the 6 journey lanes on GitHub-hosted `ubuntu-24.04` KVM runners; benchmarks (`--benchmarks`) stay local.
- Nothing local runs on a schedule; the weekly Android, desktop-native and Scorecard runs happen in Actions ([continuous integration](ci.md)).

## 2. Running within a RAM budget and caching

By default (`--parallel`, turn off with `--serial`), `local-ci.sh` uses a **2-wave adaptive scheduler**:

- **Wave 1 (fast lanes, CPU-budgeted):** `backend` (`pytest -n min(8, max(2, CPUs/2)) --dist worksteal`) and `release` run in parallel with the TS lane (`web`, `desktop`, `site`, `relay`, each running tests with capped Vitest workers alongside build/typecheck so total threads stay within the CPU core budget with zero starvation).
- **Wave 2 (heavy lanes):** Android (`android-affected` / `android-fast` / `android-full` / `journeys` / `benchmarks`) and `desktop-native` run once Wave 1 finishes so Gradle/PyInstaller get the full RAM and CPU budget without swap thrashing. If `MemAvailable >= BENTO_CI_OVERLAP_MIN_MB` (default `12000` MB), Wave 1 and Wave 2 overlap automatically.
- **Cross-run coordination:** Wave 2 holds `~/.cache/bento-local-ci/heavy.lock` so concurrent agents or worktrees queue cleanly instead of OOMing each other. Every step closes the script's lock file descriptors (`6`–`9`: `node_modules` cache, heavy lane, Android slot, emulator) before spawning children so background daemons (`adb`, Gradle, `emulator`, `aapt2`) cannot inherit locks, and waiting runs log the PID and command holding the lock.

Caching (bypass both with `--no-cache`):

- **Subtree PASS cache (`~/.cache/bento-local-ci/pass-cache/`):** each component is fingerprinted by its relevant git tree/blob hashes, toolchain versions, and the script hash. Unchanged components report `PASS (0s) cached from <sha>` instead of re-running. `--full` disables this cache by default so release gates always run fresh (pass `--cache` to opt in).
- **`node_modules` reflink cache (`~/.cache/bento-local-ci/nm/`):** keyed by `package-lock.json` SHA-256 and Node version, cloned into the throwaway worktree with `cp -a --reflink=auto` (instant zero-copy on Btrfs/APFS/XFS; clean copy elsewhere).
- **Throwaway worktree without LFS smudge:** non-Android worktrees are checked out with `GIT_LFS_SKIP_SMUDGE=1` so `--light` and `--backend` do not materialize the ~1,290 Android Roborazzi PNGs.
- **Reusable Android slot (`~/.cache/bento-local-ci/android-slot`):** held under `android-slot.lock`, preserving Gradle/Kotlin build outputs across runs (`--fresh-android` forces a cold build).

### Machine-local tuning (keep hardware-specific settings out of git)

Because Bento is open source, hardware-specific knobs (GPU backend for the emulator, AVD Quick Boot snapshot, custom Gradle heap/forks, PyInstaller work cache) belong in `~/.config/bento/local-ci.env` (override path with `BENTO_CI_ENV`, ignore with `--no-local-env`), which `scripts/local-ci.sh` sources automatically if present:

```sh
# Example ~/.config/bento/local-ci.env (use := so explicit CLI/env overrides still win)
: "${BENTO_CI_PYTEST_WORKERS:=6}"
: "${BENTO_CI_GRADLE_WORKERS:=6}"
: "${BENTO_CI_GRADLE_TEST_FORKS:=2}"
: "${BENTO_EMULATOR_GPU:=host}"
: "${BENTO_PYINSTALLER_WORK_DIR:=$HOME/.cache/bento-local-ci/pyinstaller-work}"
```

Rules of thumb on a machine with 16 GB RAM:

- Do not run more than one Gradle build outside the script while `local-ci.sh` is running (`heavy.lock` only coordinates runs of `local-ci.sh`).
- Journeys and benchmarks take the emulator lock (`BENTO_EMULATOR_LOCK`, default `~/.cache/bento-android-emulator.lock`). If another process holds it, the step waits up to `BENTO_EMULATOR_LOCK_WAIT` (3600 s) rather than failing.
- Do not run `gradle --stop` on a shared machine: other builds' daemons may be live.
- Disk: caches live under `~/.cache/bento-local-ci/` (`android-slot`, `nm`, `pass-cache`, `runs`). Prune `runs` or `nm` when they grow, or delete `android-slot` (followed by `git worktree prune`) to reclaim build outputs.
- Memory ceilings can be tuned with `BENTO_CI_MEM_{BACKEND,TS,GRADLE,EMULATOR,DESKTOP_NATIVE}` (systemd `MemoryMax` values such as `4G`).

## 3. What runs when

Presets: `--light` (backend web desktop site relay release), `--merge` (light + android-fast), `--full` (light + android-full + journeys). `--auto <base>` picks components from the paths changed in `<base>...<ref>`; a backend source change also selects android-fast, because of OpenAPI drift and the embedded engine. With no component flags the script runs `--auto origin/main`. `--dry-run` prints the plan without running anything.

| Moment                          | Check                                                                                        | Command                                           |
| ------------------------------- | -------------------------------------------------------------------------------------------- | ------------------------------------------------- |
| Before every push               | `make lint`, plus the pre-commit/pre-push hooks                                              | `make lint`                                       |
| While iterating on a branch     | Only what your change touches                                                                | `scripts/local-ci.sh --auto origin/main`          |
| Docs-only change                | Site lane (runs the docs link checker)                                                       | `scripts/local-ci.sh --site`                      |
| Before opening a PR (optional)  | `--light` for web/backend/desktop/relay changes; `--merge` when Android or `apps/api` changed | `scripts/local-ci.sh --merge`                     |
| Android change with UI journeys | Emulator journeys (also run on `main` and via `workflow_dispatch` in `android-journeys.yml`) | `scripts/local-ci.sh --android-fast --journeys`   |
| Release candidate               | Full run with journeys (and `--desktop-native` / `--benchmarks` when relevant), recorded      | `scripts/local-ci.sh --full --record …`           |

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

Work reaches `main` as a squash-merged pull request. A repository ruleset on `main` requires the `CI result` check from GitHub Actions and linear history; maintainers may fast-forward a mechanical multi-commit PR (admins can bypass the ruleset for that push). Practical flow:

1. Rebase or merge `main` into your branch and run `make lint` (optionally the section 3 command that fits the change).
2. Push and open the PR; wait for `CI result` to be green. For Android changes with UI impact, a maintainer runs `--journeys` locally and may add the summary to the PR.
3. Squash-merge. The squash has a new SHA but the same tree as the tested head, so local evidence recorded for the head still applies as long as `main` did not move in between; if it did, run the script again after merging `main`.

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
scripts/local-ci.sh --android-affected --fail-fast
scripts/local-ci.sh --full --desktop-native --benchmarks
```

The exit code is 0 when every step passes, 1 when any step fails, and 2 for a usage error. When a step fails, the later steps of that component are recorded as `SKIP` (or all remaining steps with `--fail-fast`), and the other components still run. Environment overrides: `BENTO_CI_ENV`, `BENTO_JAVA17`, `BENTO_BUILD_PYTHON`, `BENTO_ANDROID_WHEELS`, `BENTO_CI_NODE_DIR`, `ANDROID_HOME`, `ANDROID_AVD_HOME`, `BENTO_AVD`, `BENTO_EMULATOR_GPU`, `BENTO_EMULATOR_SNAPSHOT`, `BENTO_EMULATOR_LOCK`, `BENTO_EMULATOR_LOCK_WAIT`, `BENTO_CI_ROOT`, `BENTO_CI_OVERLAP_MIN_MB`, `BENTO_CI_MEM_*`, `BENTO_CI_PYTEST_WORKERS`, `BENTO_CI_GRADLE_{DAEMON,IDLE_MS,WORKERS,JVMARGS,TEST_FORKS}`, `BENTO_PYINSTALLER_WORK_DIR`.

## 8. Releases

Releases of record are made locally with `scripts/release/bento-release` ([releasing](releasing.md)): one product version in `VERSION` (checked against every manifest by the `release` component), signed tags `vX.Y.Z` (desktop, CLI, backend) and `android-vX.Y.Z`, a dry-run build by default into `dist/release/<version>/`, `SHA256SUMS` signed with `ssh-keygen -Y sign`, CycloneDX SBOMs, release notes from `CHANGELOG.md`, and an explicit `publish` step (`gh release create --draft`, inventory check, then publish). A release build requires a `PASS` entry in the evidence log for the release commit (or one with the same tree), in addition to a green CI run on `main`. Version bumps use `bento-release version bump`.

Windows, macOS and Linux arm64 packages are built either on those machines or by the manual `release-build.yml` workflow, unsigned, and merged with `bento-release import`. Signing keys never go into GitHub Actions: signing happens on the maintainer's machine ([continuous integration](ci.md#security)).
