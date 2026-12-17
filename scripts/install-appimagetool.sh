#!/usr/bin/env bash
# Installs a pinned, checksum-verified appimagetool and AppImage type2 runtime (x86_64) for
# scripts/install/build_appimage.sh, so release and CI builds never fetch the moving `continuous` releases.
#
#   scripts/install-appimagetool.sh --dir DIR [--github-env FILE] [--github-path FILE]
#
#   --dir DIR          install directory: DIR/bin/appimagetool and DIR/runtime-x86_64; the script is a no-op when DIR
#                      already holds this exact pinned pair (DIR/.bento-appimagetool-stamp)
#   --github-env FILE  append BENTO_APPIMAGE_RUNTIME=DIR/runtime-x86_64 to FILE (GitHub Actions: "$GITHUB_ENV")
#   --github-path FILE append DIR/bin to FILE (GitHub Actions: "$GITHUB_PATH")
#
# appimagetool is itself an AppImage. It is unpacked once with --appimage-extract (no FUSE needed, so it also works on
# GitHub-hosted runners and in containers) and DIR/bin/appimagetool runs the unpacked copy. build_appimage.sh passes
# BENTO_APPIMAGE_RUNTIME to `appimagetool --runtime-file`. Linux x86_64 only; needs curl or wget and sha256sum.
set -euo pipefail

# Pins: GitHub release assets; the SHA-256 values are the digests GitHub reports for those release assets.
APPIMAGETOOL_VERSION="1.9.1"
APPIMAGETOOL_SHA256="ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"
APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download"
APPIMAGETOOL_URL+="/${APPIMAGETOOL_VERSION}/appimagetool-x86_64.AppImage"
RUNTIME_VERSION="20251108"
RUNTIME_SHA256="2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"
RUNTIME_URL="https://github.com/AppImage/type2-runtime/releases/download/${RUNTIME_VERSION}/runtime-x86_64"

DIR=""
GITHUB_ENV_FILE=""
GITHUB_PATH_FILE=""

die() { echo "install-appimagetool: $*" >&2; exit 1; }
say() { echo "install-appimagetool: $*" >&2; }

while [ $# -gt 0 ]; do
  case "$1" in
    --dir) DIR="${2:?--dir needs a directory}"; shift 2 ;;
    --github-env) GITHUB_ENV_FILE="${2:?--github-env needs a file}"; shift 2 ;;
    --github-path) GITHUB_PATH_FILE="${2:?--github-path needs a file}"; shift 2 ;;
    -h|--help) sed -n '2,14p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1 (see --help)" ;;
  esac
done
[ -n "$DIR" ] || die "--dir DIR is required (see --help)"
[ "$(uname -s)-$(uname -m)" = "Linux-x86_64" ] || die "only Linux x86_64 hosts are supported"
command -v sha256sum >/dev/null 2>&1 || die "sha256sum is required"

mkdir -p "$DIR"
DIR="$(cd "$DIR" && pwd)"
STAMP="$DIR/.bento-appimagetool-stamp"
PINS="appimagetool ${APPIMAGETOOL_VERSION} ${APPIMAGETOOL_SHA256} runtime ${RUNTIME_VERSION} ${RUNTIME_SHA256}"

fetch() {
  local url="$1" out="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --retry 3 --proto '=https' -o "$out" "$url"
  elif command -v wget >/dev/null 2>&1; then
    wget -q --https-only -O "$out" "$url"
  else
    die "curl or wget is required"
  fi
}

verify() {
  local file="$1" expected="$2" got
  got="$(sha256sum "$file" | cut -d' ' -f1)"
  [ "$got" = "$expected" ] || die "$(basename "$file"): SHA-256 $got does not match the pin $expected"
}

if [ -f "$STAMP" ] && [ "$(cat "$STAMP")" = "$PINS" ] && [ -x "$DIR/bin/appimagetool" ] &&
  [ -f "$DIR/runtime-x86_64" ]; then
  verify "$DIR/runtime-x86_64" "$RUNTIME_SHA256"
  say "appimagetool $APPIMAGETOOL_VERSION and runtime $RUNTIME_VERSION already in $DIR"
else
  rm -rf "${DIR:?}/bin" "${DIR:?}/appimagetool.AppDir" "${DIR:?}/runtime-x86_64" "$STAMP"
  WORK="$(mktemp -d "${TMPDIR:-/tmp}/bento-appimagetool.XXXXXX")"
  trap 'rm -rf "$WORK"' EXIT
  say "downloading appimagetool $APPIMAGETOOL_VERSION and type2 runtime $RUNTIME_VERSION"
  fetch "$APPIMAGETOOL_URL" "$WORK/appimagetool-x86_64.AppImage"
  verify "$WORK/appimagetool-x86_64.AppImage" "$APPIMAGETOOL_SHA256"
  fetch "$RUNTIME_URL" "$WORK/runtime-x86_64"
  verify "$WORK/runtime-x86_64" "$RUNTIME_SHA256"

  chmod 0755 "$WORK/appimagetool-x86_64.AppImage"
  (cd "$WORK" && ./appimagetool-x86_64.AppImage --appimage-extract >/dev/null)
  [ -x "$WORK/squashfs-root/AppRun" ] || die "appimagetool did not unpack an AppRun"
  mv "$WORK/squashfs-root" "$DIR/appimagetool.AppDir"
  mv "$WORK/runtime-x86_64" "$DIR/runtime-x86_64"
  mkdir -p "$DIR/bin"
  cat > "$DIR/bin/appimagetool" <<'EOF'
#!/bin/sh
exec "$(dirname "$(readlink -f "$0")")/../appimagetool.AppDir/AppRun" "$@"
EOF
  chmod 0755 "$DIR/bin/appimagetool"
  echo "$PINS" > "$STAMP"
fi

"$DIR/bin/appimagetool" --version >/dev/null 2>&1 || die "the unpacked appimagetool does not run"
[ -z "$GITHUB_ENV_FILE" ] || echo "BENTO_APPIMAGE_RUNTIME=$DIR/runtime-x86_64" >> "$GITHUB_ENV_FILE"
[ -z "$GITHUB_PATH_FILE" ] || echo "$DIR/bin" >> "$GITHUB_PATH_FILE"
say "appimagetool $APPIMAGETOOL_VERSION in $DIR/bin, runtime: $DIR/runtime-x86_64"
