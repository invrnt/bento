#!/usr/bin/env bash
# Builds the iOS Rust engine (apps/engine/crates/bento-ffi) for the iPhone app (docs/architecture/ios-runtime.md):
# a static `libbento_ffi.a` per Apple platform packed into `BentoFFIC.xcframework`, and the uniffi Swift bindings
# (module BentoFFI over the C module BentoFFIC). Needs macOS with Xcode.
#
#   scripts/build-ios-engine.sh [--platforms LIST] [--profile NAME] [--xcframework DIR] [--bindings DIR] [--jobs N]
#
#   --platforms LIST  comma-separated: device (aarch64-apple-ios), simulator (aarch64-apple-ios-sim) and
#                     simulator-x86_64 (x86_64-apple-ios, Intel Macs). Default: device,simulator
#   --profile NAME    Cargo profile of the static libraries (default release; ios-dev for fast CI and debug builds)
#   --xcframework DIR where BentoFFIC.xcframework goes (default apps/ios/Frameworks; replaced)
#   --bindings DIR    where BentoFFI.swift goes (default apps/ios/BentoKit/Sources/BentoFFI/Generated; emptied)
#   --jobs N          CARGO_BUILD_JOBS
#
# The bindings come from the host (macOS) debug dylib, which keeps the uniffi metadata that the stripped release
# archives lose. Honours CARGO_TARGET_DIR. Rust targets: `rustup target add aarch64-apple-ios aarch64-apple-ios-sim`.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ENGINE="$ROOT/apps/engine"
PLATFORMS="device,simulator"
PROFILE="release"
XCF_OUT="$ROOT/apps/ios/Frameworks"
BINDINGS_OUT="$ROOT/apps/ios/BentoKit/Sources/BentoFFI/Generated"
# Keep equal to IPHONEOS_DEPLOYMENT_TARGET in apps/ios/project.yml and `platforms` in BentoKit/Package.swift.
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-17.0}"

die() { echo "build-ios-engine: $*" >&2; exit 1; }
say() { echo "build-ios-engine: $*" >&2; }

while [ $# -gt 0 ]; do
  case "$1" in
    --platforms) PLATFORMS="${2:?--platforms needs a list}"; shift 2 ;;
    --profile) PROFILE="${2:?--profile needs a name}"; shift 2 ;;
    --xcframework) XCF_OUT="${2:?--xcframework needs a directory}"; shift 2 ;;
    --bindings) BINDINGS_OUT="${2:?--bindings needs a directory}"; shift 2 ;;
    --jobs) export CARGO_BUILD_JOBS="${2:?--jobs needs a number}"; shift 2 ;;
    -h|--help) sed -n '2,17p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1 (see --help)" ;;
  esac
done

[ "$(uname -s)" = "Darwin" ] || die "iOS builds need macOS with Xcode"
command -v cargo >/dev/null 2>&1 || die "cargo is required (https://rustup.rs, stable toolchain)"
command -v xcodebuild >/dev/null 2>&1 || die "xcodebuild is required (Xcode)"
TARGET_DIR="${CARGO_TARGET_DIR:-$ENGINE/target}"
PROFILE_DIR="$PROFILE"
[ "$PROFILE" = "dev" ] && PROFILE_DIR="debug"

reset_dir() {
  case "$1" in "" | "/" | "$ROOT" | "$ENGINE" | "$HOME") die "refusing to empty $1" ;; esac
  rm -rf "$1"
  mkdir -p "$1"
}

# 1. Swift bindings from the host debug dylib.
(
  cd "$ENGINE"
  say "cargo build -p bento-ffi --features bindgen --bin uniffi-bindgen"
  cargo build -p bento-ffi --features bindgen --bin uniffi-bindgen --locked
  say "cargo build -p bento-ffi --lib (host, for the uniffi metadata)"
  cargo build -p bento-ffi --lib --locked
)
HOST_LIB="$TARGET_DIR/debug/libbento_ffi.dylib"
[ -f "$HOST_LIB" ] || die "missing $HOST_LIB after the build"
GEN="$(mktemp -d)"
trap 'rm -rf "$GEN"' EXIT
(
  cd "$ENGINE"
  "$TARGET_DIR/debug/uniffi-bindgen" generate --library "$HOST_LIB" --language swift --out-dir "$GEN" --no-format
)
for file in BentoFFI.swift BentoFFIC.h BentoFFIC.modulemap; do
  [ -f "$GEN/$file" ] || die "uniffi-bindgen did not write $file"
done
reset_dir "$BINDINGS_OUT"
cp "$GEN/BentoFFI.swift" "$BINDINGS_OUT/BentoFFI.swift"
HEADERS="$GEN/headers"
mkdir -p "$HEADERS"
cp "$GEN/BentoFFIC.h" "$HEADERS/BentoFFIC.h"
cp "$GEN/BentoFFIC.modulemap" "$HEADERS/module.modulemap"

# 2. One static library per platform (cargo rustc keeps crate-type = cdylib/rlib for Android untouched).
build_target() {
  local triple="$1"
  if command -v rustup >/dev/null 2>&1 && ! rustup target list --installed | grep -qx "$triple"; then
    die "Rust target $triple is missing: rustup target add $triple"
  fi
  say "cargo rustc -p bento-ffi --lib --crate-type staticlib --target $triple --profile $PROFILE"
  (
    cd "$ENGINE"
    cargo rustc -p bento-ffi --lib --crate-type staticlib --target "$triple" --profile "$PROFILE" --locked
  )
  local archive="$TARGET_DIR/$triple/$PROFILE_DIR/libbento_ffi.a"
  [ -f "$archive" ] || die "missing $archive after the build"
}

XCF_ARGS=()
SIMULATOR_LIBS=()
IFS=',' read -r -a PLATFORM_LIST <<<"$PLATFORMS"
for platform in "${PLATFORM_LIST[@]}"; do
  platform="$(echo "$platform" | tr -d '[:space:]')"
  case "$platform" in
    "") ;;
    device)
      build_target aarch64-apple-ios
      XCF_ARGS+=(-library "$TARGET_DIR/aarch64-apple-ios/$PROFILE_DIR/libbento_ffi.a" -headers "$HEADERS")
      ;;
    simulator)
      build_target aarch64-apple-ios-sim
      SIMULATOR_LIBS+=("$TARGET_DIR/aarch64-apple-ios-sim/$PROFILE_DIR/libbento_ffi.a")
      ;;
    simulator-x86_64)
      build_target x86_64-apple-ios
      SIMULATOR_LIBS+=("$TARGET_DIR/x86_64-apple-ios/$PROFILE_DIR/libbento_ffi.a")
      ;;
    *) die "unknown platform: $platform" ;;
  esac
done
if [ ${#SIMULATOR_LIBS[@]} -gt 1 ]; then
  # One xcframework slice per platform: the simulator architectures share a fat archive.
  FAT="$GEN/simulator/libbento_ffi.a"
  mkdir -p "$(dirname "$FAT")"
  lipo -create "${SIMULATOR_LIBS[@]}" -output "$FAT"
  XCF_ARGS+=(-library "$FAT" -headers "$HEADERS")
elif [ ${#SIMULATOR_LIBS[@]} -eq 1 ]; then
  XCF_ARGS+=(-library "${SIMULATOR_LIBS[0]}" -headers "$HEADERS")
fi
[ ${#XCF_ARGS[@]} -gt 0 ] || die "no platform given"

mkdir -p "$XCF_OUT"
rm -rf "$XCF_OUT/BentoFFIC.xcframework"
xcodebuild -create-xcframework "${XCF_ARGS[@]}" -output "$XCF_OUT/BentoFFIC.xcframework" >&2
say "built $XCF_OUT/BentoFFIC.xcframework and $BINDINGS_OUT/BentoFFI.swift"
