#!/usr/bin/env bash
# Packages an unpacked Electron Forge Linux x64 bundle as a single portable AppImage
# (`Bento-<version>-x86_64.AppImage`).
#
#   scripts/install/build_appimage.sh <Bento-linux-x64-dir> <version> <output-dir>
#
# Needs `appimagetool` on PATH and BENTO_APPIMAGE_RUNTIME naming the type2 runtime to embed: both pinned and
# checksum-verified by scripts/install-appimagetool.sh, so the build never fetches the moving `continuous` runtime.
# The AppStream metadata and the desktop entry are validated offline here (appstreamcli >= 1.0 and
# desktop-file-validate when installed); appimagetool's own AppStream check is skipped because it runs
# `appstreamcli validate-tree` with network access. SOURCE_DATE_EPOCH, when set, fixes the squashfs timestamps and
# the AppStream release date.
set -euo pipefail

[ "$#" -ge 3 ] || { echo "usage: build_appimage.sh BUNDLE_DIR VERSION OUTPUT_DIR" >&2; exit 1; }
BUNDLE="$(realpath "$1")"
VERSION="${2#v}"
OUTPUT="$(realpath -m "$3")"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ICONS="$HERE/../../apps/desktop/resources/icons"
die() { echo "build_appimage: $*" >&2; exit 1; }

[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "version must be X.Y.Z, got $VERSION"
command -v appimagetool >/dev/null 2>&1 || die "appimagetool not found on PATH (scripts/install-appimagetool.sh)"
RUNTIME="${BENTO_APPIMAGE_RUNTIME:-}"
[[ -n "$RUNTIME" && -f "$RUNTIME" ]] || die "BENTO_APPIMAGE_RUNTIME must name the pinned type2 runtime" \
  "(scripts/install-appimagetool.sh)"
[ -x "$BUNDLE/bento" ] || die "$BUNDLE/bento not found"
[ -x "$BUNDLE/resources/bento-sidecar/bento-sidecar" ] || die "$BUNDLE has no resources/bento-sidecar"
[ -f "$ICONS/bento.png" ] || die "$ICONS/bento.png not found"

RELEASE_DATE="$(date -u -d "@${SOURCE_DATE_EPOCH:-$(date +%s)}" +%Y-%m-%d)"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/bento-appimage.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT INT TERM
APPDIR="$WORK/Bento.AppDir"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications" "$APPDIR/usr/share/metainfo" \
  "$APPDIR/usr/share/icons/hicolor/scalable/apps" "$APPDIR/usr/share/icons/hicolor/1024x1024/apps" "$OUTPUT"
cp -a "$BUNDLE/." "$APPDIR/usr/bin/"
# Inside the read-only, nosuid squashfs the setuid sandbox helper can never work; leaving it out keeps Chromium from
# trying it and failing with "The SUID sandbox helper binary was found, but is not configured correctly".
rm -f "$APPDIR/usr/bin/chrome-sandbox"

# Electron's renderer sandbox on Linux needs either the setuid `chrome-sandbox` helper (impossible here, see above) or
# unprivileged user namespaces. Most distributions allow those, and then Bento keeps the full Chromium sandbox. Ubuntu
# 23.10+ restricts them through AppArmor (kernel.apparmor_restrict_unprivileged_userns=1) for programs without an
# AppArmor profile, which an AppImage at an arbitrary path cannot ship, and some hardened kernels turn them off
# (kernel.unprivileged_userns_clone=0, user.max_user_namespaces=0). Chromium then aborts at start-up. Mainstream
# Electron AppImages either fail there or are documented to need `--no-sandbox` (the AppImage project's own
# troubleshooting guide and its electron-builder-sandbox-fix helper do exactly that). AppRun therefore probes the way
# Chromium will (the sysctls above, then creating a user namespace that maps root) and adds `--no-sandbox` only when
# that fails, with a notice on stderr. The AppArmor sysctl is checked first because a distribution profile for
# `unshare` itself could let the probe pass while Bento, which has no profile, would still be refused.
# Context isolation, the CSP and the locked-down IPC stay in force either way; users who want the full sandbox there
# can install the .deb (whose chrome-sandbox is setuid) or allow user namespaces for Bento.
cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
userns_available() {
  [ "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns 2>/dev/null)" != 1 ] &&
    [ "$(cat /proc/sys/kernel/unprivileged_userns_clone 2>/dev/null)" != 0 ] &&
    [ "$(cat /proc/sys/user/max_user_namespaces 2>/dev/null)" != 0 ] &&
    { ! command -v unshare >/dev/null 2>&1 || unshare --user --map-root-user true >/dev/null 2>&1; }
}
for argument in "$@"; do
  [ "$argument" = --no-sandbox ] && exec "$HERE/usr/bin/bento" "$@"
done
if userns_available; then
  exec "$HERE/usr/bin/bento" "$@"
fi
echo "Bento: unprivileged user namespaces are unavailable (AppArmor or kernel policy); starting without the" \
  "Chromium sandbox. The .deb package keeps it." >&2
exec "$HERE/usr/bin/bento" --no-sandbox "$@"
EOF
chmod 0755 "$APPDIR/AppRun"

# Same identity as the .deb: the window class Electron sets (desktopName in package.json) and the bento:// scheme.
cat > "$APPDIR/usr/share/applications/bento-desktop.desktop" <<EOF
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
Categories=Utility;
StartupWMClass=bento-desktop
MimeType=x-scheme-handler/bento;
X-AppImage-Version=$VERSION
EOF
cp "$APPDIR/usr/share/applications/bento-desktop.desktop" "$APPDIR/bento-desktop.desktop"

cp "$ICONS/bento.png" "$APPDIR/usr/share/icons/hicolor/1024x1024/apps/bento.png"
[ ! -f "$ICONS/bento-icon.svg" ] || cp "$ICONS/bento-icon.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/bento.svg"
cp "$ICONS/bento.png" "$APPDIR/bento.png"
ln -s bento.png "$APPDIR/.DirIcon"

cat > "$APPDIR/usr/share/metainfo/bento-desktop.appdata.xml" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<component type="desktop-application">
  <id>app.bento.desktop</id>
  <metadata_license>CC0-1.0</metadata_license>
  <project_license>AGPL-3.0-only</project_license>
  <name>Bento</name>
  <summary>End-to-end encrypted private cloud on your own Telegram</summary>
  <summary xml:lang="es">Nube privada cifrada de extremo a extremo en tu Telegram</summary>
  <description>
    <p>
      Bento keeps your photos, videos and documents in your own Telegram account, encrypted on your devices before
      they leave them, with search, previews and sync across desktop and Android.
    </p>
    <p xml:lang="es">
      Bento guarda tus fotos, vídeos y documentos en tu propia cuenta de Telegram, cifrados en tus dispositivos antes
      de salir de ellos, con búsqueda, vistas previas y sincronización entre escritorio y Android.
    </p>
  </description>
  <launchable type="desktop-id">bento-desktop.desktop</launchable>
  <url type="homepage">https://bentocloud.app</url>
  <url type="vcs-browser">https://github.com/invrnt/bento</url>
  <developer id="io.github.invrnt">
    <name>Bento contributors</name>
  </developer>
  <content_rating type="oars-1.1"/>
  <provides>
    <binary>bento</binary>
  </provides>
  <releases>
    <release version="$VERSION" date="$RELEASE_DATE"/>
  </releases>
</component>
EOF

if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "$APPDIR/usr/share/applications/bento-desktop.desktop"
fi
# AppStream 1.0 is the first release that knows <developer id>; older validators (Ubuntu 22.04 ships 0.15) are skipped.
if command -v appstreamcli >/dev/null 2>&1 &&
  appstreamcli --version | grep -Eq 'version: ([1-9][0-9]*)\.'; then
  appstreamcli validate --no-net --pedantic "$APPDIR/usr/share/metainfo/bento-desktop.appdata.xml"
else
  echo "build_appimage: AppStream metadata not validated (needs appstreamcli >= 1.0)" >&2
fi

# appimagetool makes every file root-owned (mksquashfs -root-owned) and Forge's bundle directory is mode 0700, so
# without this the mounted AppImage would be unreadable for the user who runs it.
chmod -R u+rwX,go+rX,go-w "$APPDIR"

TARGET="$OUTPUT/Bento-${VERSION}-x86_64.AppImage"
rm -f "$TARGET"
ARCH=x86_64 VERSION="$VERSION" appimagetool --no-appstream --runtime-file "$RUNTIME" "$APPDIR" "$TARGET"
chmod 0755 "$TARGET"
echo "build_appimage: wrote $TARGET"
