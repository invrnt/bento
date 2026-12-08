#!/usr/bin/env bash
# Points packaging/arch/PKGBUILD (the AUR `bento-desktop-bin` recipe) at a published release: sets pkgver,
# resets pkgrel and writes the real SHA-256 of `Bento-linux-x64-<version>.tar.xz` into sha256sums.
#
#   packaging/arch/update-pkgbuild.sh <version> [release-dir]
#
# The checksum comes from the release's SHA256SUMS, trusted only after SHA256SUMS.sig verifies against
# scripts/release/allowed_signers. With release-dir (a folder holding SHA256SUMS and SHA256SUMS.sig, such as
# dist/release/X.Y.Z/vX.Y.Z) nothing is downloaded; without it both files come from the GitHub release.
#
# Environment:
#   BENTO_ALLOWED_SIGNERS  allowed_signers file to use instead of scripts/release/allowed_signers (tests)
#   PKGBUILD               PKGBUILD to rewrite (default: packaging/arch/PKGBUILD next to this script)
set -euo pipefail

fail() { printf 'update-pkgbuild: %s\n' "$*" >&2; exit 1; }

[ "$#" -ge 1 ] || fail "usage: update-pkgbuild.sh VERSION [RELEASE_DIR]"
VERSION="${1#v}"
case "$VERSION" in
  ''|*[!0-9A-Za-z.+]*) fail "invalid version '$1'" ;;
esac
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
TARGET="${PKGBUILD:-$HERE/PKGBUILD}"
SIGNERS="${BENTO_ALLOWED_SIGNERS:-$ROOT/scripts/release/allowed_signers}"
[ -f "$TARGET" ] || fail "PKGBUILD not found: $TARGET"
[ -f "$SIGNERS" ] || fail "allowed_signers not found: $SIGNERS"
command -v ssh-keygen >/dev/null 2>&1 || fail "ssh-keygen (OpenSSH 8.1+) is required to verify SHA256SUMS.sig"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/bento-pkgbuild.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT INT TERM

if [ "$#" -ge 2 ]; then
  for name in SHA256SUMS SHA256SUMS.sig; do
    [ -f "$2/$name" ] || fail "$2/$name not found"
    cp "$2/$name" "$WORK/$name"
  done
else
  base="https://github.com/invrnt/bento/releases/download/v$VERSION"
  for name in SHA256SUMS SHA256SUMS.sig; do
    curl --proto '=https' --tlsv1.2 -fsSL --retry 3 -o "$WORK/$name" "$base/$name" || fail "download failed: $base/$name"
  done
fi

ssh-keygen -Y verify -f "$SIGNERS" -I bento-release -n bento-release -s "$WORK/SHA256SUMS.sig" \
  < "$WORK/SHA256SUMS" >/dev/null || fail "SHA256SUMS.sig does not verify against $SIGNERS"

ASSET="Bento-linux-x64-$VERSION.tar.xz"
SUM="$(awk -v name="$ASSET" '$2 == name || $2 == "*" name { print $1; exit }' "$WORK/SHA256SUMS")"
[[ "$SUM" =~ ^[0-9a-f]{64}$ ]] || fail "$ASSET is not listed in SHA256SUMS"

sed -e "s/^pkgver=.*/pkgver=$VERSION/" -e "s/^pkgrel=.*/pkgrel=1/" -e "s/^sha256sums=.*/sha256sums=('$SUM')/" \
  "$TARGET" > "$WORK/PKGBUILD"
grep -qx "sha256sums=('$SUM')" "$WORK/PKGBUILD" || fail "no sha256sums= line in $TARGET"
cat "$WORK/PKGBUILD" > "$TARGET"
printf 'PKGBUILD: pkgver=%s, sha256 %s (%s)\n' "$VERSION" "$SUM" "$ASSET"
