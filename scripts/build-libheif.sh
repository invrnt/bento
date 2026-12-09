#!/usr/bin/env bash
# Builds libheif (HEIF/HEIC decoding) and its HEVC decoder libde265 from pinned, checksum-verified release tarballs
# into a prefix, for hosts whose system libheif is older than the 1.17 API the Rust engine needs (Ubuntu 22.04 ships
# 1.12) or that must not depend on one (macOS release bundles). The result feeds
# `scripts/build-engine.sh --libheif-prefix DIR` (or BENTO_LIBHEIF_PREFIX), which links against it and copies both
# libraries next to `bento-sidecar`.
#
#   scripts/build-libheif.sh --prefix DIR [--jobs N] [--work DIR]
#
#   --prefix DIR  install prefix (lib/, include/, lib/pkgconfig/); the script is a no-op when DIR already holds this
#                 exact pinned build (DIR/.bento-libheif-stamp)
#   --jobs N      parallel compile jobs (default: CPU count)
#   --work DIR    download and build directory (default: a temporary directory, removed afterwards)
#
# Only the libde265 decoder is built in: every encoder and every other codec plugin is off, plugin loading is off and
# no system codec (x265, aom, jpeg, openjpeg, sharpyuv, ...) is linked, so the bundle is exactly two LGPL-3.0 shared
# libraries. Linux installs them with an $ORIGIN rpath and macOS with @rpath install names and an @loader_path rpath,
# so libheif finds libde265 in the directory it is copied to. On macOS, MACOSX_DEPLOYMENT_TARGET (default 12.0, the
# Electron minimum) sets the oldest supported macOS. Needs cmake >= 3.16, a C++20 compiler, curl or wget, and
# sha256sum or shasum. CC and CXX are honoured.
set -euo pipefail

# Pins: GitHub release tarballs; the SHA-256 values are the digests GitHub reports for those release assets.
LIBDE265_VERSION="1.1.3"
LIBDE265_SHA256="554228bd17788c99a7e63b37ab5634722190e6e2bf60c1dcb01cef328e133905"
LIBDE265_URL="https://github.com/strukturag/libde265/releases/download"
LIBDE265_URL+="/v${LIBDE265_VERSION}/libde265-${LIBDE265_VERSION}.tar.gz"
LIBHEIF_VERSION="1.23.7"
LIBHEIF_SHA256="f7483e818503ea6224c8863e4a56ac02c7089021a98472c811c12aa19faf2475"
LIBHEIF_URL="https://github.com/strukturag/libheif/releases/download"
LIBHEIF_URL+="/v${LIBHEIF_VERSION}/libheif-${LIBHEIF_VERSION}.tar.gz"

PREFIX=""
JOBS=""
WORK=""

die() { echo "build-libheif: $*" >&2; exit 1; }
say() { echo "build-libheif: $*" >&2; }

while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) PREFIX="${2:?--prefix needs a directory}"; shift 2 ;;
    --jobs) JOBS="${2:?--jobs needs a number}"; shift 2 ;;
    --work) WORK="${2:?--work needs a directory}"; shift 2 ;;
    -h|--help) sed -n '2,20p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1 (see --help)" ;;
  esac
done
[ -n "$PREFIX" ] || die "--prefix DIR is required (see --help)"

OS="$(uname -s)"
case "$OS" in
  Linux | Darwin) ;;
  *) die "unsupported host $OS (Windows uses vcpkg: libheif[core]:x64-windows, see docs/dev/releasing.md)" ;;
esac
command -v cmake >/dev/null 2>&1 || die "cmake is required"

mkdir -p "$PREFIX"
PREFIX="$(cd "$PREFIX" && pwd)"
STAMP="$PREFIX/.bento-libheif-stamp"
DEPLOYMENT_TARGET=""
[ "$OS" = Darwin ] && DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-12.0}"
WANT_STAMP="libde265 $LIBDE265_VERSION $LIBDE265_SHA256; libheif $LIBHEIF_VERSION $LIBHEIF_SHA256; $OS $(uname -m)"
WANT_STAMP+="${DEPLOYMENT_TARGET:+; macos $DEPLOYMENT_TARGET}"
if [ -f "$STAMP" ] && [ "$(cat "$STAMP")" = "$WANT_STAMP" ] && [ -f "$PREFIX/lib/pkgconfig/libheif.pc" ]; then
  say "up to date: $PREFIX ($WANT_STAMP)"
  exit 0
fi

if [ -z "$JOBS" ]; then
  JOBS="$(getconf _NPROCESSORS_ONLN 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 2)"
fi

if [ -z "$WORK" ]; then
  WORK="$(mktemp -d "${TMPDIR:-/tmp}/bento-libheif.XXXXXX")"
  trap 'rm -rf "$WORK"' EXIT
fi
mkdir -p "$WORK"

download() {
  local url="$1" out="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --retry 3 --proto '=https' -o "$out" "$url"
  elif command -v wget >/dev/null 2>&1; then
    wget -q --https-only -O "$out" "$url"
  else
    die "curl or wget is required"
  fi
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

# fetch NAME URL SHA256: downloads into its own directory, verifies, extracts into $WORK/src/NAME.
fetch() {
  local name="$1" url="$2" want="$3" archive got
  mkdir -p "$WORK/download/$name" "$WORK/src/$name"
  archive="$WORK/download/$name/$(basename "$url")"
  say "downloading $url"
  download "$url" "$archive"
  got="$(sha256_of "$archive")"
  [ "$got" = "$want" ] || die "checksum mismatch for $(basename "$url"): expected $want, got $got"
  tar -xzf "$archive" -C "$WORK/src/$name" --strip-components 1
}

GENERATOR=()
command -v ninja >/dev/null 2>&1 && GENERATOR=(-G Ninja)
COMMON=(
  ${GENERATOR[@]+"${GENERATOR[@]}"}
  -DCMAKE_BUILD_TYPE=Release
  -DCMAKE_INSTALL_PREFIX="$PREFIX"
  -DCMAKE_INSTALL_LIBDIR=lib
  -DCMAKE_PREFIX_PATH="$PREFIX"
  -DBUILD_SHARED_LIBS=ON
  -DBUILD_TESTING=OFF
  # Do not pick up codecs or helpers from Homebrew, MacPorts or the system by accident.
  -DCMAKE_FIND_FRAMEWORK=NEVER
)
case "$OS" in
  Linux) COMMON+=(-DCMAKE_INSTALL_RPATH="\$ORIGIN") ;;
  Darwin)
    COMMON+=(
      -DCMAKE_INSTALL_NAME_DIR=@rpath
      -DCMAKE_INSTALL_RPATH=@loader_path
      -DCMAKE_OSX_DEPLOYMENT_TARGET="$DEPLOYMENT_TARGET"
    )
    export MACOSX_DEPLOYMENT_TARGET="$DEPLOYMENT_TARGET"
    ;;
esac
export PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"

fetch libde265 "$LIBDE265_URL" "$LIBDE265_SHA256"
fetch libheif "$LIBHEIF_URL" "$LIBHEIF_SHA256"

say "building libde265 $LIBDE265_VERSION"
cmake -S "$WORK/src/libde265" -B "$WORK/build/libde265" "${COMMON[@]}" \
  -DENABLE_SDL=OFF \
  -DENABLE_DECODER=OFF \
  -DENABLE_ENCODER=OFF \
  -DENABLE_SHERLOCK265=OFF \
  -DENABLE_INTERNAL_DEVELOPMENT_TOOLS=OFF \
  -DWITH_FUZZERS=OFF
cmake --build "$WORK/build/libde265" --parallel "$JOBS"
cmake --install "$WORK/build/libde265"

say "building libheif $LIBHEIF_VERSION (libde265 decoder only)"
LIBHEIF_CODECS=()
for codec in X265 KVAZAAR UVG266 VVDEC VVENC X264 OpenH264_DECODER DAV1D AOM_DECODER AOM_ENCODER SvtEnc RAV1E \
  JPEG_DECODER JPEG_ENCODER OpenJPEG_ENCODER OpenJPEG_DECODER FFMPEG_DECODER OPENJPH_ENCODER; do
  LIBHEIF_CODECS+=("-DWITH_${codec}=OFF" "-DWITH_${codec}_PLUGIN=OFF")
done
cmake -S "$WORK/src/libheif" -B "$WORK/build/libheif" "${COMMON[@]}" \
  -DWITH_LIBDE265=ON \
  -DWITH_LIBDE265_PLUGIN=OFF \
  "${LIBHEIF_CODECS[@]}" \
  -DENABLE_PLUGIN_LOADING=OFF \
  -DWITH_LIBSHARPYUV=OFF \
  -DWITH_UNCOMPRESSED_CODEC=OFF \
  -DWITH_HEADER_COMPRESSION=OFF \
  -DWITH_WEBCODECS=OFF \
  -DWITH_EXAMPLES=OFF \
  -DWITH_EXAMPLE_HEIF_THUMB=OFF \
  -DWITH_EXAMPLE_HEIF_VIEW=OFF \
  -DWITH_GDK_PIXBUF=OFF \
  -DBUILD_DOCUMENTATION=OFF \
  -DBUILD_DEVELOPMENT_TOOLS=OFF \
  -DWITH_FUZZERS=OFF
cmake --build "$WORK/build/libheif" --parallel "$JOBS"
cmake --install "$WORK/build/libheif"

[ -f "$PREFIX/lib/pkgconfig/libheif.pc" ] || die "libheif.pc was not installed under $PREFIX/lib/pkgconfig"
if command -v pkg-config >/dev/null 2>&1; then
  pkg-config --atleast-version=1.17 libheif || die "pkg-config does not see libheif >= 1.17 under $PREFIX"
fi

# The installed libheif must load libde265 from its own directory and nothing from a package manager.
case "$OS" in
  Linux)
    LIBHEIF_SO="$PREFIX/lib/libheif.so.1"
    [ -e "$LIBHEIF_SO" ] || die "missing $LIBHEIF_SO"
    if command -v readelf >/dev/null 2>&1; then
      DYNAMIC="$(readelf -d "$LIBHEIF_SO")"
      grep -Eq '(RUNPATH|RPATH).*\$ORIGIN' <<<"$DYNAMIC" || die "$LIBHEIF_SO has no \$ORIGIN rpath"
      grep -q 'NEEDED.*libde265' <<<"$DYNAMIC" || die "$LIBHEIF_SO is not linked to libde265"
    fi
    ;;
  Darwin)
    LIBHEIF_DYLIB="$PREFIX/lib/libheif.1.dylib"
    [ -e "$LIBHEIF_DYLIB" ] || die "missing $LIBHEIF_DYLIB"
    if otool -L "$LIBHEIF_DYLIB" | tail -n +2 | grep -Ev '^\s*(/usr/lib/|/System/|@rpath/)'; then
      die "$LIBHEIF_DYLIB links a library outside the bundle (listed above)"
    fi
    otool -L "$LIBHEIF_DYLIB" | grep '@rpath/libde265' >/dev/null || die "$LIBHEIF_DYLIB is not linked to libde265"
    ;;
esac

printf '%s\n' "$WANT_STAMP" > "$STAMP"
say "installed libheif $LIBHEIF_VERSION and libde265 $LIBDE265_VERSION into $PREFIX"
