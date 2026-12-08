#!/usr/bin/env bash
# Mixed-engine interop check: a Python device and a Rust device share one vault through the fake Telegram cloud.
# See the docstring of scripts/rust_interop.py and docs/dev/rust-differential.md. Builds nothing.
#
#   scripts/rust-interop.sh <path/to/bento-sidecar> [--order python-first|rust-first|both]
#                           [--fake-server python|rust] [--root <dir>] [--keep]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [[ $# -lt 1 || "$1" == -h || "$1" == --help ]]; then
  sed -n '2,6p' "$0" | sed 's/^# \{0,1\}//'
  [[ $# -ge 1 ]] && exit 0 || exit 2
fi
BIN="$1"
shift
if [[ ! -x "$BIN" || -d "$BIN" ]]; then
  echo "not an executable: $BIN" >&2
  exit 2
fi
BIN="$(cd "$(dirname "$BIN")" && pwd)/$(basename "$BIN")"
cd "$ROOT/apps/api"
exec uv run --extra dev --extra desktop python "$ROOT/scripts/rust_interop.py" "$BIN" "$@"
