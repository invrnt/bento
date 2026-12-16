#!/usr/bin/env bash
# Builds and signs Bento's own F-Droid repository index for one published Android release, and attaches it to that
# release so the site deploy can serve it at https://bentocloud.app/fdroid/repo. Run it on the release machine after
# the release `android-vX.Y.Z` is published (publish-remote): the repository signing key never leaves that machine.
# Docs: docs/dev/android-release.md § Own F-Droid repository.
#
#   scripts/fdroid-repo.sh                       newest published android-v* release
#   scripts/fdroid-repo.sh --version 1.2.3       a given release
#   scripts/fdroid-repo.sh --no-upload           build and sign only (output in build/fdroid-repo/)
#   scripts/fdroid-repo.sh --init-key            create the repository keystore once, then exit
#
# Needs: fdroidserver ≥ 2.3 (`fdroid` on PATH; pipx install fdroidserver), the Android SDK build-tools (apksigner;
# ANDROID_HOME or ANDROID_SDK_ROOT), keytool, gh (signed in, for the upload and the deploy trigger), curl, sha256sum.
#
# Environment (e.g. in the same release.env as the APK keystore; mode 600, outside the repository):
#   BENTO_FDROID_KEYSTORE           PKCS12 keystore of the F-Droid repository (NOT the APK signing keystore)
#   BENTO_FDROID_KEYSTORE_PASSWORD  its password (also used as the key password)
#   BENTO_FDROID_KEY_ALIAS          key alias (default: bento-fdroid)
set -euo pipefail
umask 077

ANDROID_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_ROOT="$(cd "$ANDROID_DIR/../.." && pwd)"
REPOSITORY="invrnt/bento"
REPO_URL="https://bentocloud.app/fdroid/repo"
APP_ID="dev.bento.app"
ASSET_NAME="bento-fdroid-repo.tar.gz"
WORK="$ANDROID_DIR/build/fdroid-repo"
VERSION=""
UPLOAD=1
INIT_KEY=0

die() { echo "fdroid-repo: $*" >&2; exit 1; }
step() { printf '\n==> %s\n' "$*"; }

while [ $# -gt 0 ]; do
  case "$1" in
    --version) VERSION="${2:?--version needs X.Y.Z}"; shift 2 ;;
    --no-upload) UPLOAD=0; shift ;;
    --init-key) INIT_KEY=1; shift ;;
    -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
    *) die "unknown option: $1" ;;
  esac
done

KEYSTORE="${BENTO_FDROID_KEYSTORE:-}"
ALIAS="${BENTO_FDROID_KEY_ALIAS:-bento-fdroid}"
[ -n "$KEYSTORE" ] || die "BENTO_FDROID_KEYSTORE is not set"
[ -n "${BENTO_FDROID_KEYSTORE_PASSWORD:-}" ] || die "BENTO_FDROID_KEYSTORE_PASSWORD is not set"

if [ "$INIT_KEY" = 1 ]; then
  [ -e "$KEYSTORE" ] && die "$KEYSTORE already exists; refusing to overwrite the repository key"
  mkdir -p "$(dirname "$KEYSTORE")"
  # The password travels through the environment, never on the command line.
  keytool -genkeypair -keystore "$KEYSTORE" -storetype PKCS12 -alias "$ALIAS" -keyalg RSA -keysize 4096 \
    -validity 10000 -dname "CN=Bento F-Droid repository" \
    -storepass:env BENTO_FDROID_KEYSTORE_PASSWORD -keypass:env BENTO_FDROID_KEYSTORE_PASSWORD
  chmod 600 "$KEYSTORE"
  echo "Created $KEYSTORE. Back it up with the APK keystore: losing it means users must re-add the repository."
  exit 0
fi

[ -f "$KEYSTORE" ] || die "keystore not found: $KEYSTORE (create it once with --init-key)"
command -v fdroid >/dev/null || die "fdroid not found (pipx install fdroidserver)"
command -v gh >/dev/null || die "gh not found"
SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
[ -n "$SDK" ] && [ -d "$SDK/build-tools" ] || die "set ANDROID_HOME to an Android SDK with build-tools"

step "Release"
if [ -z "$VERSION" ]; then
  VERSION="$(gh api "repos/$REPOSITORY/releases?per_page=100" \
    --jq '[.[] | select(.draft == false and (.tag_name | startswith("android-v")))][0].tag_name' | sed 's/^android-v//')"
  [ -n "$VERSION" ] || die "no published android-v* release found"
fi
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "bad version: $VERSION"
TAG="android-v$VERSION"
APK="bento-android-$VERSION-arm64-v8a.apk"
SUMS="SHA256SUMS-android-$VERSION.txt"
gh api "repos/$REPOSITORY/releases/tags/$TAG" --jq '.draft' | grep -qx false || die "$TAG is not a published release"
echo "$TAG"

rm -rf "$WORK"
mkdir -p "$WORK/repo" "$WORK/metadata"

step "Download and verify $APK"
# Only the arm64-v8a APK: the universal one (arm64 + x86_64) is over Cloudflare Pages' 25 MiB file limit, and Bento
# needs a 64-bit ARM phone (Android 10+) anyway.
base="https://github.com/$REPOSITORY/releases/download/$TAG"
curl -fsSL --retry 3 -o "$WORK/repo/$APK" "$base/$APK"
curl -fsSL --retry 3 -o "$WORK/$SUMS" "$base/$SUMS"
expected="$(awk -v f="$APK" '$2 == f || $2 == "*"f {print $1}' "$WORK/$SUMS")"
[ -n "$expected" ] || die "$APK is not listed in $SUMS"
actual="$(sha256sum "$WORK/repo/$APK" | cut -d' ' -f1)"
[ "$expected" = "$actual" ] || die "SHA-256 mismatch for $APK"
echo "SHA-256 $actual"

step "Metadata"
cp "$REPO_ROOT/packaging/fdroid/$APP_ID.yml" "$WORK/metadata/$APP_ID.yml"
cp -R "$REPO_ROOT/fastlane/metadata/android" "$WORK/metadata/$APP_ID"
cp "$REPO_ROOT/fastlane/metadata/android/en-US/images/icon.png" "$WORK/icon.png"   # repo_icon, relative to $WORK
# The passwords stay in the environment: fdroidserver resolves `{env: NAME}` itself.
cat > "$WORK/config.yml" <<EOF
sdk_path: $SDK
repo_url: $REPO_URL
repo_name: Bento
repo_icon: icon.png
repo_description: >-
  Official F-Droid repository for Bento, the private cloud for your photos and files that lives in your own Telegram.
  The APKs are the same signed ones published at https://github.com/$REPOSITORY/releases.
archive_older: 0
repo_keyalias: $ALIAS
keystore: $KEYSTORE
keystorepass: {env: BENTO_FDROID_KEYSTORE_PASSWORD}
keypass: {env: BENTO_FDROID_KEYSTORE_PASSWORD}
EOF

step "fdroid update"
(cd "$WORK" && fdroid update --pretty)
fingerprint="$(keytool -list -keystore "$KEYSTORE" -storepass:env BENTO_FDROID_KEYSTORE_PASSWORD -alias "$ALIAS" \
  -v | awk '/SHA256:/ {print $2; exit}' | tr -d ':')"

step "Package"
# Everything but the APK: the site deploy downloads that from the release and checks it against index-v2.json.
rm -rf "$WORK/repo/status" "$WORK/repo/diff"
tar -C "$WORK" --exclude="repo/$APK" -czf "$WORK/$ASSET_NAME" repo
ls -l "$WORK/$ASSET_NAME"

if [ "$UPLOAD" = 1 ]; then
  step "Upload to $TAG and redeploy the site"
  gh release upload "$TAG" "$WORK/$ASSET_NAME" --clobber -R "$REPOSITORY"
  gh workflow run site-deploy.yml -R "$REPOSITORY" --ref main
fi

cat <<EOF

F-Droid repository for $TAG is ready.
  URL:         $REPO_URL
  Fingerprint: $fingerprint
  Add link:    $REPO_URL?fingerprint=$fingerprint
EOF
