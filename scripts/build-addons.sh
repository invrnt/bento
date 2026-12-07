#!/usr/bin/env bash
# Builds the downloadable optional runtime addon archives for this machine (Linux and macOS), with the
# exact names the addon manager downloads (apps/api/src/bento/adapters/runtime/addon_manager.py):
#
#   bento-ocr-<os>-<arch>.tar.gz            PyInstaller onedir of apps/api/packaging/bento-ocr.spec
#   bento-llama-server-<os>-<arch>.tar.gz   scripts/build-llama-server.sh output (pinned llama.cpp)
#
# <os>-<arch> are Node's names (linux|darwin, x64|arm64). Each executable is smoke-tested before it is
# archived. `bento-release build` runs this as its `addons` component; Windows is built there in Python.
#
#   scripts/build-addons.sh [--out dist/addons] [--only ocr|llama-server|all]
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$REPO_ROOT/dist/addons"
ONLY="all"

die() { echo "build-addons: $*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --out) OUT="${2:?--out needs a directory}"; shift 2 ;;
    --only) ONLY="${2:?--only needs ocr|llama-server|all}"; shift 2 ;;
    -h|--help) sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument $1" ;;
  esac
done
case "$ONLY" in
  all|ocr|llama-server) ;;
  *) die "--only must be ocr, llama-server, or all" ;;
esac

TARGET="$(bash "$REPO_ROOT/scripts/build-llama-server.sh" --print-target)"
[ -n "$TARGET" ] || die "could not determine the build target"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
# macOS tar would otherwise add AppleDouble `._*` entries for extended attributes.
export COPYFILE_DISABLE=1

build_ocr() {
  local work="$OUT/.work-ocr"
  rm -rf "$work"
  mkdir -p "$work"
  uv run --project "$REPO_ROOT/apps/api" --frozen --extra ocr --extra desktop \
    pyinstaller "$REPO_ROOT/apps/api/packaging/bento-ocr.spec" \
    --noconfirm --clean --distpath "$work/dist" --workpath "$work/build"
  local exe="$work/dist/bento-ocr/bento-ocr"
  [ -x "$exe" ] || die "PyInstaller did not produce $exe"
  # Real OCR on a known image: `--help` alone missed a stripped, unloadable OpenBLAS in 0.1.0.
  local smoke
  smoke="$("$exe" "$REPO_ROOT/scripts/fixtures/ocr-smoke.png" 2>/dev/null)" || die "smoke test failed: bento-ocr exited non-zero"
  case "$smoke" in
    *"BENTO OCR"*) ;;
    *) die "smoke test failed: bento-ocr did not read scripts/fixtures/ocr-smoke.png" ;;
  esac
  local archive="$OUT/bento-ocr-${TARGET}.tar.gz"
  rm -f "$archive"
  tar -czf "$archive" -C "$work/dist" bento-ocr
  rm -rf "$work"
  echo "build-addons: wrote $archive"
}

build_llama() {
  local llama_dir="$REPO_ROOT/dist/llama-server/$TARGET"
  # A no-op when the folder already matches the pinned llama.cpp build.
  bash "$REPO_ROOT/scripts/build-llama-server.sh" --out "$llama_dir" >/dev/null
  [ -x "$llama_dir/llama-server" ] || die "build-llama-server.sh did not produce $llama_dir/llama-server"
  "$llama_dir/llama-server" --version >/dev/null 2>&1 || die "smoke test failed: llama-server --version"
  local archive="$OUT/bento-llama-server-${TARGET}.tar.gz"
  rm -f "$archive"
  tar -czf "$archive" -C "$(dirname "$llama_dir")" "$(basename "$llama_dir")"
  echo "build-addons: wrote $archive"
}

case "$ONLY" in
  all) build_ocr; build_llama ;;
  ocr) build_ocr ;;
  llama-server) build_llama ;;
esac

if command -v sha256sum >/dev/null 2>&1; then
  SHA256=(sha256sum)
elif command -v shasum >/dev/null 2>&1; then
  SHA256=(shasum -a 256)
else
  die "neither sha256sum nor shasum is installed"
fi
(
  cd "$OUT"
  shopt -s nullglob
  archives=(bento-*.tar.gz)
  [ ${#archives[@]} -gt 0 ] || die "no archives in $OUT"
  "${SHA256[@]}" "${archives[@]}" > SHA256SUMS
)
echo "build-addons: updated $OUT/SHA256SUMS"
