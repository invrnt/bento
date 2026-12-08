#!/usr/bin/env bash
# Builds the Rust engine's release binaries (`bento` and `bento-sidecar`, apps/engine/crates/bento-cli) for this
# machine with `cargo build --release -p bento-cli --locked`. The desktop bundles `bento-sidecar` in place of the
# PyInstaller sidecar when packaged with BENTO_ENGINE=rust (apps/desktop/scripts/build-sidecar.mjs calls this script).
#
#   scripts/build-engine.sh [--out DIR] [--sidecar-only] [--target TRIPLE] [--libheif-prefix DIR] [--pdfium FILE]
#
#   --out DIR             copy the binaries into DIR (default: leave them in apps/engine/target/<profile path>)
#   --sidecar-only        copy only bento-sidecar (the desktop bundle)
#   --target TRIPLE       cross-compile target (default: the host)
#   --libheif-prefix DIR  build against a libheif installed under DIR and, with --out, copy it next to the
#                         binaries with an $ORIGIN / @loader_path rpath so the bundle does not need a system one
#   --pdfium FILE         copy a PDFium shared library next to the binaries (or set BENTO_PDFIUM_LIBRARY)
#
# Native libraries (see docs/architecture/desktop-runtime-settings.md, Packaging):
#   libheif   linked at build time (bento-adapters' default `heif` feature; libheif-rs uses the libheif 1.17 API, so
#             libheif >= 1.17 and pkg-config; Windows resolves it through vcpkg). Needed at run time unless bundled with --libheif-prefix.
#   PDFium    optional at run time: pdfium-render loads libpdfium.so / libpdfium.dylib / pdfium.dll from the
#             directory of the executable, then the system library path. Without it PDF previews and PDF text
#             extraction are skipped; everything else works.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ENGINE="$ROOT/apps/engine"
OUT=""
SIDECAR_ONLY=0
TARGET=""
LIBHEIF_PREFIX="${BENTO_LIBHEIF_PREFIX:-}"
PDFIUM="${BENTO_PDFIUM_LIBRARY:-}"

die() { echo "build-engine: $*" >&2; exit 1; }
say() { echo "build-engine: $*" >&2; }

while [ $# -gt 0 ]; do
  case "$1" in
    --out) OUT="${2:?--out needs a directory}"; shift 2 ;;
    --sidecar-only) SIDECAR_ONLY=1; shift ;;
    --target) TARGET="${2:?--target needs a triple}"; shift 2 ;;
    --libheif-prefix) LIBHEIF_PREFIX="${2:?--libheif-prefix needs a directory}"; shift 2 ;;
    --pdfium) PDFIUM="${2:?--pdfium needs a file}"; shift 2 ;;
    -h|--help) sed -n '2,22p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1 (see --help)" ;;
  esac
done

command -v cargo >/dev/null 2>&1 || die "cargo is required (https://rustup.rs, stable toolchain)"
[ -f "$ENGINE/Cargo.lock" ] || die "apps/engine/Cargo.lock not found"

OS="$(uname -s)"
case "$OS" in
  MINGW* | MSYS* | CYGWIN*) EXE=".exe" ;;
  *) EXE="" ;;
esac

RUSTFLAGS_EXTRA=""
if [ -n "$LIBHEIF_PREFIX" ]; then
  [ -f "$LIBHEIF_PREFIX/lib/pkgconfig/libheif.pc" ] || die "no libheif.pc under $LIBHEIF_PREFIX/lib/pkgconfig"
  export PKG_CONFIG_PATH="$LIBHEIF_PREFIX/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
  if [ -n "$OUT" ]; then
    case "$OS" in
      Linux) RUSTFLAGS_EXTRA="-C link-arg=-Wl,-rpath,\$ORIGIN" ;;
      Darwin) RUSTFLAGS_EXTRA="-C link-arg=-Wl,-rpath,@loader_path" ;;
    esac
  fi
fi
if [ -z "$EXE" ]; then
  command -v pkg-config >/dev/null 2>&1 || die "pkg-config is required to find libheif"
  pkg-config --atleast-version=1.17 libheif ||
    die "libheif >= 1.17 not found by pkg-config ($(pkg-config --modversion libheif 2>/dev/null || echo none));" \
      "install libheif-dev (Debian/Ubuntu) or brew libheif, or pass --libheif-prefix DIR"
fi

CARGO_ARGS=(build --release -p bento-cli --locked)
[ -n "$TARGET" ] && CARGO_ARGS+=(--target "$TARGET")
say "cargo ${CARGO_ARGS[*]}"
(
  cd "$ENGINE"
  if [ -n "$RUSTFLAGS_EXTRA" ]; then export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }$RUSTFLAGS_EXTRA"; fi
  cargo "${CARGO_ARGS[@]}"
)

TARGET_DIR="${CARGO_TARGET_DIR:-$ENGINE/target}"
BUILT="$TARGET_DIR/${TARGET:+$TARGET/}release"
BINS=(bento-sidecar)
(( SIDECAR_ONLY )) || BINS+=(bento)
for bin in "${BINS[@]}"; do [ -x "$BUILT/$bin$EXE" ] || die "missing $BUILT/$bin$EXE after the build"; done

if [ -z "$OUT" ]; then
  for bin in "${BINS[@]}"; do say "built: $BUILT/$bin$EXE"; done
  exit 0
fi

mkdir -p "$OUT"
for bin in "${BINS[@]}"; do cp -f "$BUILT/$bin$EXE" "$OUT/$bin$EXE"; done
if [ -n "$LIBHEIF_PREFIX" ] && [ -z "$EXE" ]; then
  # The versioned shared object the binaries link against (libheif.so.1 / libheif.1.dylib), symlinks resolved.
  for lib in "$LIBHEIF_PREFIX"/lib/libheif.so.* "$LIBHEIF_PREFIX"/lib/libheif.*.dylib; do
    [ -e "$lib" ] && cp -fL "$lib" "$OUT/"
  done
fi
if [ -n "$PDFIUM" ]; then
  [ -f "$PDFIUM" ] || die "PDFium library not found: $PDFIUM"
  case "$OS" in
    Linux) PDFIUM_NAME="libpdfium.so" ;;
    Darwin) PDFIUM_NAME="libpdfium.dylib" ;;
    *) PDFIUM_NAME="pdfium.dll" ;;
  esac
  cp -f "$PDFIUM" "$OUT/$PDFIUM_NAME"
fi
say "copied to $OUT: $(ls -1 "$OUT" | tr '\n' ' ')"
