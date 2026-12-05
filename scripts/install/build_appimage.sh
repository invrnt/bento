#!/usr/bin/env bash
# Packages an unpacked Electron Forge Linux bundle as a single portable AppImage
# (`Bento-<version>-x86_64.AppImage`). Requires `appimagetool` on PATH.
#
#   scripts/install/build_appimage.sh <Bento-linux-x64-dir> <version> <output-dir>
set -euo pipefail

[ "$#" -ge 3 ] || { echo "usage: build_appimage.sh BUNDLE_DIR VERSION OUTPUT_DIR" >&2; exit 1; }
BUNDLE="$(realpath "$1")"
VERSION="${2#v}"
OUTPUT="$(realpath -m "$3")"
command -v appimagetool >/dev/null 2>&1 || { echo "build_appimage: appimagetool not found on PATH" >&2; exit 1; }
[ -x "$BUNDLE/bento" ] || { echo "build_appimage: $BUNDLE/bento not found" >&2; exit 1; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/bento-appimage.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT INT TERM
APPDIR="$WORK/Bento.AppDir"
mkdir -p "$APPDIR/usr/bin" "$OUTPUT"
cp -a "$BUNDLE/." "$APPDIR/usr/bin/"

cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/bento" "$@"
EOF
chmod 0755 "$APPDIR/AppRun"

cat > "$APPDIR/bento-desktop.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Bento
GenericName=Private Cloud
GenericName[es]=Nube privada
Comment=End-to-end encrypted private cloud on your own Telegram
Comment[es]=Nube privada cifrada de extremo a extremo en tu Telegram
Exec=bento %U
Icon=bento
Terminal=false
Categories=Utility;Network;
StartupWMClass=bento-desktop
MimeType=x-scheme-handler/bento;
EOF

ICON_SRC="$(dirname "$0")/../../apps/desktop/resources/icons/bento.png"
if [ -f "$ICON_SRC" ]; then
  cp "$ICON_SRC" "$APPDIR/bento.png"
elif [ -f "$BUNDLE/resources/tray/notification.png" ]; then
  cp "$BUNDLE/resources/tray/notification.png" "$APPDIR/bento.png"
fi

TARGET="$OUTPUT/Bento-${VERSION}-x86_64.AppImage"
ARCH=x86_64 appimagetool --no-appstream "$APPDIR" "$TARGET"
chmod 0755 "$TARGET"
echo "build_appimage: wrote $TARGET"
