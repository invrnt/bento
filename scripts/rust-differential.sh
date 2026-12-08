#!/usr/bin/env bash
# Differential suite: the Python HTTP API tests (apps/api/tests/api) against a running Rust engine.
# See docs/dev/rust-differential.md. Builds nothing: pass a bento-sidecar you built.
#
#   scripts/rust-differential.sh <path/to/bento-sidecar> [options] [paths...] [-- extra pytest args]
#   scripts/rust-differential.sh --python-control [options] [paths...]
#
# Options:
#   --all              run every test (default stops at the first failure, -x)
#   --jobs <1|2>       pytest-xdist workers (default 1; each test starts its own server, so keep it low)
#   --out <dir>        where the JUnit XML, console log and summary go
#                      (default: ${XDG_CACHE_HOME:-~/.cache}/bento/rust-differential/<timestamp>)
#   --worker           let the engine's in-process worker run (default: held off, like the in-process TestClient)
#   --python-control   run the harness against the Python launcher instead (`api --ephemeral` in a subprocess):
#                      separates harness artifacts from real Rust divergences
#   [paths...]         test paths under apps/api (default: tests/api)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
API_DIR="$ROOT/apps/api"
# Same environment as the backend CI job (pytest lives in the dev extra).
UV_EXTRAS=(--extra dev --extra desktop)

usage() { sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'; }

BIN=""
CONTROL=0
FAIL_FAST=1
JOBS=1
OUT=""
WORKER=0
PATHS=()
EXTRA=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --all) FAIL_FAST=0 ;;
    --jobs) JOBS="${2:?--jobs needs a value}"; shift ;;
    --out) OUT="${2:?--out needs a directory}"; shift ;;
    --worker) WORKER=1 ;;
    --python-control) CONTROL=1 ;;
    --) shift; EXTRA=("$@"); break ;;
    -*) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
    *)
      if [[ -z "$BIN" && $CONTROL -eq 0 && ${#PATHS[@]} -eq 0 ]]; then BIN="$1"; else PATHS+=("$1"); fi
      ;;
  esac
  shift
done

case "$JOBS" in
  1|2) ;;
  *) echo "--jobs must be 1 or 2 (every test starts a server process)" >&2; exit 2 ;;
esac
OUT="${OUT:-${XDG_CACHE_HOME:-$HOME/.cache}/bento/rust-differential/$(date +%Y%m%d-%H%M%S)}"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"

if [[ $CONTROL -eq 1 ]]; then
  [[ -z "$BIN" ]] || PATHS=("$BIN" ${PATHS[@]+"${PATHS[@]}"})
  PYTHON="$(cd "$API_DIR" && uv run "${UV_EXTRAS[@]}" python -c 'import sys; print(sys.executable)')"
  BIN="$OUT/python-sidecar"
  cat >"$BIN" <<EOF
#!/usr/bin/env bash
export PYTHONPATH="$API_DIR/src\${PYTHONPATH:+:\$PYTHONPATH}"
exec "$PYTHON" -c 'import sys; from bento.interfaces.desktop.launcher import main; sys.exit(main(tuple(sys.argv[1:])))' "\$@"
EOF
  chmod +x "$BIN"
  TARGET="python control ($PYTHON)"
else
  if [[ -z "$BIN" ]]; then
    echo "missing the bento-sidecar path" >&2
    usage >&2
    exit 2
  fi
  if [[ ! -x "$BIN" || -d "$BIN" ]]; then
    echo "not an executable: $BIN" >&2
    exit 2
  fi
  BIN="$(cd "$(dirname "$BIN")" && pwd)/$(basename "$BIN")"
  TARGET="$BIN"
fi

[[ ${#PATHS[@]} -gt 0 ]] || PATHS=(tests/api)
ARGS=(-o addopts= -p no:randomly -p no:cacheprovider -q -ra --junitxml="$OUT/junit.xml")
[[ $FAIL_FAST -eq 1 ]] && ARGS+=(-x)
[[ $JOBS -gt 1 ]] && ARGS+=(-n "$JOBS" --dist loadfile)

export BENTO_TEST_TARGET=rust
export BENTO_RUST_BIN="$BIN"
if [[ $WORKER -eq 1 ]]; then export BENTO_RUST_WORKER=1; else unset BENTO_RUST_WORKER; fi

echo "target: $TARGET"
echo "output: $OUT"
status=0
(cd "$API_DIR" && uv run "${UV_EXTRAS[@]}" pytest "${ARGS[@]}" "${PATHS[@]}" ${EXTRA[@]+"${EXTRA[@]}"}) 2>&1 | tee "$OUT/pytest.log" ||
  status=$?

if [[ -f "$OUT/junit.xml" ]]; then
  python3 - "$OUT/junit.xml" "$OUT/summary.md" "$TARGET" <<'PY'
import sys
import xml.etree.ElementTree as ET

junit, summary, target = sys.argv[1:4]
root = ET.parse(junit).getroot()
suites = [root] if root.tag == "testsuite" else list(root.iter("testsuite"))
counts = {"tests": 0, "failures": 0, "errors": 0, "skipped": 0}
failed: list[str] = []
python_only = 0
for suite in suites:
    for key in counts:
        counts[key] += int(suite.get(key, 0))
    for case in suite.iter("testcase"):
        name = f"{case.get('classname')}::{case.get('name')}"
        if case.find("failure") is not None or case.find("error") is not None:
            failed.append(name)
        skipped = case.find("skipped")
        if skipped is not None and "python_only" in (skipped.get("message") or ""):
            python_only += 1
passed = counts["tests"] - counts["failures"] - counts["errors"] - counts["skipped"]
lines = [
    "# Rust differential run",
    "",
    f"- target: `{target}`",
    f"- passed: {passed}, failed: {counts['failures']}, errors: {counts['errors']}, "
    f"skipped: {counts['skipped']} (python_only: {python_only})",
]
if failed:
    lines += ["", "## Failing", ""] + [f"- `{name}`" for name in failed]
with open(summary, "w", encoding="utf-8") as handle:
    handle.write("\n".join(lines) + "\n")
print("\n".join(lines))
PY
fi
exit "$status"
