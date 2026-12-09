#!/usr/bin/env bash
# Local CI for Bento: the GitHub Actions checks plus emulator journeys and release evidence. See docs/dev/local-ci.md.
#
# Checks out <ref> in a throwaway detached worktree, runs the selected components with per-step memory
# limits, writes one log per step and a markdown summary ready to paste into a PR or append to the
# local evidence log (outside the repository).
#
#   scripts/local-ci.sh [--ref <sha|branch>] [components...] [options]
#
# Components (mirror .github/workflows/*.yml and the pre-push hooks):
#   --backend          uv sync --frozen --extra dev --extra desktop; pytest (whole suite, pytest-xdist workers)
#   --backend-smoke    pytest tests/smoke + tests/api/android (seconds, not the whole suite)
#   --web              cached/clean node_modules; vitest + build (parallel)
#   --desktop          cached/clean node_modules; vitest + tsc main process (parallel)
#   --desktop-native   linux-x64 "unsigned package": make, smoke:packaged, verify:artifacts (heavy)
#   --site             node build + node --test (includes the docs link checker)
#   --relay            cached/clean node_modules; typecheck + vitest (parallel)
#   --release          release tool: unittest suite, version/CHANGELOG checks (scripts/release, seconds)
#   --engine           apps/engine (Rust): cargo fmt --check, cargo check --all-targets, cargo test (heavy lane)
#   --android-affected fast branch check: drift checks, ktlint/detekt/unit/Roborazzi for changed modules + assembleDebug
#   --android-fast     generators, drift (tokens/icons/OpenAPI), ktlint, detekt, unit + Roborazzi, assembleDebug
#   --android-full     CI "checks" job: build-logic tests, check (incl. lint) + assembleDebug/Release both ABIs + androidTest
#   --journeys         instrumented app + smoke on the shared AVD, under the emulator flock
#   --benchmarks       Macrobenchmark StartupBenchmark + photos journeys/benchmarks (emulator, slow)
# Presets:
#   --light            backend web desktop site relay release, plus engine when apps/engine or ci.yml changed
#                      since origin/main (the path filter of ci.yml's Engine job; --merge/--full too)
#   --merge            light + android-fast
#   --full             light + android-full + journeys (disables pass-cache unless --cache is also given)
#   --auto <base>      pick components from the paths changed in <base>...<ref>
#   (none given)       same as --auto origin/main
# Options:
#   --dry-run          print the plan and commands; create nothing, run nothing
#   --parallel         (default) Wave 1 (TS sub-lanes + Python + Release in parallel) -> Wave 2 (Android/heavy),
#                      or overlap both waves when MemAvailable >= BENTO_CI_OVERLAP_MIN_MB
#   --serial           run components strictly one after another
#   --fresh-android    build Android in the throwaway worktree instead of the reusable slot (cold Gradle)
#   --no-daemon        disable Gradle's short-idle daemon (force --no-daemon)
#   --no-cache         bypass both the subtree PASS cache and the node_modules reflink cache
#   --cache            force-enable the subtree PASS cache (even with --full)
#   --fail-fast        abort remaining steps/waves on the first failure
#   --no-local-env     ignore ~/.config/bento/local-ci.env machine-local overrides
#   --record <file>    append the summary to <file> (e.g. ~/.local/state/bento/local-ci.md; keep it out of the repo)
#   --log-dir <dir>    default: ~/.cache/bento-local-ci/runs/<short-sha>-<timestamp>
#   --keep             keep the temporary worktree (default: removed at exit)
#   --min-free-mb <n>  override MemAvailable threshold for overlapping Wave 2 with Wave 1
#   --mem-wait <s>     serial mode: how long to wait for memory before proceeding with a warning (default 600)
#   --pytest-workers <n> pytest-xdist workers (default: min(8, max(2, CPUs/2)); 0 = no xdist)
#   --step-timeout <s> kill a step after this long (default 2700; Android/emulator/desktop-native 7200)
#   --android-engine <python|rust>
#                      embedded backend for every Android component and the journeys (-PbentoEngine; default
#                      python). rust needs cargo-ndk, the Android Rust targets and the `ndkEngine` NDK; it skips the
#                      Python wheels and builds libbento_ffi.so in Gradle with BENTO_CI_CARGO_JOBS (capped at 2)
#
# Machine-local overrides: if ~/.config/bento/local-ci.env (or $BENTO_CI_ENV) exists, it is sourced before
# defaults are computed. Use `${VAR:=value}` in that file so explicit CLI/env overrides still win.
#
# Environment overrides: BENTO_CI_ENV, BENTO_JAVA17, BENTO_BUILD_PYTHON, BENTO_ANDROID_WHEELS,
# BENTO_CI_NODE_DIR, ANDROID_HOME, ANDROID_AVD_HOME, BENTO_AVD, BENTO_EMULATOR_GPU, BENTO_EMULATOR_SNAPSHOT,
# BENTO_EMULATOR_LOCK, BENTO_EMULATOR_LOCK_WAIT, BENTO_CI_ROOT, BENTO_CI_OVERLAP_MIN_MB,
# BENTO_CI_MEM_{BACKEND,TS,GRADLE,EMULATOR,DESKTOP_NATIVE,ENGINE}, BENTO_CI_PYTEST_WORKERS,
# BENTO_CI_GRADLE_{DAEMON,IDLE_MS,WORKERS,JVMARGS,TEST_FORKS}, BENTO_PYINSTALLER_WORK_DIR,
# BENTO_CI_CARGO_TARGET_DIR, BENTO_CI_CARGO_JOBS, BENTO_ANDROID_ENGINE.
set -uo pipefail

SELF="$(readlink -f "${BASH_SOURCE[0]}")"
COMPONENT_ORDER=(backend backend-smoke release web desktop desktop-native site relay engine android-affected android-fast android-full journeys benchmarks)

die() { printf 'local-ci: %s\n' "$*" >&2; exit 2; }
log() { printf '[local-ci %s] %s\n' "$(date +%H:%M:%S)" "$*" >&2; }

# Identify PIDs holding a lock file open (excluding this process and its caller) so stale lock holders are obvious.
lock_holder_info() {
  local lockfile=$1 real_lock pids="" pid cmd out="" caller_pid=""
  real_lock="$(readlink -f "$lockfile" 2>/dev/null || printf '%s' "$lockfile")"
  caller_pid="$(awk -F') ' '{split($2,a," "); print a[2]}' "/proc/$BASHPID/stat" 2>/dev/null || true)"
  if command -v fuser >/dev/null 2>&1; then
    pids="$({ fuser "$real_lock" 2>/dev/null | tr -s ' ' '\n' | grep -E '^[0-9]+$' || true; } 6>&- 7>&- 8>&- 9>&-)"
  fi
  if [[ -z "$pids" && -d /proc ]]; then
    local fd_link
    for fd_link in /proc/[0-9]*/fd/*; do
      [[ "$(readlink -f "$fd_link" 2>/dev/null || true)" == "$real_lock" ]] || continue
      pid="${fd_link#/proc/}"; pid="${pid%%/*}"
      pids+="${pids:+$'\n'}$pid"
    done
  fi
  if [[ -n "$pids" ]]; then
    while IFS= read -r pid; do
      [[ -z "$pid" || "$pid" == "$$" || "$pid" == "$BASHPID" || "$pid" == "$caller_pid" ]] && continue
      kill -0 "$pid" 2>/dev/null || continue
      if [[ -r "/proc/$pid/cmdline" ]]; then
        cmd="$(tr '\0' ' ' <"/proc/$pid/cmdline" 2>/dev/null | sed 's/[[:space:]]*$//' || true)"
      else
        cmd=""
      fi
      [[ -z "$cmd" ]] && cmd="$(ps -p "$pid" -o args= 2>/dev/null || echo 'unknown')"
      out+="${out:+, }pid $pid (${cmd:0:120})"
    done < <(printf '%s\n' "$pids" | sort -u)
  fi
  if [[ -n "$out" ]]; then printf 'held by %s' "$out"; else printf 'holder unknown'; fi
}

# Pre-scan for --no-local-env before sourcing machine-local overrides.
NO_LOCAL_ENV=0
for arg in "$@"; do [[ "$arg" == "--no-local-env" ]] && NO_LOCAL_ENV=1; done
LOCAL_ENV_FILE="${BENTO_CI_ENV:-${XDG_CONFIG_HOME:-$HOME/.config}/bento/local-ci.env}"
LOADED_LOCAL_ENV=""
if (( ! NO_LOCAL_ENV )) && [[ -r "$LOCAL_ENV_FILE" ]]; then
  # shellcheck disable=SC1090
  source "$LOCAL_ENV_FILE"
  LOADED_LOCAL_ENV="$LOCAL_ENV_FILE"
fi

# ---------------------------------------------------------------- hardware & toolchain defaults
CPUS="$(nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 4)"
MEM_TOTAL_GB="$(awk '/^MemTotal:/ {printf "%d", int($2/1048576)}' /proc/meminfo 2>/dev/null || echo 16)"

JAVA17="${BENTO_JAVA17:-$HOME/.local/share/mise/installs/java/temurin-17}"
BUILD_PY="${BENTO_BUILD_PYTHON:-$HOME/.local/share/uv/python/cpython-3.13-linux-x86_64-gnu/bin/python3.13}"
SDK="${ANDROID_HOME:-$HOME/Android/Sdk}"
export ANDROID_AVD_HOME="${ANDROID_AVD_HOME:-$HOME/.config/.android/avd}"
AVD="${BENTO_AVD:-bento_spike_api35}"
EMU_GPU="${BENTO_EMULATOR_GPU:-swiftshader_indirect}"
EMU_SNAPSHOT="${BENTO_EMULATOR_SNAPSHOT:-}"
EMU_LOCK="${BENTO_EMULATOR_LOCK:-$HOME/.cache/bento-android-emulator.lock}"
EMU_LOCK_WAIT="${BENTO_EMULATOR_LOCK_WAIT:-3600}"
CI_ROOT="${BENTO_CI_ROOT:-$HOME/.cache/bento-local-ci}"

GRADLE_DAEMON="${BENTO_CI_GRADLE_DAEMON:-0}"
GRADLE_IDLE_MS="${BENTO_CI_GRADLE_IDLE_MS:-180000}"
DEFAULT_GRADLE_WORKERS=$(( CPUS / 2 ))
(( DEFAULT_GRADLE_WORKERS > 6 )) && DEFAULT_GRADLE_WORKERS=6
(( DEFAULT_GRADLE_WORKERS < 2 )) && DEFAULT_GRADLE_WORKERS=2
GRADLE_WORKERS="${BENTO_CI_GRADLE_WORKERS:-$DEFAULT_GRADLE_WORKERS}"
if [[ -n "${BENTO_CI_GRADLE_JVMARGS:-}" ]]; then
  GRADLE_JVMARGS="$BENTO_CI_GRADLE_JVMARGS"
elif (( MEM_TOTAL_GB >= 14 )); then
  GRADLE_JVMARGS="-Xmx3g -XX:MaxMetaspaceSize=1g -XX:+UseParallelGC -Dfile.encoding=UTF-8"
else
  GRADLE_JVMARGS="-Xmx2g -XX:+UseParallelGC -Dfile.encoding=UTF-8"
fi
GRADLE_TEST_FORKS="${BENTO_CI_GRADLE_TEST_FORKS:-}"

# Memory ceilings per step (systemd user scope).
MEM_BACKEND="${BENTO_CI_MEM_BACKEND:-4G}" MEM_TS="${BENTO_CI_MEM_TS:-2G}"
MEM_GRADLE="${BENTO_CI_MEM_GRADLE:-5500M}" MEM_EMULATOR="${BENTO_CI_MEM_EMULATOR:-7G}"
MEM_DESKTOP_NATIVE="${BENTO_CI_MEM_DESKTOP_NATIVE:-4G}"
MEM_ENGINE="${BENTO_CI_MEM_ENGINE:-6G}"
# Persistent Cargo target dir: the throwaway worktree would otherwise compile the whole engine cold every run.
CARGO_TARGET="${BENTO_CI_CARGO_TARGET_DIR:-$CI_ROOT/cargo-target/engine}"
# rustc peaks at ~1 GB per job on the engine's larger crates; keep the 6G scope from OOM-killing the build.
DEFAULT_CARGO_JOBS=$(( CPUS / 4 ))
(( DEFAULT_CARGO_JOBS > 4 )) && DEFAULT_CARGO_JOBS=4
(( DEFAULT_CARGO_JOBS < 2 )) && DEFAULT_CARGO_JOBS=2
CARGO_JOBS="${BENTO_CI_CARGO_JOBS:-$DEFAULT_CARGO_JOBS}"
# Overlap Wave 1 (TS+Python) with Wave 2 (Android) only on high-RAM hosts with >=12 GB free.
OVERLAP_MIN_MB="${BENTO_CI_OVERLAP_MIN_MB:-12000}"
DEFAULT_TS_WORKERS=$(( CPUS / 4 ))
(( DEFAULT_TS_WORKERS > 4 )) && DEFAULT_TS_WORKERS=4
(( DEFAULT_TS_WORKERS < 2 )) && DEFAULT_TS_WORKERS=2
TS_VITEST_WORKERS="${BENTO_CI_TS_WORKERS:-$DEFAULT_TS_WORKERS}"
RELAY_VITEST_WORKERS=$(( TS_VITEST_WORKERS > 2 ? 2 : TS_VITEST_WORKERS ))

node_dir() {
  if [[ -n "${BENTO_CI_NODE_DIR:-}" ]]; then echo "$BENTO_CI_NODE_DIR"; return; fi
  local d="$HOME/.local/share/mise/installs/node/24/bin"
  if [[ -x "$d/node" ]]; then echo "$d"; return; fi
  if command -v mise >/dev/null && d="$(mise where node@24 2>/dev/null)/bin" && [[ -x "$d/node" ]]; then echo "$d"; return; fi
  echo ""
}

# ---------------------------------------------------------------- internal: run a command holding the emulator
emulator_run() {
  local adb="$SDK/platform-tools/adb" emu="$SDK/emulator/emulator"
  # Run adb without our lock fds (6: node_modules cache, 7: heavy lane, 8: Android slot, 9: emulator): a server
  # forked while one is open keeps that lock until it exits, which blocks every later run.
  _adb() { "$adb" "$@" 6>&- 7>&- 8>&- 9>&-; }
  _adb start-server >/dev/null 2>&1
  mkdir -p "$(dirname "$EMU_LOCK")"
  exec 9>"$EMU_LOCK"
  if ! flock -n 9; then
    log "waiting for emulator lock $EMU_LOCK (max ${EMU_LOCK_WAIT}s; $(lock_holder_info "$EMU_LOCK"))"
    flock -w "$EMU_LOCK_WAIT" 9 || {
      echo "emulator lock not acquired within ${EMU_LOCK_WAIT}s ($(lock_holder_info "$EMU_LOCK"))"
      return 75
    }
  fi
  local serial started=0
  serial="$(_adb devices | awk '/^emulator-[0-9]+\tdevice$/ {print $1; exit}')"
  if [[ -z "$serial" ]]; then
    local emu_args=(-avd "$AVD" -no-window -no-audio -no-snapshot-save -no-boot-anim -gpu "$EMU_GPU")
    [[ -n "$EMU_SNAPSHOT" ]] && emu_args+=(-snapshot "$EMU_SNAPSHOT")
    log "booting AVD $AVD (gpu=$EMU_GPU${EMU_SNAPSHOT:+, snapshot=$EMU_SNAPSHOT})"
    "$emu" "${emu_args[@]}" \
      >"${LOCAL_CI_STEP_LOG:-${TMPDIR:-/tmp}/bento-local-ci-emulator}.emulator" 2>&1 6>&- 7>&- 8>&- 9>&- &
    started=1
    local t=0
    until [[ "$(_adb shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" == "1" ]]; do
      sleep 2; t=$((t + 2))
      (( t > 420 )) && { echo "AVD did not boot in 420s"; kill %1 2>/dev/null; return 1; }
    done
    serial="$(_adb devices | awk '/^emulator-[0-9]+\tdevice$/ {print $1; exit}')"
  fi
  log "using $serial"
  export ANDROID_SERIAL="$serial"
  _adb shell settings put global window_animation_scale 0 >/dev/null 2>&1
  _adb shell settings put global transition_animation_scale 0 >/dev/null 2>&1
  _adb shell settings put global animator_duration_scale 0 >/dev/null 2>&1
  "$@" 6>&- 7>&- 8>&- 9>&-
  local rc=$?
  if (( started )); then _adb -s "$serial" emu kill >/dev/null 2>&1; wait 2>/dev/null; fi
  return "$rc"
}
if [[ "${1:-}" == "__emulator-run" ]]; then shift; emulator_run "$@"; exit $?; fi

# ---------------------------------------------------------------- internal: a feature's e2e/run_journeys.sh
# The journey classes need a cleared app, a host harness (fake cloud, relay, desktops) and an app locale per test, so
# they run through their feature scripts (one `am instrument` per journey), which boot and stop their own AVD.
journey_script() {
  local adb="$SDK/platform-tools/adb"
  _adb() { "$adb" "$@" 6>&- 7>&- 8>&- 9>&-; }
  _adb start-server >/dev/null 2>&1 # see emulator_run
  mkdir -p "$(dirname "$EMU_LOCK")"
  exec 9>"$EMU_LOCK"
  if ! flock -n 9; then
    log "waiting for emulator lock $EMU_LOCK (max ${EMU_LOCK_WAIT}s; $(lock_holder_info "$EMU_LOCK"))"
    flock -w "$EMU_LOCK_WAIT" 9 || {
      echo "emulator lock not acquired within ${EMU_LOCK_WAIT}s ($(lock_holder_info "$EMU_LOCK"))"
      return 75
    }
  fi
  if _adb devices | grep -qE '^emulator-[0-9]+[[:space:]]+device$'; then
    echo "an emulator is already running: the journey scripts boot their own AVD ($AVD); stop it and rerun"
    return 1
  fi
  ANDROID_HOME="$SDK" AVD="$AVD" BENTO_EMULATOR_GPU="$EMU_GPU" "$@" 6>&- 7>&- 8>&- 9>&-
}
if [[ "${1:-}" == "__journey-script" ]]; then shift; journey_script "$@"; exit $?; fi

# ---------------------------------------------------------------- arguments
STEP_TIMEOUT="${BENTO_CI_STEP_TIMEOUT:-2700}" STEP_TIMEOUT_LONG="${BENTO_CI_STEP_TIMEOUT_LONG:-7200}"
REF=HEAD DRY_RUN=0 PARALLEL=1 KEEP=0 RECORD="" LOG_DIR="" AUTO_BASE="" MIN_FREE_MB="" MEM_WAIT=600
FRESH_ANDROID=0 USE_CACHE=1 EXPLICIT_CACHE=0 USE_NM_CACHE=1 FAIL_FAST=0 ENGINE_IF_CHANGED=0
ANDROID_ENGINE="${BENTO_ANDROID_ENGINE:-python}"
DEFAULT_PYTEST_WORKERS=$(( CPUS / 2 ))
(( DEFAULT_PYTEST_WORKERS > 8 )) && DEFAULT_PYTEST_WORKERS=8
(( DEFAULT_PYTEST_WORKERS < 2 )) && DEFAULT_PYTEST_WORKERS=2
PYTEST_WORKERS="${BENTO_CI_PYTEST_WORKERS:-$DEFAULT_PYTEST_WORKERS}"
SLOT="$CI_ROOT/android-slot"
HEAVY_LOCK="$CI_ROOT/heavy.lock"
PASS_CACHE_DIR="$CI_ROOT/pass-cache"
NM_CACHE_DIR="$CI_ROOT/nm"

declare -A WANT=()
want() { local c; for c in "$@"; do WANT[$c]=1; done; }
while (( $# )); do
  case "$1" in
    --ref) REF="${2:?}"; shift ;;
    --backend|--backend-smoke|--release|--web|--desktop|--desktop-native|--site|--relay|--engine|--android-affected|--android-fast|--android-full|--journeys|--benchmarks)
      want "${1#--}" ;;
    --light) want backend web desktop site relay release; ENGINE_IF_CHANGED=1 ;;
    --merge) want backend web desktop site relay release android-fast; ENGINE_IF_CHANGED=1 ;;
    --full)
      want backend web desktop site relay release android-full journeys
      ENGINE_IF_CHANGED=1
      (( ! EXPLICIT_CACHE )) && USE_CACHE=0
      ;;
    --auto) AUTO_BASE="${2:?}"; shift ;;
    --dry-run) DRY_RUN=1 ;;
    --parallel) PARALLEL=1 ;;
    --serial) PARALLEL=0 ;;
    --fresh-android) FRESH_ANDROID=1 ;;
    --no-daemon) GRADLE_DAEMON=0 ;;
    --no-cache) USE_CACHE=0; USE_NM_CACHE=0; EXPLICIT_CACHE=1 ;;
    --cache) USE_CACHE=1; EXPLICIT_CACHE=1 ;;
    --fail-fast) FAIL_FAST=1 ;;
    --no-local-env) ;;
    --pytest-workers) PYTEST_WORKERS="${2:?}"; shift ;;
    --keep) KEEP=1 ;;
    --record) RECORD="$(readlink -m "${2:?}")"; shift ;;
    --log-dir) LOG_DIR="$(readlink -m "${2:?}")"; shift ;;
    --min-free-mb) MIN_FREE_MB="${2:?}"; OVERLAP_MIN_MB="$MIN_FREE_MB"; shift ;;
    --mem-wait) MEM_WAIT="${2:?}"; shift ;;
    --step-timeout) STEP_TIMEOUT="${2:?}"; STEP_TIMEOUT_LONG="${2:?}"; shift ;;
    --android-engine) ANDROID_ENGINE="${2:?}"; shift ;;
    -h|--help) sed -n '2,/^set -uo/p' "$SELF" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1 (see --help)" ;;
  esac
  shift
done

[[ "$ANDROID_ENGINE" == python || "$ANDROID_ENGINE" == rust ]] || die "--android-engine must be python or rust"
REPO="$(git rev-parse --show-toplevel 2>/dev/null)" || die "run inside the Bento repository"
SHA="$(git -C "$REPO" rev-parse --verify "$REF^{commit}" 2>/dev/null)" || die "cannot resolve ref '$REF'"
SHORT="${SHA:0:10}"
TREE="$(git -C "$REPO" rev-parse "$SHA^{tree}")"
SUBJECT="$(git -C "$REPO" log -1 --format=%s "$SHA")"
SELF_HASH="$(git -C "$REPO" hash-object "$SELF" | cut -c1-10)"

if (( ! ${#WANT[@]} )) && [[ -z "$AUTO_BASE" ]]; then
  AUTO_BASE=origin/main
  log "no component given: --auto $AUTO_BASE"
fi
if [[ -n "$AUTO_BASE" ]]; then
  BASE_SHA="$(git -C "$REPO" merge-base "$AUTO_BASE" "$SHA")" || die "cannot resolve --auto base '$AUTO_BASE'"
  while IFS= read -r p; do
    case "$p" in
      apps/api/src/*|apps/api/migrations/*|apps/api/uv.lock) want backend android-fast release ;;
      apps/api/pyproject.toml) want backend release ;;
      apps/api/*) want backend ;;
      apps/web/src/styles/tokens.css) want web desktop android-fast ;;
      apps/web/package.json|apps/web/package-lock.json) want web desktop release ;;
      apps/web/*) want web desktop ;;
      apps/desktop/package.json|apps/desktop/package-lock.json) want desktop release ;;
      apps/desktop/src/shared/contracts.ts) want desktop web ;;
      apps/desktop/*) want desktop ;;
      apps/site/*|docs/*|README.md|*/README.md) want site ;;
      apps/relay/*) want relay ;;
      apps/engine/*) want engine ;;
      apps/android/app/build.gradle.kts) want android-fast release ;;
      apps/android/core/api/openapi.json) want web android-fast ;;
      apps/android/*) want android-fast ;;
      scripts/release/*|VERSION|CHANGELOG.md) want release ;;
      .github/workflows/ci.yml) want backend web desktop site relay release engine ;;
      scripts/local-ci.sh|.github/*|Makefile|.pre-commit-config.yaml) want backend web desktop site relay release ;;
      scripts/build-engine.sh) want engine ;;
      scripts/*) want backend ;;
    esac
  done < <(git -C "$REPO" diff --name-only "$BASE_SHA" "$SHA")
fi
# Presets run the Rust engine only when it (or ci.yml) changed since origin/main, like ci.yml's path filter.
if (( ENGINE_IF_CHANGED )) && [[ -z "${WANT[engine]:-}" ]]; then
  if ENGINE_BASE="$(git -C "$REPO" merge-base origin/main "$SHA" 2>/dev/null)"; then
    if [[ -n "$(git -C "$REPO" diff --name-only "$ENGINE_BASE" "$SHA" -- apps/engine .github/workflows/ci.yml)" ]]; then
      want engine
    else
      log "engine: apps/engine unchanged since origin/main, skipped (pass --engine to run it)"
    fi
  else
    want engine
  fi
fi
(( ${#WANT[@]} )) || die "no component selected: nothing under the auto rules changed (pass components, e.g. --light or --merge)"

SELECTED=()
for c in "${COMPONENT_ORDER[@]}"; do [[ -n "${WANT[$c]:-}" ]] && SELECTED+=("$c"); done

needs_node=0 needs_android=0
for c in "${SELECTED[@]}"; do
  case "$c" in web|desktop|desktop-native|site|relay|android-*) needs_node=1 ;; esac
  case "$c" in android-*|journeys|benchmarks) needs_android=1 ;; esac
done

# Android screenshot goldens are in Git LFS; require git-lfs whenever Android components are selected.
if (( needs_android )); then
  git lfs version >/dev/null 2>&1 || die "git-lfs is required for Android screenshot goldens; install it and run 'git lfs install'"
fi

NODE_DIR="$(node_dir)"
if (( needs_node )) && [[ -z "$NODE_DIR" ]]; then
  die "Node 24 not found (CI uses 24; desktop refuses 26). Run: mise install node@24, or set BENTO_CI_NODE_DIR"
fi
if [[ -n "${WANT[engine]:-}" ]] && ! command -v cargo >/dev/null 2>&1; then
  die "cargo not found: the engine component needs a Rust toolchain (rustup, stable; see docs/dev/local-ci.md)"
fi

STAMP="$(date +%Y%m%d-%H%M%S)"
DRY_TMP=""
if (( DRY_RUN )) && [[ -z "$LOG_DIR" ]]; then DRY_TMP="$(mktemp -d)"; LOG_DIR="$DRY_TMP"; fi
LOG_DIR="${LOG_DIR:-$CI_ROOT/runs/$SHORT-$STAMP}"
WT="$CI_ROOT/wt/$SHORT-$STAMP"
RESULTS="$LOG_DIR/results.tsv"
NOTES="$LOG_DIR/notes.txt"
META_LOCK="$LOG_DIR/.meta.lock"

# ---------------------------------------------------------------- helpers
record() {
  (
    flock 200
    printf '%s\t%s\t%s\t%s\t%s\n' "$@" >>"$RESULTS"
  ) 200>"$META_LOCK"
}
note() {
  (
    flock 200
    printf '%s\n' "$*" >>"$NOTES"
  ) 200>"$META_LOCK"
  log "$*"
}

mem_available_mb() { awk '/^MemAvailable:/ {print int($2/1024)}' /proc/meminfo 2>/dev/null || echo 8192; }

HAVE_SCOPE=0
systemd-run --user --scope -q --collect true >/dev/null 2>&1 && HAVE_SCOPE=1
limited() {   # limited <mem> <cmd...>
  local mem=$1; shift
  # Close lock fds (6: nm cache, 7: heavy lane, 8: Android slot, 9: emulator) so child daemons never inherit locks.
  if (( HAVE_SCOPE )); then
    systemd-run --user --scope -q --collect -p "MemoryMax=$mem" -p MemorySwapMax=1G -p CPUWeight=50 -- \
      nice -n 10 "$@" 6>&- 7>&- 8>&- 9>&-
  else
    nice -n 10 "$@" 6>&- 7>&- 8>&- 9>&-
  fi
}

with_heavy_lock() {
  (( DRY_RUN )) && { "$@"; return $?; }
  mkdir -p "$(dirname "$HEAVY_LOCK")"
  (
    exec 7>"$HEAVY_LOCK"
    if ! flock -n 7; then
      log "waiting for heavy-lane lock $HEAVY_LOCK ($(lock_holder_info "$HEAVY_LOCK"))"
      flock 7
    fi
    "$@" 6>&- 7>&- 8>&- 9>&-
  )
}

detail_from_log() {
  local f=$1 d=""
  d="$(grep -aE '^=+ .*([0-9]+ (passed|failed)).* in [0-9.]+s' "$f" | tail -1 | sed -E 's/^=+ //; s/ =+$//')"
  [[ -z "$d" ]] && d="$(grep -aE '^[0-9]+ (passed|failed)' "$f" | tail -1)"
  [[ -z "$d" ]] && d="$(grep -aE '^ +Tests +[0-9]' "$f" | tail -1 | sed -E 's/\x1b\[[0-9;]*m//g; s/^ +//; s/ +/ /g')"
  if [[ -z "$d" ]] && grep -aqE '^(#|ℹ) (pass|fail) ' "$f"; then
    d="node --test: $(grep -aE '^(#|ℹ) pass ' "$f" | awk '{s+=$3} END {print s+0}') pass, $(grep -aE '^(#|ℹ) fail ' "$f" | awk '{s+=$3} END {print s+0}') fail"
  fi
  if [[ -z "$d" ]] && grep -aqE '^test result: ' "$f"; then
    d="cargo test: $(grep -aE '^test result: ' "$f" | grep -aoE '[0-9]+ passed' | awk '{s+=$1} END {print s+0}') passed, $(grep -aE '^test result: ' "$f" | grep -aoE '[0-9]+ failed' | awk '{s+=$1} END {print s+0}') failed"
  fi
  [[ -z "$d" ]] && d="$(grep -aE '^BUILD (SUCCESSFUL|FAILED) in' "$f" | tail -1)"
  [[ -z "$d" ]] && d="$(grep -aE '^Ran [0-9]+ tests? in' "$f" | tail -1)"
  if grep -aqE '^[0-9]+ tests completed' "$f"; then d="$d; $(grep -aE '^[0-9]+ tests completed' "$f" | tail -1)"; fi
  printf '%s' "${d//|//}"
}

# step <component> <name> <mem> <cwd-relative-to-worktree> <shell command>
step() {
  local comp=$1 name=$2 mem=$3 rel=$4 cmd=$5
  local cwd="${STEP_ROOT:-$WT}/$rel" logf="$LOG_DIR/$comp--$name.log"
  if [[ -e "$LOG_DIR/.failed-$comp" ]]; then record "$comp" "$name" SKIP 0 "earlier step failed"; return 1; fi
  if [[ -e "$LOG_DIR/.abort" ]]; then record "$comp" "$name" SKIP 0 "aborted (--fail-fast)"; return 1; fi
  if (( DRY_RUN )); then
    printf '  %-16s %-20s mem<=%-5s cwd=%s\n      %s\n' "$comp" "$name" "$mem" "${rel:-.}" "$cmd"
    record "$comp" "$name" DRY 0 ""
    return 0
  fi
  log "$comp/$name ..."
  { printf '# %s/%s @ %s\n# cwd: %s\n# cmd: %s\n# mem: %s\n\n' "$comp" "$name" "$SHA" "$cwd" "$cmd" "$mem"; } >"$logf"
  local t0=$SECONDS rc
  local tmo=$STEP_TIMEOUT
  case "$comp" in android-*|journeys|benchmarks|desktop-native|engine) tmo=$STEP_TIMEOUT_LONG ;; esac
  LOCAL_CI_STEP_LOG="$logf" limited "$mem" timeout -k 30 "$tmo" bash -c "cd \"$cwd\" && $cmd" </dev/null >>"$logf" 2>&1 6>&- 7>&- 8>&- 9>&-
  rc=$?
  local dt=$((SECONDS - t0)) detail
  detail="$(detail_from_log "$logf")"
  if (( rc == 0 )); then
    record "$comp" "$name" PASS "$dt" "$detail"; log "$comp/$name PASS (${dt}s) $detail"
  else
    (( rc == 124 )) && detail="timed out after ${tmo}s (hung?) $detail"
    (( rc == 137 )) && detail="killed (exit 137: memory limit $mem or timeout kill) $detail"
    record "$comp" "$name" FAIL "$dt" "exit $rc; $detail"; log "$comp/$name FAIL (${dt}s) -> $logf"
    : >"$LOG_DIR/.failed-$comp"
    (( FAIL_FAST )) && : >"$LOG_DIR/.abort"
  fi
  return "$rc"
}

# Content-addressed node_modules cache using CoW reflinks where supported (Btrfs/APFS/XFS).
NPM_CI='npm ci --prefer-offline --no-audit --no-fund'
install_node_modules() {
  local comp=$1 step_name=$2 rel=$3 pkg_key=$4
  local root="${STEP_ROOT:-$WT}"
  local target_dir="$root/$rel"
  if (( ! USE_NM_CACHE || DRY_RUN )); then
    step "$comp" "$step_name" "$MEM_TS" "$rel" "$NPM_CI"
    return $?
  fi
  local lockf="$target_dir/package-lock.json"
  if [[ ! -f "$lockf" ]]; then
    step "$comp" "$step_name" "$MEM_TS" "$rel" "$NPM_CI"
    return $?
  fi
  local lock_sha key entry
  lock_sha="$(sha256sum "$lockf" | awk '{print substr($1,1,16)}')"
  key="${pkg_key}-${NODE_VER}-${lock_sha}"
  entry="$NM_CACHE_DIR/$key"
  mkdir -p "$NM_CACHE_DIR"
  if [[ -f "$entry/.ready" ]]; then
    local t0=$SECONDS
    rm -rf "$target_dir/node_modules"
    if cp -a --reflink=auto "$entry/node_modules" "$target_dir/node_modules" 2>/dev/null; then
      local dt=$((SECONDS - t0))
      record "$comp" "$step_name" PASS "$dt" "cached node_modules ($key)"
      log "$comp/$step_name PASS (${dt}s) cached node_modules ($key)"
      return 0
    fi
  fi
  # Populate cache under per-key flock so parallel runs never race.
  (
    exec 6>"$NM_CACHE_DIR/$key.lock"
    if ! flock -n 6; then
      log "waiting for node_modules cache lock $NM_CACHE_DIR/$key.lock ($(lock_holder_info "$NM_CACHE_DIR/$key.lock"))"
      flock 6
    fi
    if [[ ! -f "$entry/.ready" ]]; then
      step "$comp" "$step_name" "$MEM_TS" "$rel" "$NPM_CI" || exit 1
      local staging="$NM_CACHE_DIR/.staging-$key-$$"
      rm -rf "$staging" "$entry"
      mkdir -p "$staging"
      if cp -a --reflink=auto "$target_dir/node_modules" "$staging/node_modules" 2>/dev/null; then
        touch "$staging/.ready"
        mv "$staging" "$entry"
      else
        rm -rf "$staging"
      fi
    else
      local t0=$SECONDS
      rm -rf "$target_dir/node_modules"
      cp -a --reflink=auto "$entry/node_modules" "$target_dir/node_modules" || exit 1
      local dt=$((SECONDS - t0))
      record "$comp" "$step_name" PASS "$dt" "cached node_modules ($key)"
      log "$comp/$step_name PASS (${dt}s) cached node_modules ($key)"
    fi
  )
}

# ---------------------------------------------------------------- subtree PASS cache
git_obj() { git -C "$REPO" rev-parse "$SHA:$1" 2>/dev/null || printf 'missing'; }

component_fingerprint() {
  local comp=$1 payload=""
  case "$comp" in
    backend|backend-smoke)
      payload="c=$comp|api=$(git_obj apps/api)|ver=$(git_obj VERSION)|uv=$UV_VER|self=$SELF_HASH"
      ;;
    release)
      payload="c=$comp|rel=$(git_obj scripts/release)|ver=$(git_obj VERSION)|chg=$(git_obj CHANGELOG.md)|py=$(git_obj apps/api/pyproject.toml)|web=$(git_obj apps/web/package.json)|desk=$(git_obj apps/desktop/package.json)|and=$(git_obj apps/android/app/build.gradle.kts)|self=$SELF_HASH"
      ;;
    web)
      payload="c=$comp|web=$(git_obj apps/web)|bridge=$(git_obj apps/desktop/src/shared/contracts.ts)|node=$NODE_VER|self=$SELF_HASH"
      ;;
    desktop)
      payload="c=$comp|desk=$(git_obj apps/desktop)|web=$(git_obj apps/web)|node=$NODE_VER|self=$SELF_HASH"
      ;;
    desktop-native)
      payload="c=$comp|desk=$(git_obj apps/desktop)|web=$(git_obj apps/web)|api=$(git_obj apps/api)|ver=$(git_obj VERSION)|node=$NODE_VER|uv=$UV_VER|self=$SELF_HASH"
      ;;
    site)
      payload="c=$comp|site=$(git_obj apps/site)|docs=$(git_obj docs)|readme=$(git_obj README.md)|node=$NODE_VER|self=$SELF_HASH"
      ;;
    relay)
      payload="c=$comp|relay=$(git_obj apps/relay)|node=$NODE_VER|self=$SELF_HASH"
      ;;
    engine)
      payload="c=$comp|engine=$(git_obj apps/engine)|rust=$RUST_VER|self=$SELF_HASH"
      ;;
    android-fast|android-full)
      local wheels_sig="missing"
      [[ -d "$WHEELS" ]] && wheels_sig="$(ls -1 "$WHEELS" 2>/dev/null | sort | sha256sum | awk '{print substr($1,1,12)}')"
      payload="c=$comp|and=$(git_obj apps/android)|apisrc=$(git_obj apps/api/src)|apimig=$(git_obj apps/api/migrations)|apilock=$(git_obj apps/api/uv.lock)|apipy=$(git_obj apps/api/pyproject.toml)|tok=$(git_obj apps/web/src/styles/tokens.css)|webpkg=$(git_obj apps/web/package.json)|ver=$(git_obj VERSION)|wheels=$wheels_sig|java=$JAVA_VER|node=$NODE_VER|self=$SELF_HASH"
      [[ "$ANDROID_ENGINE" == rust ]] && payload+="|eng=rust|engine=$(git_obj apps/engine)|rust=$RUST_VER"
      ;;
    *)
      return 1
      ;;
  esac
  printf '%s' "$payload" | sha256sum | awk '{print $1}'
}

is_cache_hit() {
  local comp=$1
  (( ! USE_CACHE || DRY_RUN )) && return 1
  local fp
  fp="$(component_fingerprint "$comp")" || return 1
  [[ -s "$PASS_CACHE_DIR/${comp}-${fp}.tsv" ]]
}

cache_hit() {
  local comp=$1
  is_cache_hit "$comp" || return 1
  local fp
  fp="$(component_fingerprint "$comp")" || return 1
  local f="$PASS_CACHE_DIR/${comp}-${fp}.tsv"
  local orig_sha orig_detail
  IFS=$'\t' read -r orig_sha orig_detail <"$f"
  [[ -n "$orig_sha" ]] || return 1
  record "$comp" cached PASS 0 "cached PASS from $orig_sha${orig_detail:+ ($orig_detail)}"
  log "$comp PASS (0s) cached from $orig_sha"
  return 0
}

cache_store() {
  local comp=$1
  (( DRY_RUN )) && return 0
  [[ -e "$LOG_DIR/.failed-$comp" || -e "$LOG_DIR/.abort" ]] && return 0
  local fp
  fp="$(component_fingerprint "$comp")" || return 0
  # Collect concise details of this component's passed steps.
  local summary_detail
  summary_detail="$(awk -F'\t' -v c="$comp" '$1 == c && $3 == "PASS" && $5 != "" {print $2 ": " $5}' "$RESULTS" | paste -sd '; ' -)"
  mkdir -p "$PASS_CACHE_DIR"
  printf '%s\t%s\n' "$SHORT" "${summary_detail:0:220}" >"$PASS_CACHE_DIR/${comp}-${fp}.tsv.tmp.$$"
  mv -f "$PASS_CACHE_DIR/${comp}-${fp}.tsv.tmp.$$" "$PASS_CACHE_DIR/${comp}-${fp}.tsv"
}

run_component() {
  local comp=$1
  if cache_hit "$comp"; then return 0; fi
  "c_$comp"
  local rc=$?
  (( rc == 0 )) && cache_store "$comp"
  return "$rc"
}

# ---------------------------------------------------------------- Gradle command builder
build_gradlew() {
  local workers="${1:-$GRADLE_WORKERS}"
  local flags=(--console=plain "--max-workers=$workers" "-Dorg.gradle.jvmargs=$GRADLE_JVMARGS"
    -Pkotlin.compiler.execution.strategy=in-process)
  if (( GRADLE_DAEMON )); then
    flags+=(--daemon "-Dorg.gradle.daemon.idletimeout=$GRADLE_IDLE_MS")
  else
    flags+=(--no-daemon)
  fi
  [[ -n "$GRADLE_TEST_FORKS" ]] && flags+=("-PbentoTestParallelForks=$GRADLE_TEST_FORKS")
  flags+=("-PbentoEngine=$ANDROID_ENGINE")
  # cargo runs inside the Gradle step's memory scope next to the Gradle JVM: at most 2 rustc jobs there.
  [[ "$ANDROID_ENGINE" == rust ]] && flags+=("-PbentoCargoJobs=$(( CARGO_JOBS > 2 ? 2 : CARGO_JOBS ))")
  printf './gradlew %s -PbentoBuildPython="$BENTO_BUILD_PYTHON"' "${flags[*]@Q}"
}

# ---------------------------------------------------------------- components
c_backend() {
  step backend uv-sync "$MEM_BACKEND" "" 'uv sync --project apps/api --frozen --extra dev --extra desktop' || return 1
  local xdist=""
  (( PYTEST_WORKERS > 0 )) && xdist=" -n $PYTEST_WORKERS --dist worksteal"
  local basetemp="${TMPDIR:-/tmp}/bento-pytest-$SHORT-$$"
  step backend pytest "$MEM_BACKEND" apps/api "uv run --frozen pytest -p no:cacheprovider --basetemp=\"$basetemp\"$xdist; rc=\$?; rm -rf \"$basetemp\"; exit \$rc"
}
c_backend-smoke() {
  step backend-smoke uv-sync "$MEM_BACKEND" "" 'uv sync --project apps/api --frozen --extra dev' || return 1
  local basetemp="${TMPDIR:-/tmp}/bento-pytest-smoke-$SHORT-$$"
  step backend-smoke pytest "$MEM_BACKEND" apps/api "uv run --frozen pytest -p no:cacheprovider --basetemp=\"$basetemp\" tests/smoke tests/api/android; rc=\$?; rm -rf \"$basetemp\"; exit \$rc"
}
c_release() {
  step release unittest "$MEM_BACKEND" scripts/release/tests 'python3 -m unittest discover -s . -p "test_*.py"'
  step release version-check "$MEM_BACKEND" "" 'scripts/release/bento-release version check && scripts/release/bento-release changelog check'
}
c_web() {
  if [[ ! -d "$WT/apps/web/node_modules" ]]; then
    install_node_modules web npm-ci apps/web web || return 1
  fi
  step web api-types "$MEM_TS" apps/web 'npm run check:api' || return 1
  local vitest_cmd="npm test -- --maxWorkers=$TS_VITEST_WORKERS"
  if (( PARALLEL && ! DRY_RUN )); then
    step web vitest "$MEM_TS" apps/web "$vitest_cmd" & local p1=$!
    step web build "$MEM_TS" apps/web 'npm run build' & local p2=$!
    local rc=0; wait "$p1" || rc=1; wait "$p2" || rc=1; return "$rc"
  else
    step web vitest "$MEM_TS" apps/web "$vitest_cmd"
    step web build "$MEM_TS" apps/web 'npm run build'
  fi
}
c_desktop() {
  if [[ ! -d "$WT/apps/web/node_modules" ]]; then
    install_node_modules desktop web-npm-ci apps/web web || return 1
  fi
  install_node_modules desktop npm-ci apps/desktop desktop || return 1
  local vitest_cmd="npm test -- --maxWorkers=$TS_VITEST_WORKERS"
  if (( PARALLEL && ! DRY_RUN )); then
    step desktop vitest "$MEM_TS" apps/desktop "$vitest_cmd" & local p1=$!
    step desktop tsc-main "$MEM_TS" apps/desktop 'npm run build:main' & local p2=$!
    local rc=0; wait "$p1" || rc=1; wait "$p2" || rc=1; return "$rc"
  else
    step desktop vitest "$MEM_TS" apps/desktop "$vitest_cmd"
    step desktop tsc-main "$MEM_TS" apps/desktop 'npm run build:main'
  fi
}
c_desktop-native() {
  [[ -d "$WT/apps/api/.venv" ]] ||
    step desktop-native uv-sync "$MEM_BACKEND" "" 'uv sync --project apps/api --frozen --extra dev --extra desktop'
  [[ -d "$WT/apps/web/node_modules" ]] || install_node_modules desktop-native web-npm-ci apps/web web
  [[ -d "$WT/apps/desktop/node_modules" ]] || install_node_modules desktop-native npm-ci apps/desktop desktop
  step desktop-native build-config "$MEM_TS" "" 'node apps/desktop/scripts/write-build-config.mjs'
  step desktop-native make "$MEM_DESKTOP_NATIVE" "" 'npm --prefix apps/desktop run make'
  step desktop-native smoke-packaged "$MEM_DESKTOP_NATIVE" "" 'npm --prefix apps/desktop run smoke:packaged'
  step desktop-native verify-artifacts "$MEM_TS" "" 'npm --prefix apps/desktop run verify:artifacts'
}
c_site() {
  step site test "$MEM_TS" apps/site 'npm test'
}
c_relay() {
  install_node_modules relay npm-ci apps/relay relay || return 1
  local vitest_cmd="npm test -- --maxWorkers=$RELAY_VITEST_WORKERS"
  if (( PARALLEL && ! DRY_RUN )); then
    step relay typecheck "$MEM_TS" apps/relay 'npm run typecheck' & local p1=$!
    step relay vitest "$MEM_TS" apps/relay "$vitest_cmd" & local p2=$!
    local rc=0; wait "$p1" || rc=1; wait "$p2" || rc=1; return "$rc"
  else
    step relay typecheck "$MEM_TS" apps/relay 'npm run typecheck'
    step relay vitest "$MEM_TS" apps/relay "$vitest_cmd"
  fi
}
c_engine() {
  # Mirrors ci.yml's Engine job. Clippy with -D warnings is not a gate yet (see docs/dev/ci.md).
  local cargo="CARGO_TARGET_DIR=\"$CARGO_TARGET\" CARGO_BUILD_JOBS=$CARGO_JOBS cargo"
  step engine fmt "$MEM_TS" apps/engine 'cargo fmt --all --check' || return 1
  step engine check "$MEM_ENGINE" apps/engine "$cargo check --workspace --all-targets --locked" || return 1
  step engine test "$MEM_ENGINE" apps/engine "$cargo test --workspace --locked"
}

android_prepare() {
  if [[ "$ANDROID_ENGINE" == rust ]]; then
    (( DRY_RUN )) && { printf '  %-16s %-20s rust engine: write local.properties (no wheels)\n' android prepare; return 0; }
    if ! cargo ndk --version >/dev/null 2>&1; then
      record "$1" prepare FAIL 0 "cargo-ndk missing (cargo install cargo-ndk --version 4.1.2 --locked)"
      : >"$LOG_DIR/.failed-$1"
      return 1
    fi
    printf 'sdk.dir=%s\n' "$SDK" >"${STEP_ROOT:-$WT}/apps/android/local.properties"
    return 0
  fi
  (( DRY_RUN )) && { printf '  %-16s %-20s link python-wheels/dist -> %s; write local.properties\n' android prepare "$WHEELS"; return 0; }
  [[ -d "$WHEELS" ]] || { record "$1" prepare FAIL 0 "no wheels at $WHEELS (python-wheels/build_all.sh)"; : >"$LOG_DIR/.failed-$1"; return 1; }
  local root="${STEP_ROOT:-$WT}"
  ln -sfn "$WHEELS" "$root/apps/android/python-wheels/dist"
  printf 'sdk.dir=%s\n' "$SDK" >"$root/apps/android/local.properties"
}

affected_android_tasks() {
  local base="${AUTO_BASE:-origin/main}" base_sha
  base_sha="$(git -C "$REPO" merge-base "$base" "$SHA" 2>/dev/null)" || { echo ""; return; }
  local -A mods=()
  local fallback=0 p mod
  while IFS= read -r p; do
    case "$p" in
      apps/android/build-logic/*|apps/android/gradle/*|apps/android/build.gradle.kts|apps/android/settings.gradle.kts|apps/android/gradle.properties|apps/api/src/*|apps/web/src/styles/tokens.css)
        fallback=1; break ;;
      apps/android/app/*) mods[":app"]=1 ;;
      apps/android/core/*/*)
        mod=":core:$(printf '%s' "$p" | cut -d/ -f4)"
        mods["$mod"]=1 ;;
      apps/android/feature/*/*)
        mod=":feature:$(printf '%s' "$p" | cut -d/ -f4)"
        mods["$mod"]=1 ;;
      apps/android/smoke/*) mods[":smoke"]=1 ;;
    esac
  done < <(git -C "$REPO" diff --name-only "$base_sha" "$SHA")
  if (( fallback || ${#mods[@]} == 0 || ${#mods[@]} > 6 )); then
    echo ""
    return
  fi
  local tasks=(:core:designsystem:verifyBentoGenerated :core:api:checkOpenApiDrift)
  for mod in "${!mods[@]}"; do
    tasks+=("$mod:ktlintCheck" "$mod:detekt" "$mod:testDebugUnitTest")
    if [[ -d "${STEP_ROOT:-$WT}/apps/android/${mod#:}" ]]; then
      local mod_dir="${mod#:}"; mod_dir="${mod_dir//:/\/}"
      if grep -q 'libs\.plugins\.roborazzi' "${STEP_ROOT:-$WT}/apps/android/$mod_dir/build.gradle.kts" 2>/dev/null; then
        tasks+=("$mod:verifyRoborazziDebug")
      fi
    fi
  done
  tasks+=(:app:assembleDebug)
  printf '%s ' "${tasks[@]}"
}

c_android-affected() {
  android_prepare android-affected || return 1
  install_node_modules android-affected generators-install apps/android/scripts android-scripts || return 1
  step android-affected generators "$MEM_TS" apps/android 'npm test --prefix scripts' || return 1
  local gw tasks
  gw="$(build_gradlew "$ACTIVE_GRADLE_WORKERS")"
  tasks="$(affected_android_tasks)"
  if [[ -z "$tasks" ]]; then
    note "android-affected: core/build files changed -> running full android-fast task set"
    tasks=":core:designsystem:verifyBentoGenerated :core:api:checkOpenApiDrift ktlintCheck detekt testDebugUnitTest verifyRoborazziDebug :app:assembleDebug"
  else
    note "android-affected: scoped tasks -> $tasks"
  fi
  step android-affected gradle "$MEM_GRADLE" apps/android "$gw $tasks"
}
c_android-fast() {
  android_prepare android-fast || return 1
  install_node_modules android-fast generators-install apps/android/scripts android-scripts || return 1
  step android-fast generators "$MEM_TS" apps/android 'npm test --prefix scripts' || return 1
  local gw
  gw="$(build_gradlew "$ACTIVE_GRADLE_WORKERS")"
  step android-fast gradle "$MEM_GRADLE" apps/android "$gw :core:designsystem:verifyBentoGenerated :core:api:checkOpenApiDrift ktlintCheck detekt testDebugUnitTest verifyRoborazziDebug :app:assembleDebug"
}
c_android-full() {
  android_prepare android-full || return 1
  install_node_modules android-full generators-install apps/android/scripts android-scripts || return 1
  step android-full generators "$MEM_TS" apps/android 'npm test --prefix scripts' || return 1
  local gw
  gw="$(build_gradlew "$ACTIVE_GRADLE_WORKERS")"
  step android-full build-logic "$MEM_GRADLE" apps/android "$gw -p build-logic :convention:test" || return 1
  # Combine check + assemble in one Gradle invocation so the build graph and Chaquopy ABIs are evaluated once.
  # SEC-10: release packaging needs a non-placeholder site host; CI uses a reserved .test host (never shipped).
  step android-full check-and-assemble "$MEM_GRADLE" apps/android "$gw check :core:designsystem-lint:test :app:assembleDebug :app:assembleRelease :app:assembleDebugAndroidTest -PbentoAbis=arm64-v8a,x86_64 -PbentoSiteHost=ci.bento.test -PbentoSiteUrl=https://ci.bento.test"
}
c_journeys() {
  [[ -n "${WANT[android-affected]:-}${WANT[android-fast]:-}${WANT[android-full]:-}" ]] || android_prepare journeys || return 1
  local gw
  gw="$(build_gradlew "$ACTIVE_GRADLE_WORKERS")"
  # In-process instrumented tests (engine smoke, keystore) and :smoke; the journey classes run per feature below.
  local skip="dev.bento.smoke.StartupBenchmark,dev.bento.app.BackupJourneysTest,dev.bento.app.PhotoBackupJourneysTest"
  skip+=",dev.bento.app.TrustJourneysTest,dev.bento.app.FilesJourneysTest"
  # Separate Gradle runs: in one run the two tasks share the emulator in parallel, and :app reinstalling
  # dev.bento.app kills the app :smoke is driving.
  step journeys connected "$MEM_EMULATOR" apps/android "\"$SELF\" __emulator-run $gw :app:connectedDebugAndroidTest -Pandroid.testInstrumentationRunnerArguments.notClass=$skip" || return 1
  step journeys smoke "$MEM_EMULATOR" apps/android "\"$SELF\" __emulator-run $gw :smoke:connectedCheck -Pandroid.testInstrumentationRunnerArguments.notClass=dev.bento.smoke.StartupBenchmark" || return 1
  local photo="p01_onlyCameraPreselected p02_firstPhotoOnEmptyRoll p03_whatsappOnlyNew p08_trashedStaysTrashed"
  photo+=" p09_pick40AndLeave p12_editedOnPhone"
  step journeys backup "$MEM_EMULATOR" apps/android "OUT=\"$LOG_DIR/journeys-backup\" \"$SELF\" __journey-script feature/settings/e2e/run_journeys.sh" || return 1
  step journeys photo-backup "$MEM_EMULATOR" apps/android "CLASS=PhotoBackupJourneysTest OUT=\"$LOG_DIR/journeys-photo-backup\" \"$SELF\" __journey-script feature/settings/e2e/run_journeys.sh $photo" || return 1
  step journeys trust "$MEM_EMULATOR" apps/android "OUT=\"$LOG_DIR/journeys-trust\" \"$SELF\" __journey-script feature/pairing/e2e/run_journeys.sh" || return 1
  step journeys files "$MEM_EMULATOR" apps/android "OUT=\"$LOG_DIR/journeys-files\" \"$SELF\" __journey-script feature/files/e2e/run_journeys.sh"
}
c_benchmarks() {
  [[ -n "${WANT[android-affected]:-}${WANT[android-fast]:-}${WANT[android-full]:-}${WANT[journeys]:-}" ]] || android_prepare benchmarks || return 1
  local gw
  gw="$(build_gradlew "$ACTIVE_GRADLE_WORKERS")"
  step benchmarks startup "$MEM_EMULATOR" apps/android "\"$SELF\" __emulator-run $gw :smoke:connectedCheck -Pandroid.testInstrumentationRunnerArguments.class=dev.bento.smoke.StartupBenchmark"
  step benchmarks photos "$MEM_EMULATOR" apps/android "\"$SELF\" __emulator-run $gw :feature:photos-benchmark:connectedCheck"
}

# The reusable Android worktree: take its lock (another run may hold it), then check out $SHA keeping build outputs.
android_slot() {
  (( FRESH_ANDROID || DRY_RUN )) && return 1
  mkdir -p "$(dirname "$SLOT")"
  exec 8>"$SLOT.lock"
  if ! flock -n 8; then
    log "android: waiting for the Android slot $SLOT.lock ($(lock_holder_info "$SLOT.lock"))"
    flock 8
  fi
  if ! git -C "$SLOT" rev-parse --git-dir >/dev/null 2>&1 6>&- 7>&- 8>&- 9>&-; then
    rm -rf "$SLOT"; git -C "$REPO" worktree prune 6>&- 7>&- 8>&- 9>&-
    git -C "$REPO" worktree add --detach --quiet "$SLOT" "$SHA" 6>&- 7>&- 8>&- 9>&- || return 1
  else
    git -C "$SLOT" checkout --detach --quiet --force "$SHA" 6>&- 7>&- 8>&- 9>&- || return 1
  fi
  # Tracked files now match $SHA; drop untracked leftovers but keep Gradle/Kotlin outputs and caches.
  git -C "$SLOT" clean -ffdxq -e build/ -e .gradle/ -e .kotlin/ -e node_modules/ -e local.properties -e python-wheels/dist 6>&- 7>&- 8>&- 9>&-
  return 0
}

# ---------------------------------------------------------------- setup
MAIN_CHECKOUT="$(git -C "$REPO" worktree list --porcelain | awk '/^worktree / {print $2; exit}')"
WHEELS="${BENTO_ANDROID_WHEELS:-$MAIN_CHECKOUT/apps/android/python-wheels/dist}"
export JAVA_HOME="$JAVA17" BENTO_BUILD_PYTHON="$BUILD_PY" ANDROID_HOME="$SDK" ANDROID_SDK_ROOT="$SDK"
export CI=true UV_NO_PROGRESS=1 NO_COLOR=1 FORCE_COLOR=0
if (( ! GRADLE_DAEMON )); then export GRADLE_OPTS="-Dorg.gradle.daemon=false"; fi
# The Rust Android engine shares the engine component's persistent Cargo target dir (per-triple subdirectories).
[[ "$ANDROID_ENGINE" == rust ]] && export CARGO_TARGET_DIR="$CARGO_TARGET"
[[ -n "$NODE_DIR" ]] && export PATH="$NODE_DIR:$PATH"

UV_VER="$(uv --version 2>/dev/null | awk '{print $2}')"
NODE_VER="$(node -v 2>/dev/null || echo none)"
JAVA_VER="$("$JAVA17/bin/java" -version 2>&1 | awk -F'"' '/version/ {print $2; exit}')"
RUST_VER="$(rustc --version 2>/dev/null | awk '{print $2}')"
RUST_VER="${RUST_VER:-none}"

mkdir -p "$LOG_DIR"
: >"$RESULTS"; : >"$NOTES"; : >"$META_LOCK"

cleanup() {
  [[ -n "$DRY_TMP" ]] && rm -rf "$DRY_TMP"
  if (( ! DRY_RUN )) && [[ -d "$WT" ]]; then
    if (( KEEP )); then log "kept worktree $WT"
    else
      git -C "$REPO" worktree remove --force "$WT" >/dev/null 2>&1 || rm -rf "$WT"
      git -C "$REPO" worktree prune >/dev/null 2>&1 || true
    fi
  fi
}
trap cleanup EXIT
trap 'log "interrupted"; exit 130' INT TERM

log "ref $REF -> $SHA ($SUBJECT)"
[[ "$ANDROID_ENGINE" == rust ]] && note "android engine: rust (-PbentoEngine=rust)"
log "components: ${SELECTED[*]}$( (( PARALLEL )) && echo ' [parallel]')$( (( ! USE_CACHE )) && echo ' [no-cache]')$( (( DRY_RUN )) && echo ' [dry-run]')"
[[ -n "$LOADED_LOCAL_ENV" ]] && note "local overrides loaded: $LOADED_LOCAL_ENV"
log "logs: $LOG_DIR"

if (( DRY_RUN )); then
  echo "Plan for $SHORT (worktree would be $WT):"
else
  mkdir -p "$CI_ROOT/wt"
  # Skip Git LFS smudge (1,291 Android PNGs) in the throwaway worktree when Android uses the reusable slot.
  if (( FRESH_ANDROID )); then
    git -C "$REPO" worktree add --detach --quiet "$WT" "$SHA" || die "git worktree add failed"
  else
    GIT_LFS_SKIP_SMUDGE=1 git -C "$REPO" worktree add --detach --quiet "$WT" "$SHA" || die "git worktree add failed"
  fi
fi
(( HAVE_SCOPE )) || note "WARN systemd user scopes unavailable: memory limits not enforced"
if [[ " ${SELECTED[*]} " =~ \ (journeys|benchmarks)\  ]] && (( ! DRY_RUN )); then
  [[ -x "$SDK/emulator/emulator" ]] || note "WARN emulator binary missing under $SDK"
fi
for t in "$JAVA17/bin/java" "$BUILD_PY"; do
  [[ " ${SELECTED[*]} " =~ android|journeys|benchmarks ]] && [[ ! -x "$t" ]] && note "WARN missing $t"
done

# ---------------------------------------------------------------- run (2-wave adaptive scheduler)
T_START=$SECONDS
WAVE1_PY=() WAVE1_TS=() WAVE2_HEAVY=() WAVE2_ANDROID=()
for c in "${SELECTED[@]}"; do
  case "$c" in
    backend|backend-smoke|release) WAVE1_PY+=("$c") ;;
    web|desktop|site|relay) WAVE1_TS+=("$c") ;;
    desktop-native|engine) WAVE2_HEAVY+=("$c") ;;
    *) WAVE2_ANDROID+=("$c") ;;
  esac
done

run_wave1_ts() {
  (( ${#WAVE1_TS[@]} )) || return 0
  # Run TS packages sequentially (each runs vitest + build/typecheck in parallel with capped workers)
  # so TS finishes inside backend/pytest's wall time without oversubscribing CPU cores.
  local c; for c in "${WAVE1_TS[@]}"; do run_component "$c" || true; done
}

run_wave1_py() {
  (( ${#WAVE1_PY[@]} )) || return 0
  local c; for c in "${WAVE1_PY[@]}"; do run_component "$c" || true; done
}

run_wave2_android() {
  (( ${#WAVE2_ANDROID[@]} )) || return 0
  # Check if every selected Android component is already a cache hit before taking the slot/heavy lock.
  local all_cached=1 c
  if (( USE_CACHE && ! DRY_RUN )); then
    for c in "${WAVE2_ANDROID[@]}"; do
      if ! is_cache_hit "$c"; then all_cached=0; break; fi
    done
    if (( all_cached )); then
      for c in "${WAVE2_ANDROID[@]}"; do cache_hit "$c" || true; done
      return 0
    fi
  fi
  with_heavy_lock bash -c 'true' >/dev/null 2>&1 # touch lock dir
  (
    if (( ! DRY_RUN )); then
      mkdir -p "$(dirname "$HEAVY_LOCK")"
      exec 7>"$HEAVY_LOCK"
      if ! flock -n 7; then
        log "android: waiting for heavy-lane lock $HEAVY_LOCK ($(lock_holder_info "$HEAVY_LOCK"))"
        flock 7
      fi
    fi
    local STEP_ROOT=""
    if android_slot; then
      STEP_ROOT="$SLOT"
      note "android: reusable slot $SLOT (incremental Gradle, workers=$ACTIVE_GRADLE_WORKERS, daemon=$GRADLE_DAEMON)"
    fi
    for c in "${WAVE2_ANDROID[@]}"; do run_component "$c" || true; done
  )
}

run_wave2_heavy() {
  (( ${#WAVE2_HEAVY[@]} )) || return 0
  (
    if (( ! DRY_RUN )); then
      mkdir -p "$(dirname "$HEAVY_LOCK")"
      exec 7>"$HEAVY_LOCK"
      if ! flock -n 7; then
        log "heavy: waiting for heavy-lane lock $HEAVY_LOCK ($(lock_holder_info "$HEAVY_LOCK"))"
        flock 7
      fi
    fi
    local c; for c in "${WAVE2_HEAVY[@]}"; do run_component "$c" || true; done
  )
}

ACTIVE_GRADLE_WORKERS="$GRADLE_WORKERS"
OVERLAP=0
if (( PARALLEL && ! DRY_RUN )); then
  has_w1=$(( ${#WAVE1_PY[@]} + ${#WAVE1_TS[@]} > 0 ))
  has_w2=$(( ${#WAVE2_ANDROID[@]} + ${#WAVE2_HEAVY[@]} > 0 ))
  if (( has_w1 && has_w2 )) && (( $(mem_available_mb) >= OVERLAP_MIN_MB )); then
    OVERLAP=1
    (( ACTIVE_GRADLE_WORKERS > 3 )) && ACTIVE_GRADLE_WORKERS=3
    log "MemAvailable $(mem_available_mb) MB >= ${OVERLAP_MIN_MB} MB: overlapping Wave 1 and Wave 2"
  fi

  if (( OVERLAP )); then
    run_wave1_ts & p_ts=$!
    run_wave1_py & p_py=$!
    run_wave2_android & p_and=$!
    wait "$p_ts" "$p_py" "$p_and"
    run_wave2_heavy
  else
    # Wave 1: TS (parallel sub-lanes) + Python/Release in parallel.
    if (( has_w1 )); then
      run_wave1_ts & p_ts=$!
      run_wave1_py & p_py=$!
      wait "$p_ts" "$p_py"
    fi
    # Wave 2: Android / desktop-native with full RAM & CPU budget (no swap thrashing).
    if [[ ! -e "$LOG_DIR/.abort" ]]; then
      run_wave2_android
      run_wave2_heavy
    fi
  fi
else
  run_wave1_py
  run_wave1_ts
  run_wave2_android
  run_wave2_heavy
fi
T_TOTAL=$((SECONDS - T_START))

# ---------------------------------------------------------------- summary
fmt_dur() { local s=$1; (( s >= 60 )) && printf '%dm%02ds' $((s / 60)) $((s % 60)) || printf '%ds' "$s"; }
OVERALL=PASS
grep -q $'\tFAIL\t' "$RESULTS" && OVERALL=FAIL
(( DRY_RUN )) && OVERALL=DRY-RUN
SUMMARY="$LOG_DIR/summary.md"
{
  printf '### Local CI %s — `%s` (%s)\n\n' "$OVERALL" "$SHORT" "$REF"
  printf -- '- Commit `%s` · tree `%s` · %s\n' "$SHA" "$TREE" "$SUBJECT"
  printf -- '- Ran %s on %s (%s CPU, %s GB RAM) · total %s%s%s%s\n' "$(date -Iseconds)" "$(uname -sr)" "$CPUS" \
    "$MEM_TOTAL_GB" "$(fmt_dur "$T_TOTAL")" \
    "$( (( PARALLEL )) && echo "$( (( OVERLAP )) && echo ' · overlapped waves' || echo ' · 2-wave parallel' )" || echo ' · serial' )" \
    "$( [[ -n "${WANT[backend]:-}" ]] && (( PYTEST_WORKERS > 0 )) && echo " · pytest -n $PYTEST_WORKERS" )" \
    "$( (( ! USE_CACHE )) && echo ' · no-cache' )"
  printf -- '- Toolchain: uv %s · node %s · java %s · rust %s · script `%s`\n' "$UV_VER" "$NODE_VER" "$JAVA_VER" \
    "$RUST_VER" "$SELF_HASH"
  printf -- '- Logs: `%s`\n\n' "$LOG_DIR"
  printf '| Component | Step | Result | Time | Detail |\n|---|---|---|---|---|\n'
  for c in "${COMPONENT_ORDER[@]}"; do
    awk -F'\t' -v c="$c" '$1 == c' "$RESULTS" | while IFS=$'\t' read -r comp name status secs detail; do
      printf '| %s | %s | %s | %s | %s |\n' "$comp" "$name" "$status" "$(fmt_dur "$secs")" "$detail"
    done
  done
  if [[ -s "$NOTES" ]]; then printf '\n'; sed 's/^/> /' "$NOTES"; fi
  if [[ "$OVERALL" == FAIL ]]; then
    printf '\n<details><summary>Failure tails</summary>\n\n'
    awk -F'\t' '$3 == "FAIL" {print $1 "--" $2}' "$RESULTS" | while read -r f; do
      printf '`%s.log`\n```\n' "$f"; tail -n 25 "$LOG_DIR/$f.log" | sed -E 's/\x1b\[[0-9;]*m//g'; printf '```\n'
    done
    printf '</details>\n'
  fi
} >"$SUMMARY"
cat "$SUMMARY"
if [[ -n "$RECORD" ]] && (( ! DRY_RUN )); then
  mkdir -p "$(dirname "$RECORD")"
  { printf '\n'; cat "$SUMMARY"; } >>"$RECORD"
  log "appended summary to $RECORD"
fi
[[ "$OVERALL" == FAIL ]] && exit 1
exit 0
