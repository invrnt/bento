#!/usr/bin/env bash
# Builds the static llama.cpp libraries that the `bento-llama` crate links into the engine, so Android computes the
# embedding of a search query in process (docs/design/smart-search.md §Android). Same pinned source as llama-server
# (scripts/build-llama-server.sh is the single place where the tag and digest live).
#
#   scripts/build-llama-embed.sh --abi ABI --out DIR [--ndk DIR] [--platform N] [--cache DIR] [--jobs N] [--force]
#
#   --abi ABI       arm64-v8a, x86_64 (Android, with the NDK) or host (this machine, for the opt-in real-model test)
#   --out DIR       output: DIR/include (llama.h, ggml headers), DIR/lib (libllama.a, libggml*.a), DIR/bento-llama.json
#   --ndk DIR       Android NDK (default $ANDROID_NDK_HOME)
#   --platform N    Android API level (default 26)
#   --cache DIR     source and build cache (default $BENTO_LLAMA_CACHE or ~/.cache/bento/llama.cpp)
#
# Point the engine build at the output with BENTO_LLAMA_DIR=DIR (scripts/build-android-engine.sh does this).
# CPU baseline: arm64 is armv8.2-a+dotprod (the engine only loads the model when the CPU reports dotprod);
# x86_64 is SSE4.2, the Android x86_64 ABI baseline (emulators).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
eval "$(grep -E '^LLAMA_CPP_(TAG|BUILD_NUMBER|COMMIT|SOURCE_URL|SOURCE_SHA256)=' "$ROOT/scripts/build-llama-server.sh")"
: "${LLAMA_CPP_TAG:?pin not found in build-llama-server.sh}" "${LLAMA_CPP_SOURCE_SHA256:?}"

ABI=""
OUT=""
NDK="${ANDROID_NDK_HOME:-}"
PLATFORM=26
CACHE="${BENTO_LLAMA_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/bento/llama.cpp}"
JOBS=""
FORCE=0

die() { echo "build-llama-embed: $*" >&2; exit 1; }
say() { echo "build-llama-embed: $*" >&2; }

while [ $# -gt 0 ]; do
  case "$1" in
    --abi) ABI="${2:?--abi needs a value}"; shift 2 ;;
    --out) OUT="${2:?--out needs a directory}"; shift 2 ;;
    --ndk) NDK="${2:?--ndk needs a directory}"; shift 2 ;;
    --platform) PLATFORM="${2:?--platform needs an API level}"; shift 2 ;;
    --cache) CACHE="${2:?--cache needs a directory}"; shift 2 ;;
    --jobs) JOBS="${2:?--jobs needs a number}"; shift 2 ;;
    --force) FORCE=1; shift ;;
    -h|--help) sed -n '2,17p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1 (see --help)" ;;
  esac
done
[ -n "$ABI" ] || die "--abi is required"
[ -n "$OUT" ] || die "--out is required"
JOBS="${JOBS:-$( (command -v nproc >/dev/null && nproc) || sysctl -n hw.logicalcpu 2>/dev/null || echo 2)}"
command -v cmake >/dev/null 2>&1 || die "cmake is required (3.21 or later)"

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | awk '{print $1}'
  else shasum -a 256 "$1" | awk '{print $1}'
  fi
}

# Only the library: no common, tools, server, network or OpenMP. Static, so the engine .so carries it whole.
CMAKE_ARGS=(
  -DCMAKE_BUILD_TYPE=Release
  -DBUILD_SHARED_LIBS=OFF
  -DCMAKE_POSITION_INDEPENDENT_CODE=ON
  -DLLAMA_BUILD_NUMBER="$LLAMA_CPP_BUILD_NUMBER"
  -DLLAMA_BUILD_COMMIT="$LLAMA_CPP_COMMIT"
  -DLLAMA_BUILD_COMMON=OFF
  -DLLAMA_BUILD_TESTS=OFF
  -DLLAMA_BUILD_TOOLS=OFF
  -DLLAMA_BUILD_EXAMPLES=OFF
  -DLLAMA_BUILD_SERVER=OFF
  -DLLAMA_BUILD_APP=OFF
  -DLLAMA_BUILD_UI=OFF
  -DLLAMA_USE_PREBUILT_UI=OFF
  -DLLAMA_CONNECT=OFF
  -DLLAMA_OPENSSL=OFF
  -DGGML_OPENMP=OFF
  -DGGML_BACKEND_DL=OFF
)
case "$ABI" in
  arm64-v8a|x86_64)
    [ -n "$NDK" ] && [ -f "$NDK/build/cmake/android.toolchain.cmake" ] ||
      die "no Android NDK at '${NDK}' (pass --ndk or set ANDROID_NDK_HOME)"
    CMAKE_ARGS+=(
      -DCMAKE_TOOLCHAIN_FILE="$NDK/build/cmake/android.toolchain.cmake"
      -DANDROID_ABI="$ABI"
      -DANDROID_PLATFORM="android-$PLATFORM"
      -DANDROID_STL=c++_static
      -DGGML_NATIVE=OFF
    )
    if [ "$ABI" = "arm64-v8a" ]; then
      CMAKE_ARGS+=(-DGGML_CPU_ARM_ARCH=armv8.2-a+dotprod)
    else
      CMAKE_ARGS+=(-DGGML_AVX=OFF -DGGML_AVX2=OFF -DGGML_AVX512=OFF -DGGML_FMA=OFF -DGGML_F16C=OFF -DGGML_BMI2=OFF
        -DGGML_SSE42=ON)
    fi
    ;;
  host) CMAKE_ARGS+=(-DGGML_NATIVE=ON) ;;
  *) die "unknown ABI: $ABI" ;;
esac

FINGERPRINT="$(printf '%s\n' "$LLAMA_CPP_TAG" "$LLAMA_CPP_SOURCE_SHA256" "$ABI" "$PLATFORM" "${CMAKE_ARGS[@]}" |
  { if command -v sha256sum >/dev/null 2>&1; then sha256sum; else shasum -a 256; fi; } | awk '{print $1}')"
if [ "$FORCE" -eq 0 ] && [ -f "$OUT/bento-llama.json" ] && grep -q "\"fingerprint\": \"$FINGERPRINT\"" "$OUT/bento-llama.json" &&
  [ -f "$OUT/lib/libllama.a" ]; then
  say "$OUT is up to date (llama.cpp $LLAMA_CPP_TAG, $ABI)"
  exit 0
fi

mkdir -p "$CACHE"
TARBALL="$CACHE/llama.cpp-$LLAMA_CPP_TAG.tar.gz"
if [ ! -f "$TARBALL" ] || [ "$(sha256_of "$TARBALL")" != "$LLAMA_CPP_SOURCE_SHA256" ]; then
  say "downloading $LLAMA_CPP_SOURCE_URL"
  rm -f "$TARBALL.part"
  curl -fL --retry 3 --proto '=https' --tlsv1.2 -o "$TARBALL.part" "$LLAMA_CPP_SOURCE_URL"
  mv "$TARBALL.part" "$TARBALL"
fi
ACTUAL="$(sha256_of "$TARBALL")"
[ "$ACTUAL" = "$LLAMA_CPP_SOURCE_SHA256" ] || { rm -f "$TARBALL"; die "source digest mismatch: got $ACTUAL"; }

WORK="$CACHE/$LLAMA_CPP_TAG-embed-$ABI"
SRC="$WORK/src"
BUILD="$WORK/build"
rm -rf "$SRC"
mkdir -p "$SRC" "$BUILD"
tar -xzf "$TARBALL" -C "$SRC" --strip-components=1
GENERATOR=()
if command -v ninja >/dev/null 2>&1; then GENERATOR=(-G Ninja); fi
if [ -f "$BUILD/CMakeCache.txt" ] && ! grep -q "$FINGERPRINT" "$BUILD/bento-fingerprint" 2>/dev/null; then
  rm -rf "$BUILD"
  mkdir -p "$BUILD"
fi
echo "$FINGERPRINT" > "$BUILD/bento-fingerprint"

say "building llama.cpp $LLAMA_CPP_TAG (static) for $ABI"
cmake -S "$SRC" -B "$BUILD" "${GENERATOR[@]}" "${CMAKE_ARGS[@]}" >&2
cmake --build "$BUILD" --config Release --target llama -j "$JOBS" >&2

rm -rf "$OUT"
mkdir -p "$OUT/include" "$OUT/lib"
cp "$SRC/include/llama.h" "$OUT/include/"
cp "$SRC"/ggml/include/*.h "$OUT/include/"
find "$BUILD" -name '*.a' \( -name 'libllama.a' -o -name 'libggml*.a' \) -exec cp {} "$OUT/lib/" \;
for lib in libllama.a libggml.a libggml-base.a libggml-cpu.a; do
  [ -f "$OUT/lib/$lib" ] || die "the build did not produce $lib"
done
cp "$SRC/LICENSE" "$OUT/LICENSE-llama.cpp"
cat > "$OUT/bento-llama.json" <<EOF
{
  "schema_version": 1,
  "tag": "$LLAMA_CPP_TAG",
  "commit": "$LLAMA_CPP_COMMIT",
  "source_sha256": "$LLAMA_CPP_SOURCE_SHA256",
  "abi": "$ABI",
  "license": "MIT",
  "fingerprint": "$FINGERPRINT"
}
EOF
say "built $OUT ($(cd "$OUT/lib" && ls | tr '\n' ' '))"
