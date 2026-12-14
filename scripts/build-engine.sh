#!/usr/bin/env bash
# Builds the Rust engine's release binaries (`bento` and `bento-sidecar`, apps/engine/crates/bento-cli) for this
# machine with `cargo build --release -p bento-cli --locked`. The desktop bundles `bento-sidecar`
# (apps/desktop/scripts/build-sidecar.mjs calls this script with --sidecar-only); the CLI release ships `bento`.
#
#   scripts/build-engine.sh [--out DIR] [--sidecar-only] [--target TRIPLE] [--profile NAME]
#                           [--libheif-prefix DIR] [--pdfium FILE]
#
#   --out DIR             copy the binaries into DIR (default: leave them in apps/engine/target/<profile path>)
#   --sidecar-only        build and copy only bento-sidecar (the desktop bundle)
#   --target TRIPLE       cross-compile target (default: the host)
#   --profile NAME        Cargo profile (default $BENTO_CARGO_PROFILE or release; e.g. ci-release for fast CI)
#   --libheif-prefix DIR  build against the libheif under DIR (or BENTO_LIBHEIF_PREFIX) and, with --out, bundle it:
#                         Linux/macOS: a prefix from scripts/build-libheif.sh; libheif and libde265 are copied next
#                           to the binaries, which get an $ORIGIN / @loader_path rpath, and the result is checked
#                           to load nothing from DIR or a package manager.
#                         Windows: a vcpkg installed tree (e.g. $VCPKG_ROOT/installed/x64-windows, dynamic triplet);
#                           its bin/*.dll (heif.dll, libde265.dll) are copied next to the .exe files.
#   --pdfium FILE         copy a PDFium shared library next to the binaries (or set BENTO_PDFIUM_LIBRARY);
#                         `--pdfium download` fetches the pinned, checksum-verified bblanchon/pdfium-binaries build
#                         (chromium/8179, the API pdfium-render 0.9.7 binds) for the target platform
#
# Native libraries (see docs/architecture/desktop-runtime-settings.md, Packaging):
#   libheif   linked at build time (bento-adapters' default `heif` feature; libheif-rs uses the libheif 1.17 API, so
#             libheif >= 1.17 and pkg-config; Windows resolves it through vcpkg). Needed at run time unless bundled
#             with --libheif-prefix.
#   PDFium    optional at run time: pdfium-render loads libpdfium.so / libpdfium.dylib / pdfium.dll from the
#             directory of the executable (symlinks resolved), then BENTO_PDFIUM_LIBRARY at run time, then the system
#             library path. Without it PDF previews and PDF text extraction are skipped; everything else works.
#             pdfium-render 0.9.7 binds the PDFium 8179 API eagerly, so an older build (such as
#             chromium/6462) fails to bind and is logged as an incompatible PDFium version.
set -euo pipefail
# A failing command under `set -e` otherwise exits without saying which one.
trap 'rc=$?; echo "$(basename "$0"): line $LINENO: \"$BASH_COMMAND\" exited $rc" >&2' ERR

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ENGINE="$ROOT/apps/engine"
OUT=""
SIDECAR_ONLY=0
TARGET=""
PROFILE="${BENTO_CARGO_PROFILE:-release}"
LIBHEIF_PREFIX="${BENTO_LIBHEIF_PREFIX:-}"
PDFIUM="${BENTO_PDFIUM_LIBRARY:-}"

die() { echo "build-engine: $*" >&2; exit 1; }
say() { echo "build-engine: $*" >&2; }

while [ $# -gt 0 ]; do
  case "$1" in
    --out) OUT="${2:?--out needs a directory}"; shift 2 ;;
    --sidecar-only) SIDECAR_ONLY=1; shift ;;
    --target) TARGET="${2:?--target needs a triple}"; shift 2 ;;
    --profile) PROFILE="${2:?--profile needs a name}"; shift 2 ;;
    --libheif-prefix) LIBHEIF_PREFIX="${2:?--libheif-prefix needs a directory}"; shift 2 ;;
    --pdfium) PDFIUM="${2:?--pdfium needs a file}"; shift 2 ;;
    -h|--help) sed -n '2,31p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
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
  [ -d "$LIBHEIF_PREFIX" ] || die "--libheif-prefix: $LIBHEIF_PREFIX is not a directory"
  LIBHEIF_PREFIX="$(cd "$LIBHEIF_PREFIX" && pwd)"
  if [ -n "$EXE" ]; then
    # vcpkg-rs (libheif-sys' Windows path) links the DLL build of the tree's triplet.
    ls "$LIBHEIF_PREFIX"/bin/*heif*.dll >/dev/null 2>&1 || die "no heif DLL under $LIBHEIF_PREFIX/bin (vcpkg tree?)"
    export VCPKGRS_DYNAMIC=1
    export VCPKGRS_TRIPLET="${VCPKGRS_TRIPLET:-$(basename "$LIBHEIF_PREFIX")}"
    if [ -z "${VCPKG_ROOT:-}" ]; then
      VCPKG_ROOT="$(cd "$LIBHEIF_PREFIX/../.." && pwd)"
      command -v cygpath >/dev/null 2>&1 && VCPKG_ROOT="$(cygpath -m "$VCPKG_ROOT")"
      export VCPKG_ROOT
    fi
  else
    [ -f "$LIBHEIF_PREFIX/lib/pkgconfig/libheif.pc" ] || die "no libheif.pc under $LIBHEIF_PREFIX/lib/pkgconfig"
    export PKG_CONFIG_PATH="$LIBHEIF_PREFIX/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
    case "$OS" in
      # rpath-link lets the linker resolve libheif's own NEEDED libde265 from the prefix.
      Linux) RUSTFLAGS_EXTRA="-C link-arg=-Wl,-rpath-link,$LIBHEIF_PREFIX/lib" ;;
    esac
    if [ -n "$OUT" ]; then
      case "$OS" in
        Linux) RUSTFLAGS_EXTRA+=" -C link-arg=-Wl,-rpath,\$ORIGIN" ;;
        Darwin) RUSTFLAGS_EXTRA+=" -C link-arg=-Wl,-rpath,@loader_path" ;;
      esac
    fi
  fi
fi
if [ -z "$EXE" ]; then
  command -v pkg-config >/dev/null 2>&1 || die "pkg-config is required to find libheif"
  pkg-config --atleast-version=1.17 libheif ||
    die "libheif >= 1.17 not found by pkg-config ($(pkg-config --modversion libheif 2>/dev/null || echo none));" \
      "install libheif-dev (Debian/Ubuntu) or brew libheif, or pass --libheif-prefix DIR"
fi

# Copies the prefix's shared libraries (libheif, libde265) next to the binaries under the name the dynamic loader
# looks up (ELF SONAME / Mach-O install name), then checks that the binaries resolve them from there.
bundle_libheif() {
  local lib name bin
  case "$OS" in
    Linux)
      for lib in "$LIBHEIF_PREFIX"/lib/*.so; do
        [ -e "$lib" ] || continue
        name="$(objdump -p "$lib" | awk '$1 == "SONAME" { print $2 }')"
        [ -n "$name" ] || name="$(basename "$lib")"
        cp -fL "$lib" "$OUT/$name"
        chmod 0755 "$OUT/$name"
      done
      for bin in "${BINS[@]}"; do
        # Captured first: `grep -q` closing a pipe early would fail it under pipefail.
        local dynamic
        dynamic="$(readelf -d "$OUT/$bin")"
        grep -Eq '(RUNPATH|RPATH).*\$ORIGIN' <<<"$dynamic" || die "$bin has no \$ORIGIN rpath"
        # Resolve exactly as an installed copy would: no LD_LIBRARY_PATH, nothing from the prefix.
        local resolved
        resolved="$(env -u LD_LIBRARY_PATH ldd "$OUT/$bin")"
        if grep -q 'not found' <<<"$resolved"; then die "$bin has unresolved libraries:"$'\n'"$resolved"; fi
        for name in libheif libde265; do
          grep -E "^\s*$name\.so" <<<"$resolved" | grep -F "=> $OUT/" >/dev/null ||
            die "$bin does not load $name from $OUT:"$'\n'"$resolved"
        done
      done
      ;;
    Darwin)
      local bundled=()
      for lib in "$LIBHEIF_PREFIX"/lib/*.dylib; do
        [ -e "$lib" ] && [ ! -L "$lib" ] || continue
        name="$(basename "$(otool -D "$lib" | tail -n 1)")"
        cp -f "$lib" "$OUT/$name"
        chmod 0755 "$OUT/$name"
        bundled+=("$name")
      done
      for bin in "${BINS[@]}"; do
        otool -l "$OUT/$bin" | grep -A2 LC_RPATH | grep '@loader_path' >/dev/null ||
          die "$bin has no @loader_path rpath"
      done
      for bin in "${BINS[@]}" ${bundled[@]+"${bundled[@]}"}; do
        if otool -L "$OUT/$bin" | tail -n +2 | grep -Ev '^[[:space:]]*(/usr/lib/|/System/|@rpath/)'; then
          die "$bin links a library outside the bundle (listed above)"
        fi
      done
      ;;
    *)
      for lib in "$LIBHEIF_PREFIX"/bin/*.dll; do
        if [ -e "$lib" ]; then cp -f "$lib" "$OUT/"; fi
      done
      # The engine and the vcpkg DLLs use the dynamic MSVC runtime; ship it app-locally so machines without the
      # Visual C++ Redistributable still start the sidecar.
      if [ -n "${SYSTEMROOT:-}" ] && command -v cygpath >/dev/null 2>&1; then
        local system32
        system32="$(cygpath -u "$SYSTEMROOT")/System32"
        for lib in vcruntime140.dll vcruntime140_1.dll msvcp140.dll; do
          if [ -f "$system32/$lib" ]; then cp -f "$system32/$lib" "$OUT/"; fi
        done
      fi
      ;;
  esac
}

# Pinned PDFium for `--pdfium download`: https://github.com/bblanchon/pdfium-binaries/releases/tag/chromium/8179
# (sha256 digests from the release's asset metadata). Bump together with pdfium-render.
PDFIUM_RELEASE="chromium/8179"
pdfium_digest() {
  case "$1" in
    linux-x64) echo b4766a6bf2856efbcc6c3cc7d6ae9022bdc6bb36ddc1acdd92d1f1873f773f4b ;;
    linux-arm64) echo 18bb6d568257b28d14f6c3b8bfb48caf73d4615b319ca4d43b424c2a03431d9f ;;
    mac-x64) echo b29bbfe37efcad5b443fa3556c0485ec96fc1992d5b19d84df49d48fbed1d0d2 ;;
    mac-arm64) echo 44b7c6f55dd33454d0909728bd0adf6c86a8e141b36f07a6b6f50e228e1dfb46 ;;
    win-x64) echo 836a77c9053f624839c66010cddea7b675628a36b8831d2330178bb169d241b6 ;;
    win-arm64) echo 9c659bf0cd9bdefcbf7ec0e4b1675c2961e0fdfd4ce097b411efd9742832fe06 ;;
    *) return 1 ;;
  esac
}

# Downloads the pinned PDFium for the target platform into a temporary directory, verifies its digest and prints
# the path of the shared library.
download_pdfium() {
  local triple platform arch digest dir archive member actual
  triple="${TARGET:-$(rustc -vV | awk '/^host:/ { print $2 }')}"
  case "$triple" in
    x86_64-*) arch=x64 ;;
    aarch64-*) arch=arm64 ;;
    *) die "--pdfium download: no pinned PDFium for $triple" ;;
  esac
  case "$triple" in
    *-linux-gnu*) platform="linux-$arch"; member="lib/libpdfium.so" ;;
    *-apple-darwin) platform="mac-$arch"; member="lib/libpdfium.dylib" ;;
    *-windows-*) platform="win-$arch"; member="bin/pdfium.dll" ;;
    *) die "--pdfium download: no pinned PDFium for $triple" ;;
  esac
  digest="$(pdfium_digest "$platform")" || die "--pdfium download: no pinned PDFium for $platform"
  dir="$(mktemp -d)"
  archive="$dir/pdfium-$platform.tgz"
  say "downloading PDFium $PDFIUM_RELEASE ($platform)"
  curl -fsSL --retry 3 -o "$archive" \
    "https://github.com/bblanchon/pdfium-binaries/releases/download/$PDFIUM_RELEASE/pdfium-$platform.tgz" ||
    die "--pdfium download: download failed"
  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$archive" | awk '{ print $1 }')"
  else
    actual="$(shasum -a 256 "$archive" | awk '{ print $1 }')"
  fi
  [ "$actual" = "$digest" ] || die "--pdfium download: sha256 mismatch for pdfium-$platform.tgz ($actual)"
  tar -xzf "$archive" -C "$dir" "$member" || die "--pdfium download: $member not in the archive"
  echo "$dir/$member"
}

CARGO_ARGS=(build -p bento-cli --locked)
if [ "$PROFILE" = "release" ]; then
  CARGO_ARGS+=(--release)
else
  CARGO_ARGS+=(--profile "$PROFILE")
fi
(( SIDECAR_ONLY )) && CARGO_ARGS+=(--bin bento-sidecar)
[ -n "$TARGET" ] && CARGO_ARGS+=(--target "$TARGET")
say "cargo ${CARGO_ARGS[*]}"
(
  cd "$ENGINE"
  if [ -n "$RUSTFLAGS_EXTRA" ]; then export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }$RUSTFLAGS_EXTRA"; fi
  cargo "${CARGO_ARGS[@]}"
)

TARGET_DIR="${CARGO_TARGET_DIR:-$ENGINE/target}"
BUILT="$TARGET_DIR/${TARGET:+$TARGET/}$PROFILE"
BINS=(bento-sidecar)
(( SIDECAR_ONLY )) || BINS+=(bento)
for bin in "${BINS[@]}"; do [ -x "$BUILT/$bin$EXE" ] || die "missing $BUILT/$bin$EXE after the build"; done

if [ -z "$OUT" ]; then
  for bin in "${BINS[@]}"; do say "built: $BUILT/$bin$EXE"; done
  exit 0
fi

mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd -P)"
for bin in "${BINS[@]}"; do cp -f "$BUILT/$bin$EXE" "$OUT/$bin$EXE"; done
if [ -n "$LIBHEIF_PREFIX" ]; then
  bundle_libheif
fi
if [ -n "$PDFIUM" ]; then
  if [ "$PDFIUM" = "download" ]; then PDFIUM="$(download_pdfium)"; fi
  [ -f "$PDFIUM" ] || die "PDFium library not found: $PDFIUM"
  case "$OS" in
    Linux) PDFIUM_NAME="libpdfium.so" ;;
    Darwin) PDFIUM_NAME="libpdfium.dylib" ;;
    *) PDFIUM_NAME="pdfium.dll" ;;
  esac
  cp -f "$PDFIUM" "$OUT/$PDFIUM_NAME"
fi
say "copied to $OUT: $(ls -1 "$OUT" | tr '\n' ' ')"
