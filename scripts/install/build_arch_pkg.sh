#!/usr/bin/env bash
# Builds a native Arch Linux / Omarchy package (`bento-desktop-<version>-1-x86_64.pkg.tar.zst`)
# from an unpacked Electron Forge Linux bundle directory. The AUR recipe for published releases is
# packaging/arch/PKGBUILD (`packaging/arch/update-pkgbuild.sh` fills its checksum).
#
#   scripts/install/build_arch_pkg.sh <Bento-linux-x64-dir> <version> <output-dir>
set -euo pipefail

[ "$#" -ge 3 ] || { echo "usage: build_arch_pkg.sh BUNDLE_DIR VERSION OUTPUT_DIR" >&2; exit 1; }
BUNDLE="$(realpath "$1")"
VERSION="${2#v}"
OUTPUT="$(realpath -m "$3")"
command -v makepkg >/dev/null 2>&1 || { echo "build_arch_pkg: makepkg is required (Arch Linux)" >&2; exit 1; }
[ -x "$BUNDLE/bento" ] || { echo "build_arch_pkg: $BUNDLE/bento not found" >&2; exit 1; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/bento-archpkg.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT INT TERM
mkdir -p "$OUTPUT"

ln -s "$BUNDLE" "$WORK/Bento-linux-x64"
cat > "$WORK/PKGBUILD" <<EOF
pkgname=bento-desktop
pkgver=${VERSION}
pkgrel=1
pkgdesc="Local-first, end-to-end encrypted private cloud on your own Telegram"
arch=('x86_64')
url="https://bentocloud.app"
license=('AGPL-3.0-only')
depends=('alsa-lib' 'gtk3' 'libxss' 'nss')
optdepends=('ffmpeg: video thumbnails and previews')
options=('!strip' '!debug')

package() {
  install -dm755 "\$pkgdir/opt/bento" "\$pkgdir/usr/bin" "\$pkgdir/usr/share/applications" "\$pkgdir/usr/share/icons/hicolor/512x512/apps"
  cp -a "$WORK/Bento-linux-x64/." "\$pkgdir/opt/bento/"
  chmod 755 "\$pkgdir/opt/bento/bento"
  ln -s /opt/bento/bento "\$pkgdir/usr/bin/bento-desktop"
  if [ -f "\$pkgdir/opt/bento/resources/tray/notification.png" ]; then
    install -Dm644 "\$pkgdir/opt/bento/resources/tray/notification.png" "\$pkgdir/usr/share/icons/hicolor/512x512/apps/bento.png"
  fi
  cat > "\$pkgdir/usr/share/applications/bento-desktop.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Bento
GenericName=Private Cloud
GenericName[es]=Nube privada
Comment=End-to-end encrypted private cloud on your own Telegram
Comment[es]=Nube privada cifrada de extremo a extremo en tu Telegram
Exec=/opt/bento/bento %U
Icon=bento
Terminal=false
Categories=Utility;Network;
StartupWMClass=bento-desktop
MimeType=x-scheme-handler/bento;
DESKTOP
}
EOF

# No --skipinteg: this PKGBUILD packages the local bundle and downloads nothing (no source array), so makepkg's
# integrity check has nothing to verify; any source added later must carry its real checksum.
(cd "$WORK" && PKGDEST="$OUTPUT" makepkg -f --noconfirm --nodeps >/dev/null)
ls -lh "$OUTPUT"/bento-desktop-"${VERSION}"-*.pkg.tar.*
