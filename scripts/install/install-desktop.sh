#!/bin/sh
# Installs Bento Desktop for the current user on macOS or Linux (no sudo required).
# macOS 13+ (Apple silicon or Intel): Bento.app goes to ~/Applications.
# Linux: Ubuntu, Debian, Mint, Pop!_OS, Fedora, Arch, Omarchy, Manjaro, openSUSE, and other distros.
#
#   curl -fsSL https://bentocloud.app/install.sh | sh
#
# The macOS app is not signed or notarized by Apple yet. A browser download of it is quarantined and Gatekeeper
# blocks its first launch; this script downloads it with curl, which adds no quarantine, after checking the
# release signature and the SHA-256 below, so Bento opens normally.
#
# Options:
#   --version <X.Y.Z>    install a specific version (default: latest release)
#   --local <path>       install from a local .tar.xz, .tar.gz, .zip, or unpacked Bento folder (Bento.app on macOS)
#   --dir <path>         install directory (default: $HOME/.local/opt/bento; on macOS $HOME/Applications)
#   --uninstall          remove Bento Desktop (keeps your library and settings)
#
# Environment:
#   BENTO_DESKTOP_VERSION   same as --version
#   BENTO_DESKTOP_BASE_URL  custom release mirror URL
#   BENTO_DESKTOP_DIR       same as --dir
#   BENTO_BIN_DIR           default: $HOME/.local/bin
#   BENTO_ALLOWED_SIGNERS   allowed_signers file used instead of the built-in release key
#
# Downloads are checked before installing: SHA256SUMS.sig against the Bento release key (when ssh-keygen
# 8.1+ is available) and the archive against SHA256SUMS. --local installs are not checked.
set -eu

REPOSITORY="invrnt/bento"
OS="$(uname -s)"
if [ "$OS" = "Darwin" ]; then
  INSTALL_DIR="${BENTO_DESKTOP_DIR:-$HOME/Applications}"
else
  INSTALL_DIR="${BENTO_DESKTOP_DIR:-$HOME/.local/opt/bento}"
fi
BIN_DIR="${BENTO_BIN_DIR:-$HOME/.local/bin}"
XDG_DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
APPS_DIR="$XDG_DATA/applications"
ICONS_DIR="$XDG_DATA/icons/hicolor/512x512/apps"
VERSION="${BENTO_DESKTOP_VERSION:-}"
BASE_URL="${BENTO_DESKTOP_BASE_URL:-}"
LOCAL_SOURCE=""
UNINSTALL=0

say() { printf '%s\n' "$*"; }
fail() { printf 'bento desktop install: %s\n' "$*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || fail "required command not found: $1"; }

while [ "$#" -gt 0 ]; do
  case "$1" in
    --version) VERSION="${2:?--version requires a value}"; shift 2 ;;
    --local) LOCAL_SOURCE="${2:?--local requires a path}"; shift 2 ;;
    --dir) INSTALL_DIR="${2:?--dir requires a path}"; shift 2 ;;
    --uninstall) UNINSTALL=1; shift ;;
    -h|--help) sed -n '2,26p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) fail "unknown argument: $1 (see --help)" ;;
  esac
done

refresh_desktop_db() {
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
  fi
  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f "$XDG_DATA/icons/hicolor" >/dev/null 2>&1 || true
  fi
}

if [ "$UNINSTALL" -eq 1 ] && [ "$OS" = "Darwin" ]; then
  rm -rf "$INSTALL_DIR/Bento.app"
  say "Bento Desktop uninstalled. Your library and settings remain untouched in ~/Library/Application Support/Bento."
  exit 0
fi

if [ "$UNINSTALL" -eq 1 ]; then
  rm -rf "$INSTALL_DIR"
  rm -f "$BIN_DIR/bento-desktop" "$APPS_DIR/bento-desktop.desktop" "$ICONS_DIR/bento.png" "$ICONS_DIR/bento-desktop.png"
  refresh_desktop_db
  say "Bento Desktop uninstalled. Your library and settings remain untouched in ${XDG_CONFIG_HOME:-$HOME/.config}/Bento."
  exit 0
fi

case "$OS" in
  Linux) PLATFORM="linux" ;;
  Darwin) PLATFORM="darwin" ;;
  *) fail "this installer is for macOS and Linux (got $OS); on Windows run: irm https://bentocloud.app/install.ps1 | iex" ;;
esac
case "$(uname -m)" in
  x86_64|amd64) ARCH="x64" ;;
  aarch64|arm64) ARCH="arm64" ;;
  *) fail "unsupported architecture: $(uname -m)" ;;
esac
# A shell running under Rosetta reports x86_64 on Apple silicon; install the native build anyway.
if [ "$OS" = "Darwin" ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = "1" ]; then ARCH="arm64"; fi
if [ "$OS" = "Darwin" ]; then
  MACOS_MAJOR="$(sw_vers -productVersion 2>/dev/null | cut -d. -f1)"
  case "$MACOS_MAJOR" in
    ''|*[!0-9]*) ;;
    *) [ "$MACOS_MAJOR" -ge 13 ] || say "Warning: Bento needs macOS 13 or later; this Mac runs $(sw_vers -productVersion)." ;;
  esac
fi

fetch() {
  if command -v curl >/dev/null 2>&1; then
    curl --proto '=https' --tlsv1.2 -fsSL --retry 3 -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then
    wget -q -O "$2" "$1"
  else
    fail "curl or wget is required"
  fi
}

allow_insecure_base() {
  case "$1" in
    http://127.0.0.1*|http://localhost*|file://*) return 0 ;;
    *) return 1 ;;
  esac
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
    fail "sha256sum or openssl is required to verify the download"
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

latest_version() {
  api_file="$WORK/releases.json"
  fetch "https://api.github.com/repos/$REPOSITORY/releases/latest" "$api_file" \
    || fail "could not read latest release; pass --version X.Y.Z"
  found="$(grep -o '"tag_name": *"v[0-9][^"]*"' "$api_file" | head -n 1 | sed 's/.*"v\([^"]*\)"/\1/')"
  [ -n "$found" ] || fail "no release found; pass --version X.Y.Z"
  printf '%s' "$found"
}

extract_archive() {
  archive="$1"
  dest="$2"
  mkdir -p "$dest"
  case "$archive" in
    *.tar.xz) need tar; tar -xJf "$archive" -C "$dest" ;;
    *.tar.zst) need tar; tar --zstd -xf "$archive" -C "$dest" ;;
    *.tar.gz|*.tgz) need tar; tar -xzf "$archive" -C "$dest" ;;
    *.zip)
      if command -v ditto >/dev/null 2>&1; then
        # macOS: ditto keeps the app bundle's symlinks, permissions and code signature intact.
        ditto -x -k "$archive" "$dest"
      elif command -v unzip >/dev/null 2>&1; then
        unzip -q "$archive" -d "$dest"
      elif command -v bsdtar >/dev/null 2>&1; then
        bsdtar -xf "$archive" -C "$dest"
      else
        fail "unzip or bsdtar is required to extract $archive"
      fi
      ;;
    *) fail "unsupported archive format: $archive" ;;
  esac
}

find_app_root() {
  root="$1"
  if [ "$OS" = "Darwin" ]; then
    case "$root" in
      *.app) [ -x "$root/Contents/MacOS/bento" ] && { printf '%s' "$root"; return 0; } ;;
    esac
    [ -x "$root/Bento.app/Contents/MacOS/bento" ] && { printf '%s' "$root/Bento.app"; return 0; }
    return 1
  fi
  if [ -x "$root/bento" ]; then
    printf '%s' "$root"
    return 0
  fi
  for candidate in "$root"/*; do
    if [ -d "$candidate" ] && [ -x "$candidate/bento" ]; then
      printf '%s' "$candidate"
      return 0
    fi
  done
  return 1
}

need mktemp
need awk
need sed
need grep

WORK="$(mktemp -d "${TMPDIR:-/tmp}/bento-desktop-install.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT INT TERM

if [ -n "$LOCAL_SOURCE" ]; then
  [ -e "$LOCAL_SOURCE" ] || fail "local path not found: $LOCAL_SOURCE"
  if [ -d "$LOCAL_SOURCE" ]; then
    SRC_DIR="$(find_app_root "$LOCAL_SOURCE")" || fail "no executable 'bento' found in $LOCAL_SOURCE"
    mkdir -p "$WORK/staged"
    cp -a "$SRC_DIR/." "$WORK/staged/"
    STAGED="$WORK/staged"
  else
    say "Extracting $(basename "$LOCAL_SOURCE")..."
    extract_archive "$LOCAL_SOURCE" "$WORK/extract"
    STAGED="$(find_app_root "$WORK/extract")" || fail "unexpected archive layout (bento binary missing)"
  fi
else
  if [ -n "$BASE_URL" ]; then
    BASE_URL="${BASE_URL%/}"
    if [ -z "$VERSION" ]; then
      fetch_from_base "$BASE_URL/VERSION" "$WORK/VERSION" || fail "could not read $BASE_URL/VERSION; pass --version"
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

  fetch_from_base "$BASE_URL/SHA256SUMS" "$WORK/SHA256SUMS" || fail "could not download SHA256SUMS"
  verify_signature "$WORK"
  # Linux: prefer compact .tar.xz if present in the release, otherwise fall back to .zip. macOS: the .zip
  # (the same Bento.app as the .dmg).
  ASSET=""
  for candidate in "Bento-$PLATFORM-$ARCH-$VERSION.tar.xz" "Bento-$PLATFORM-$ARCH-$VERSION.zip"; do
    if awk -v name="$candidate" '$2 == name || $2 == "*" name { found=1; exit } END { exit !found }' "$WORK/SHA256SUMS"; then
      ASSET="$candidate"
      break
    fi
  done
  [ -n "$ASSET" ] || fail "no $PLATFORM-$ARCH desktop archive found for version $VERSION in SHA256SUMS"

  say "Downloading Bento Desktop $VERSION ($PLATFORM-$ARCH)..."
  fetch_from_base "$BASE_URL/$ASSET" "$WORK/$ASSET" || fail "download failed: $BASE_URL/$ASSET"

  EXPECTED="$(awk -v name="$ASSET" '$2 == name || $2 == "*" name { print $1; exit }' "$WORK/SHA256SUMS")"
  ACTUAL="$(sha256_of "$WORK/$ASSET")"
  [ "$EXPECTED" = "$ACTUAL" ] || fail "SHA-256 mismatch for $ASSET; aborting"
  say "SHA-256 OK ($ACTUAL)."

  say "Installing Bento Desktop $VERSION..."
  extract_archive "$WORK/$ASSET" "$WORK/extract"
  STAGED="$(find_app_root "$WORK/extract")" || fail "unexpected archive layout (bento binary missing)"
fi

if [ "$OS" = "Darwin" ]; then
  # Swap Bento.app into INSTALL_DIR (~/Applications by default: Launchpad and Spotlight find it there).
  APP="$INSTALL_DIR/Bento.app"
  mkdir -p "$INSTALL_DIR"
  rm -rf "$APP.new" "$APP.old"
  mv "$STAGED" "$APP.new"
  # curl adds no quarantine; this only matters for --local files that came from a browser.
  xattr -dr com.apple.quarantine "$APP.new" 2>/dev/null || true
  if [ -d "$APP" ]; then mv "$APP" "$APP.old"; fi
  mv "$APP.new" "$APP"
  rm -rf "$APP.old"
  say ""
  say "Bento Desktop installed cleanly!"
  say "  App:      $APP"
  say "  Open it from Launchpad or Spotlight, or run: open \"$APP\""
  say "  Updates:  run this command again (Bento does not update itself on macOS yet)."
  exit 0
fi

# Atomic swap into INSTALL_DIR.
mkdir -p "$(dirname "$INSTALL_DIR")" "$BIN_DIR" "$APPS_DIR" "$ICONS_DIR"
rm -rf "${INSTALL_DIR}.new" "${INSTALL_DIR}.old"
mv "$STAGED" "${INSTALL_DIR}.new"
chmod 0755 "${INSTALL_DIR}.new/bento"
if [ -d "$INSTALL_DIR" ]; then mv "$INSTALL_DIR" "${INSTALL_DIR}.old"; fi
mv "${INSTALL_DIR}.new" "$INSTALL_DIR"
rm -rf "${INSTALL_DIR}.old"

ln -sf "$INSTALL_DIR/bento" "$BIN_DIR/bento-desktop"

# Install icon (prefer tray notification icon or app icon if bundled).
ICON_NAME="bento"
for candidate in \
  "$INSTALL_DIR/resources/tray/notification.png" \
  "$INSTALL_DIR/resources/icons/bento.png"; do
  if [ -f "$candidate" ]; then
    cp "$candidate" "$ICONS_DIR/bento.png"
    cp "$candidate" "$ICONS_DIR/bento-desktop.png"
    break
  fi
done

cat > "$APPS_DIR/bento-desktop.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Bento
GenericName=Private Cloud
GenericName[es]=Nube privada
Comment=End-to-end encrypted private cloud on your own Telegram
Comment[es]=Nube privada cifrada de extremo a extremo en tu Telegram
Exec=$INSTALL_DIR/bento %U
Icon=$ICON_NAME
Terminal=false
Categories=Utility;Network;
StartupWMClass=bento-desktop
MimeType=x-scheme-handler/bento;
EOF

refresh_desktop_db
if command -v xdg-mime >/dev/null 2>&1; then
  xdg-mime default bento-desktop.desktop x-scheme-handler/bento >/dev/null 2>&1 || true
fi

say ""
say "Bento Desktop installed cleanly!"
say "  App:      $INSTALL_DIR/bento"
say "  Command:  $BIN_DIR/bento-desktop"
say "  Launcher: $APPS_DIR/bento-desktop.desktop"
case ":${PATH:-}:" in
  *":$BIN_DIR:"*) ;;
  *) say "  Tip: add $BIN_DIR to your PATH to launch from any terminal." ;;
esac
