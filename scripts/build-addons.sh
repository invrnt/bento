#!/usr/bin/env bash
# Builds downloadable optional runtime addon archives (`bento-ocr-<os>-<arch>.tar.gz` and
# `bento-llama-server-<os>-<arch>.tar.gz`) so the base Bento app stays slim and users can
# activate OCR or Smart Search with one click.
#
#   scripts/build-addons.sh [--out dist/addons] [--only ocr|llama-server|all]
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$REPO_ROOT/dist/addons"
ONLY="all"

while [ $# -gt 0 ]; do
  case "$1" in
    --out) OUT="${2:?--out needs a directory}"; shift 2 ;;
    --only) ONLY="${2:?--only needs ocr|llama-server|all}"; shift 2 ;;
    -h|--help) sed -n '2,8p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "build-addons: unknown argument $1" >&2; exit 1 ;;
  esac
done

TARGET="$(bash "$REPO_ROOT/scripts/build-llama-server.sh" --print-target)"
mkdir -p "$OUT"

build_ocr() {
  local work="$OUT/.work-ocr"
  rm -rf "$work"
  mkdir -p "$work"
  uv run --project "$REPO_ROOT/apps/api" --extra ocr --extra desktop \
    pyinstaller "$REPO_ROOT/apps/api/packaging/bento-ocr.spec" \
    --noconfirm --clean --distpath "$work/dist" --workpath "$work/build"
  local archive="$OUT/bento-ocr-${TARGET}.tar.gz"
  tar -czf "$archive" -C "$work/dist" bento-ocr
  rm -rf "$work"
  echo "build-addons: wrote $archive"
}

build_llama() {
  local llama_dir="$REPO_ROOT/dist/llama-server/$TARGET"
  bash "$REPO_ROOT/scripts/build-llama-server.sh" --out "$llama_dir" >/dev/null
  local archive="$OUT/bento-llama-server-${TARGET}.tar.gz"
  tar -czf "$archive" -C "$(dirname "$llama_dir")" "$(basename "$llama_dir")"
  echo "build-addons: wrote $archive"
}

case "$ONLY" in
  all) build_ocr; build_llama ;;
  ocr) build_ocr ;;
  llama-server) build_llama ;;
  *) echo "build-addons: --only must be ocr, llama-server, or all" >&2; exit 1 ;;
esac

(cd "$OUT" && sha256sum bento-*.tar.gz > SHA256SUMS 2>/dev/null || true)
echo "build-addons: updated $OUT/SHA256SUMS"
