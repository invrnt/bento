#!/bin/sh
# Installs the standalone `bento` CLI (the Rust binary, with the native libraries it bundles) for the current user
# (Linux, macOS).
#
#   curl -fsSL https://raw.githubusercontent.com/invrnt/bento/main/scripts/install/install.sh | sh
#
# Environment:
#   BENTO_CLI_VERSION   version to install (e.g. 0.1.0); default: the latest Bento release (`vX.Y.Z`)
#   BENTO_CLI_BASE_URL  where the release assets live; default:
#                       https://github.com/invrnt/bento/releases/download/v<version>
#                       (a custom base must serve the archives, SHA256SUMS, SHA256SUMS.sig and, without
#                       BENTO_CLI_VERSION, a VERSION file)
#   BENTO_INSTALL_DIR   default: ${XDG_DATA_HOME:-$HOME/.local/share}/bento-cli
#   BENTO_BIN_DIR       default: $HOME/.local/bin
#
#   BENTO_ALLOWED_SIGNERS  an allowed_signers file to check SHA256SUMS.sig against instead of the
#                       built-in release key (for signed dry-run builds)
#   BENTO_INSTALL_PROGRESS  1: show a progress bar while the archive downloads (`bento upgrade` sets it on a
#                       terminal)
#   BENTO_CLI_PACKAGE   deb: install the release's .deb with apt (sudo) instead of the archive (`bento upgrade` on a
#                       .deb install; Linux only)
#
# Nothing runs with sudo, except apt for BENTO_CLI_PACKAGE=deb. Before anything is installed, SHA256SUMS.sig is checked against the Bento release key
# (when ssh-keygen 8.1+ is available, which macOS and current Linux distributions ship) and the archive's SHA-256
# against SHA256SUMS.
set -eu

REPOSITORY="invrnt/bento"

say() { printf '%s\n' "$*"; }
fail() { printf 'bento install: %s\n' "$*" >&2; exit 1; }

need() { command -v "$1" >/dev/null 2>&1 || fail "required command not found: $1"; }

fetch() {
  # fetch URL DESTINATION
  if command -v curl >/dev/null 2>&1; then
    curl --proto '=https' --tlsv1.2 -fsSL --retry 3 -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then
    wget -q -O "$2" "$1"
  else
    fail "curl or wget is required"
  fi
}

allow_insecure_base() {
  # A custom base may be a local http:// mirror (tests); curl's --proto would refuse it.
  case "$1" in
    http://127.0.0.1*|http://localhost*|file://*) return 0 ;;
    *) return 1 ;;
  esac
}

fetch_with_progress() {
  # fetch_with_progress URL DESTINATION: like fetch_from_base, with curl's progress bar on stderr when asked.
  if [ "${BENTO_INSTALL_PROGRESS:-}" = "1" ] && command -v curl >/dev/null 2>&1; then
    if allow_insecure_base "$BASE_URL"; then
      curl -fL --progress-bar -o "$2" "$1"
    else
      curl --proto '=https' --tlsv1.2 -fL --progress-bar --retry 3 -o "$2" "$1"
    fi
  else
    fetch_from_base "$1" "$2"
  fi
}

fetch_from_base() {
  if allow_insecure_base "$BASE_URL" && command -v curl >/dev/null 2>&1; then
    curl -fsSL -o "$2" "$1"
  else
    fetch "$1" "$2"
  fi
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  elif command -v openssl >/dev/null 2>&1; then
    openssl dgst -sha256 "$1" | awk '{print $NF}'
  else
    fail "sha256sum, shasum or openssl is required to verify the download"
  fi
}

# Public key that signs SHA256SUMS: a copy of scripts/release/allowed_signers (kept equal by
# scripts/release/test/installers.test.ts).
RELEASE_ALLOWED_SIGNERS='bento-release namespaces="bento-release" ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFwT4ABdIP8Z/c0yscumdxT8wh2DI9i4YUgpYXf8UJyp'

ssh_keygen_verifies() {
  # OpenSSH 8.1+ knows `-Y verify` (this probe only complains about missing arguments); older ones reject -Y.
  command -v ssh-keygen >/dev/null 2>&1 || return 1
  probe="$(ssh-keygen -Y verify </dev/null 2>&1 || true)"
  case "$probe" in
    *option*|*usage:*|*Usage:*) return 1 ;;
  esac
  return 0
}

verify_signature() {
  # verify_signature DIR: DIR/SHA256SUMS must carry a good release signature before any checksum in it is trusted.
  if ! ssh_keygen_verifies; then
    say "Note: ssh-keygen with -Y verify (OpenSSH 8.1+) is not available, so the release signature was not checked."
    return 0
  fi
  fetch_from_base "$BASE_URL/SHA256SUMS.sig" "$1/SHA256SUMS.sig" \
    || fail "could not download $BASE_URL/SHA256SUMS.sig; nothing was installed"
  if [ -n "${BENTO_ALLOWED_SIGNERS:-}" ]; then
    signers="$BENTO_ALLOWED_SIGNERS"
    [ -f "$signers" ] || fail "BENTO_ALLOWED_SIGNERS file not found: $signers"
  else
    signers="$1/allowed_signers"
    printf '%s\n' "$RELEASE_ALLOWED_SIGNERS" > "$signers"
  fi
  if ! ssh-keygen -Y verify -f "$signers" -I bento-release -n bento-release -s "$1/SHA256SUMS.sig" \
    < "$1/SHA256SUMS" >"$1/verify.log" 2>&1; then
    fail "SHA256SUMS is not signed by the Bento release key ($(tail -n 1 "$1/verify.log")); nothing was installed"
  fi
}

detect_os() {
  case "$(uname -s)" in
    Linux) printf 'linux' ;;
    Darwin) printf 'macos' ;;
    *) fail "unsupported system $(uname -s); on Windows use scripts/install/install.ps1" ;;
  esac
}

detect_arch() {
  case "$(uname -m)" in
    x86_64|amd64) printf 'x64' ;;
    aarch64|arm64) printf 'arm64' ;;
    *) fail "unsupported processor $(uname -m) (supported: x86_64, arm64)" ;;
  esac
}

latest_version() {
  api_file="$WORK/releases.json"
  # releases/latest is the product release; Android releases are published with --latest=false.
  fetch "https://api.github.com/repos/$REPOSITORY/releases/latest" "$api_file" \
    || fail "could not read the latest release; set BENTO_CLI_VERSION"
  version="$(grep -o '"tag_name": *"v[0-9][^"]*"' "$api_file" | head -n 1 | sed 's/.*"v\([^"]*\)"/\1/')"
  [ -n "$version" ] || fail "no CLI release found; set BENTO_CLI_VERSION"
  printf '%s' "$version"
}

need uname
need tar
need awk
need sed
need grep
need mktemp

OS="$(detect_os)"
ARCH="$(detect_arch)"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/bento-install.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT INT TERM

VERSION="${BENTO_CLI_VERSION:-}"
BASE_URL="${BENTO_CLI_BASE_URL:-}"
if [ -n "$BASE_URL" ]; then
  BASE_URL="${BASE_URL%/}"
  if [ -z "$VERSION" ]; then
    fetch_from_base "$BASE_URL/VERSION" "$WORK/VERSION" || fail "could not read $BASE_URL/VERSION; set BENTO_CLI_VERSION"
    VERSION="$(tr -d ' \r\n' < "$WORK/VERSION")"
  fi
else
  [ -n "$VERSION" ] || VERSION="$(latest_version)"
  BASE_URL="https://github.com/$REPOSITORY/releases/download/v${VERSION#v}"
fi
VERSION="${VERSION#v}"
case "$VERSION" in
  ''|*[!0-9A-Za-z.+-]*) fail "invalid version '$VERSION'" ;;
esac

PACKAGE="${BENTO_CLI_PACKAGE:-archive}"
case "$PACKAGE" in
  archive) ASSET="bento-cli-$VERSION-$OS-$ARCH.tar.gz" ;;
  deb)
    [ "$OS" = "linux" ] || fail "BENTO_CLI_PACKAGE=deb is only for Linux"
    case "$ARCH" in x64) DEB_ARCH="amd64" ;; *) DEB_ARCH="arm64" ;; esac
    ASSET="bento-cli_${VERSION}_${DEB_ARCH}.deb"
    ;;
  *) fail "unknown BENTO_CLI_PACKAGE '$PACKAGE' (archive or deb)" ;;
esac
say "Downloading Bento CLI $VERSION ($OS-$ARCH)..."
fetch_with_progress "$BASE_URL/$ASSET" "$WORK/$ASSET" || fail "download failed: $BASE_URL/$ASSET"
fetch_from_base "$BASE_URL/SHA256SUMS" "$WORK/SHA256SUMS" || fail "checksum list download failed: $BASE_URL/SHA256SUMS"
verify_signature "$WORK"

EXPECTED="$(awk -v name="$ASSET" '$2 == name || $2 == "*" name { print $1; exit }' "$WORK/SHA256SUMS")"
[ -n "$EXPECTED" ] || fail "$ASSET is not listed in SHA256SUMS"
ACTUAL="$(sha256_of "$WORK/$ASSET")"
[ "$EXPECTED" = "$ACTUAL" ] || fail "checksum mismatch for $ASSET; nothing was installed"
say "Verified (SHA-256 $ACTUAL)."

if [ "$PACKAGE" = "deb" ]; then
  if command -v apt-get >/dev/null 2>&1; then
    set -- apt-get install -y --allow-downgrades "$WORK/$ASSET"
  else
    need dpkg
    set -- dpkg -i "$WORK/$ASSET"
  fi
  # apt reads the package as root; the scratch folder is private to this user.
  chmod 755 "$WORK" && chmod 644 "$WORK/$ASSET"
  say "Installing $ASSET (your password may be asked)..."
  if [ "$(id -u)" -eq 0 ]; then
    "$@" || fail "$1 could not install $ASSET"
  else
    need sudo
    sudo "$@" || fail "$1 could not install $ASSET"
  fi
  say "Bento CLI $VERSION installed from $ASSET."
  exit 0
fi

mkdir -p "$WORK/extract"
tar -xzf "$WORK/$ASSET" -C "$WORK/extract"
[ -x "$WORK/extract/bento/bento" ] || fail "unexpected archive layout (bento/bento missing)"

INSTALL_DIR="${BENTO_INSTALL_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/bento-cli}"
BIN_DIR="${BENTO_BIN_DIR:-$HOME/.local/bin}"
APP_DIR="$INSTALL_DIR/app"
mkdir -p "$INSTALL_DIR" "$BIN_DIR"
chmod 700 "$INSTALL_DIR" 2>/dev/null || true

# Swap the whole app directory so a running daemon keeps its files until it restarts.
rm -rf "$INSTALL_DIR/app.new" "$INSTALL_DIR/app.old"
mv "$WORK/extract/bento" "$INSTALL_DIR/app.new"
if [ -d "$APP_DIR" ]; then mv "$APP_DIR" "$INSTALL_DIR/app.old"; fi
mv "$INSTALL_DIR/app.new" "$APP_DIR"
rm -rf "$INSTALL_DIR/app.old"
ln -sf "$APP_DIR/bento" "$BIN_DIR/bento"

say "Bento CLI $VERSION installed: $BIN_DIR/bento"
case ":${PATH:-}:" in
  *":$BIN_DIR:"*) ;;
  *) say "Add $BIN_DIR to your PATH, for example:  echo 'export PATH=\"$BIN_DIR:\$PATH\"' >> ~/.profile" ;;
esac
say ""
say "Next step:  bento setup"
