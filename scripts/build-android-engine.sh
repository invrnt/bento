#!/usr/bin/env bash
# Builds the Android Rust engine (apps/engine/crates/bento-ffi) outside Gradle: the per-ABI `libbento_ffi.so` files
# (cargo-ndk, release profile: thin LTO, stripped) and/or the uniffi Kotlin bindings (package dev.bento.engine.ffi).
# :core:engine calls this script on every build (docs/architecture/android-runtime.md, §11).
#
#   scripts/build-android-engine.sh [--jni-libs DIR] [--bindings DIR] [--host-lib-dir DIR] [--abis LIST]
#                                   [--profile NAME] [--platform N] [--ndk DIR] [--jobs N]
#
#   --jni-libs DIR      build libbento_ffi.so for each ABI into DIR/<abi>/ (DIR is emptied first)
#   --bindings DIR      generate the Kotlin bindings into DIR (emptied first) from the host debug library
#   --host-lib-dir DIR  with --bindings, copy the host debug library into DIR (emptied first) for JVM tests
#   --abis LIST         comma-separated Android ABIs (default arm64-v8a,x86_64; also armeabi-v7a, x86)
#   --profile NAME      Cargo profile for --jni-libs (default release; e.g. android-dev for fast debug/CI builds)
#   --platform N        Android API level the .so files link against (default 26; the app's minSdk is higher)
#   --ndk DIR           Android NDK (default $ANDROID_NDK_HOME, else $ANDROID_HOME/ndk/<ndk from
#                       apps/android/gradle/libs.versions.toml>)
#   --jobs N            CARGO_BUILD_JOBS (rustc peaks at ~1 GB per job on the larger crates)
#   --no-llama          link no llama.cpp (search by meaning then reports the device as unsupported)
#
# For arm64-v8a and x86_64 it first builds static llama.cpp (scripts/build-llama-embed.sh, cached under
# $BENTO_LLAMA_CACHE or ~/.cache/bento/llama.cpp) and links it through BENTO_LLAMA_DIR_<rust target>, so the phone
# embeds search queries in process (docs/design/smart-search.md §Android). Needs cmake for that step.
#
# With neither --jni-libs nor --bindings it builds both into apps/android/core/engine/build/rust-engine/.
# Needs: cargo (stable), `cargo install cargo-ndk --version 4.1.2 --locked`, and the Rust targets of the ABIs
# (`rustup target add aarch64-linux-android x86_64-linux-android`). Honours CARGO_TARGET_DIR.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ENGINE="$ROOT/apps/engine"
JNI_OUT=""
BINDINGS_OUT=""
HOST_LIB_OUT=""
ABIS="arm64-v8a,x86_64"
PROFILE="release"
PLATFORM=26
NDK="${ANDROID_NDK_HOME:-}"
LLAMA=1
LLAMA_CACHE="${BENTO_LLAMA_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/bento/llama.cpp}"

die() { echo "build-android-engine: $*" >&2; exit 1; }
say() { echo "build-android-engine: $*" >&2; }

while [ $# -gt 0 ]; do
  case "$1" in
    --jni-libs) JNI_OUT="${2:?--jni-libs needs a directory}"; shift 2 ;;
    --bindings) BINDINGS_OUT="${2:?--bindings needs a directory}"; shift 2 ;;
    --host-lib-dir) HOST_LIB_OUT="${2:?--host-lib-dir needs a directory}"; shift 2 ;;
    --abis) ABIS="${2:?--abis needs a list}"; shift 2 ;;
    --profile) PROFILE="${2:?--profile needs a name}"; shift 2 ;;
    --platform) PLATFORM="${2:?--platform needs an API level}"; shift 2 ;;
    --ndk) NDK="${2:?--ndk needs a directory}"; shift 2 ;;
    --jobs) export CARGO_BUILD_JOBS="${2:?--jobs needs a number}"; shift 2 ;;
    --no-llama) LLAMA=0; shift ;;
    -h|--help) sed -n '2,27p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1 (see --help)" ;;
  esac
done

if [ -z "$JNI_OUT" ] && [ -z "$BINDINGS_OUT" ]; then
  JNI_OUT="$ROOT/apps/android/core/engine/build/rust-engine/jniLibs"
  BINDINGS_OUT="$ROOT/apps/android/core/engine/build/rust-engine/kotlin"
fi

command -v cargo >/dev/null 2>&1 || die "cargo is required (https://rustup.rs, stable toolchain)"
[ -f "$ENGINE/Cargo.lock" ] || die "apps/engine/Cargo.lock not found"
TARGET_DIR="${CARGO_TARGET_DIR:-$ENGINE/target}"

# Empties an output directory, refusing anything that is not a plain build directory.
reset_dir() {
  case "$1" in "" | "/" | "$ROOT" | "$ENGINE" | "$HOME") die "refusing to empty $1" ;; esac
  rm -rf "$1"
  mkdir -p "$1"
}

if [ -n "$JNI_OUT" ]; then
  cargo ndk --version >/dev/null 2>&1 || die "cargo-ndk is required: cargo install cargo-ndk --version 4.1.2 --locked"
  if [ -z "$NDK" ]; then
    SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}"
    NDK_VERSION="$(sed -n 's/^ndk *= *"\(.*\)"/\1/p' "$ROOT/apps/android/gradle/libs.versions.toml")"
    [ -n "$NDK_VERSION" ] || die "ndk not found in apps/android/gradle/libs.versions.toml"
    NDK="$SDK/ndk/$NDK_VERSION"
  fi
  [ -d "$NDK/toolchains/llvm" ] ||
    die "no Android NDK at $NDK (sdkmanager 'ndk;<version>', or pass --ndk / set ANDROID_NDK_HOME)"

  TARGETS=()
  IFS=',' read -r -a ABI_LIST <<<"$ABIS"
  for abi in "${ABI_LIST[@]}"; do
    abi="$(echo "$abi" | tr -d '[:space:]')"
    [ -n "$abi" ] || continue
    case "$abi" in
      arm64-v8a) triple=aarch64-linux-android ;;
      x86_64) triple=x86_64-linux-android ;;
      armeabi-v7a) triple=armv7-linux-androideabi ;;
      x86) triple=i686-linux-android ;;
      *) die "unknown ABI: $abi" ;;
    esac
    if command -v rustup >/dev/null 2>&1 && ! rustup target list --installed | grep -qx "$triple"; then
      die "Rust target $triple is missing: rustup target add $triple"
    fi
    TARGETS+=(-t "$abi")
    case "$abi" in
      arm64-v8a | x86_64)
        if [ "$LLAMA" -eq 1 ]; then
          "$ROOT/scripts/build-llama-embed.sh" --abi "$abi" --out "$LLAMA_CACHE/dist/$abi" --ndk "$NDK" \
            --platform "$PLATFORM" --cache "$LLAMA_CACHE" ${CARGO_BUILD_JOBS:+--jobs "$CARGO_BUILD_JOBS"}
          export "BENTO_LLAMA_DIR_${triple//-/_}=$LLAMA_CACHE/dist/$abi"
        fi
        ;;
    esac
  done
  [ ${#TARGETS[@]} -gt 0 ] || die "no ABI given"

  PROFILE_ARGS=(--release)
  if [ "$PROFILE" != "release" ]; then
    PROFILE_ARGS=(--profile "$PROFILE")
  fi

  reset_dir "$JNI_OUT"
  say "cargo ndk ${TARGETS[*]} --platform $PLATFORM -o $JNI_OUT build -p bento-ffi ${PROFILE_ARGS[*]} --locked"
  (
    cd "$ENGINE"
    ANDROID_NDK_HOME="$NDK" cargo ndk "${TARGETS[@]}" --platform "$PLATFORM" -o "$JNI_OUT" \
      build -p bento-ffi "${PROFILE_ARGS[@]}" --locked
  )
  for abi in "${ABI_LIST[@]}"; do
    abi="$(echo "$abi" | tr -d '[:space:]')"
    [ -z "$abi" ] || [ -f "$JNI_OUT/$abi/libbento_ffi.so" ] ||
      die "missing $JNI_OUT/$abi/libbento_ffi.so after the build"
  done
  # cargo-ndk copies every cdylib of the build graph (pdfium-render ships one); only the engine belongs in the APK.
  find "$JNI_OUT" -name '*.so' ! -name 'libbento_ffi.so' -delete
  say "built: $(cd "$JNI_OUT" && find . -name '*.so' | sort | tr '\n' ' ')"
fi

if [ -n "$BINDINGS_OUT" ]; then
  # Release .so files are stripped (no uniffi metadata), so the bindings come from the host debug library.
  case "$(uname -s)" in
    Darwin) HOST_LIB="libbento_ffi.dylib"; EXE="" ;;
    MINGW* | MSYS* | CYGWIN*) HOST_LIB="bento_ffi.dll"; EXE=".exe" ;;
    *) HOST_LIB="libbento_ffi.so"; EXE="" ;;
  esac
  UNIFFI_BINDGEN="${BENTO_UNIFFI_BINDGEN:-}"
  (
    cd "$ENGINE"
    if [ -n "$UNIFFI_BINDGEN" ] && [ -x "$UNIFFI_BINDGEN" ]; then
      say "using cached uniffi-bindgen: $UNIFFI_BINDGEN"
    else
      say "cargo build -p bento-ffi --features bindgen --bin uniffi-bindgen"
      cargo build -p bento-ffi --features bindgen --bin uniffi-bindgen --locked
      UNIFFI_BINDGEN="$TARGET_DIR/debug/uniffi-bindgen$EXE"
    fi
    say "cargo build -p bento-ffi --lib"
    cargo build -p bento-ffi --lib --locked
  )
  if [ -z "$UNIFFI_BINDGEN" ] || [ ! -x "$UNIFFI_BINDGEN" ]; then
    UNIFFI_BINDGEN="$TARGET_DIR/debug/uniffi-bindgen$EXE"
  fi
  [ -f "$TARGET_DIR/debug/$HOST_LIB" ] || die "missing $TARGET_DIR/debug/$HOST_LIB after the build"
  reset_dir "$BINDINGS_OUT"
  # uniffi.toml (package dev.bento.engine.ffi) is found through the crate's manifest; run from the workspace.
  (
    cd "$ENGINE"
    "$UNIFFI_BINDGEN" generate --library "$TARGET_DIR/debug/$HOST_LIB" \
      --language kotlin --out-dir "$BINDINGS_OUT" --no-format
  )
  [ -n "$(find "$BINDINGS_OUT" -name '*.kt' -print -quit)" ] || die "uniffi-bindgen wrote no Kotlin file"
  if [ -n "$HOST_LIB_OUT" ]; then
    reset_dir "$HOST_LIB_OUT"
    cp "$TARGET_DIR/debug/$HOST_LIB" "$HOST_LIB_OUT/$HOST_LIB"
  fi
  say "bindings: $(cd "$BINDINGS_OUT" && find . -name '*.kt' | sort | tr '\n' ' ')"
fi
