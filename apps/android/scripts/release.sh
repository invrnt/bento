#!/usr/bin/env bash
# Local or CI Android release: builds release APKs (arm64-v8a + universal) with JDK 17, verifies them with
# apksigner/aapt2, checks that debug-only code is absent, computes SHA-256, writes and signs the Ed25519 update
# manifest entries with the desktop's format and key, and prints the `gh release create` command for the owner.
# It never pushes, tags or publishes anything. Docs: docs/dev/android-release.md.
#
#   scripts/release.sh --version 1.2.3            real release (keystore + update key from the environment)
#   scripts/release.sh --unsigned --version 1.2.3 unsigned zipaligned APKs + R8 mappings (for CI; no signing keys)
#   scripts/release.sh --sign-only --version 1.2.3 --out <dir>
#                                                 sign existing unsigned APKs in --out, verify, and write manifests
#   scripts/release.sh --dry-run [--version X.Y.Z] throwaway keystore + update key in build/release-dry-run (default: VERSION)
#   options: --abi all|arm64|universal (default all)   --out <dir>   --feed-port 8799 (dry run)
#            --skip-build (re-verify and re-sign the already-signed APKs in --out)
#
# Real release environment (or the equivalent Gradle properties in ~/.gradle/gradle.properties for the keystore):
#   BENTO_ANDROID_KEYSTORE, BENTO_ANDROID_KEYSTORE_PASSWORD, BENTO_ANDROID_KEY_ALIAS, BENTO_ANDROID_KEY_PASSWORD
#   BENTO_UPDATE_SIGNING_KEY_FILE (PKCS#8 PEM path) or BENTO_UPDATE_SIGNING_KEY (PEM text), BENTO_UPDATE_PUBLIC_KEY
#   BENTO_ANDROID_CERT_SHA256 (optional pin: the expected APK signing certificate SHA-256)
#   BENTO_SITE_HOST (production site host, required when building), BENTO_SITE_URL (default https://$BENTO_SITE_HOST)
set -euo pipefail
umask 077

ANDROID_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_ROOT="$(cd "$ANDROID_DIR/../.." && pwd)"
REPOSITORY="invrnt/bento"
VERSION=""
VERSION_EXPLICIT=0
ABI="all"
DRY_RUN=0
UNSIGNED=0
SIGN_ONLY=0
SKIP_BUILD=0
OUT=""
FEED_PORT=8799

die() { echo "release: $*" >&2; exit 1; }
step() { printf '\n==> %s\n' "$*"; }

while [ $# -gt 0 ]; do
  case "$1" in
    --version) VERSION="${2:-}"; VERSION_EXPLICIT=1; shift 2 ;;
    --abi) ABI="${2:-}"; shift 2 ;;
    --out) OUT="$(realpath -m "${2:-}")"; shift 2 ;;
    --feed-port) FEED_PORT="${2:-}"; shift 2 ;;
    --dry-run) DRY_RUN=1; shift ;;
    --unsigned) UNSIGNED=1; shift ;;
    --sign-only) SIGN_ONLY=1; shift ;;
    --skip-build) SKIP_BUILD=1; shift ;;
    -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done
[ "$UNSIGNED" = 1 ] && [ "$DRY_RUN" = 1 ] && die "--unsigned and --dry-run are mutually exclusive"
[ "$UNSIGNED" = 1 ] && [ "$SIGN_ONLY" = 1 ] && die "--unsigned and --sign-only are mutually exclusive"
[ "$UNSIGNED" = 1 ] && [ "$SKIP_BUILD" = 1 ] && die "--unsigned and --skip-build are mutually exclusive"
[ "$SIGN_ONLY" = 1 ] && [ "$SKIP_BUILD" = 1 ] && die "--sign-only and --skip-build are mutually exclusive"
case "$ABI" in all) LABELS=(arm64 universal) ;; arm64|universal) LABELS=("$ABI") ;; *) die "--abi must be all, arm64 or universal" ;; esac

# --- Toolchain -------------------------------------------------------------------------------------------------------
if ! grep -q 'version "17' <<<"$("${JAVA_HOME:-}/bin/java" -version 2>&1 || true)"; then
  JAVA_HOME="$HOME/.local/share/mise/installs/java/temurin-17"
fi
export JAVA_HOME
grep -q 'version "17' <<<"$("$JAVA_HOME/bin/java" -version 2>&1)" || die "JAVA_HOME must point to JDK 17 (got $JAVA_HOME)"
export PATH="$JAVA_HOME/bin:$PATH"
SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
if [ -z "$SDK" ] && [ -f "$ANDROID_DIR/local.properties" ]; then SDK="$(sed -n 's/^sdk\.dir=//p' "$ANDROID_DIR/local.properties")"; fi
SDK="${SDK:-$HOME/Android/Sdk}"
BUILD_TOOLS="$(find "$SDK/build-tools" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | sort -V | tail -1)"
[ -n "$BUILD_TOOLS" ] || die "no Android build-tools under $SDK"
APKSIGNER="$BUILD_TOOLS/apksigner"
AAPT2="$BUILD_TOOLS/aapt2"
ZIPALIGN="$BUILD_TOOLS/zipalign"
BUILD_PYTHON=""
if [ "$SKIP_BUILD" = 0 ] && [ "$SIGN_ONLY" = 0 ]; then
  BUILD_PYTHON="${BENTO_BUILD_PYTHON:-$HOME/.local/share/uv/python/cpython-3.13-linux-x86_64-gnu/bin/python3.13}"
  [ -x "$BUILD_PYTHON" ] || BUILD_PYTHON="$(command -v python3.13 || true)"
  [ -n "$BUILD_PYTHON" ] || die "Python 3.13 not found (set BENTO_BUILD_PYTHON)"
fi
if [ "$UNSIGNED" = 0 ]; then
  command -v node >/dev/null || die "node is required (manifest signing reuses apps/desktop's format code)"
fi
MANIFEST_TOOL="$ANDROID_DIR/scripts/update_manifest.mjs"
node_quiet() { node --no-warnings "$@"; }

COMMIT="$(git -C "$REPO_ROOT" rev-parse HEAD)"
if [ -z "$VERSION" ]; then
  TAG="$(git -C "$REPO_ROOT" describe --tags --exact-match --match 'android-v*' HEAD 2>/dev/null || true)"
  VERSION="${TAG#android-v}"
  if [ -z "$VERSION" ] && [ "$UNSIGNED" = 1 ]; then
    TAG="$(git -C "$REPO_ROOT" describe --tags --exact-match --match 'v*' HEAD 2>/dev/null || true)"
    VERSION="${TAG#v}"
  fi
fi
if [ -z "$VERSION" ] && [ "$DRY_RUN" = 1 ]; then VERSION="$(tr -d '[:space:]' < "$REPO_ROOT/VERSION")"; fi
[[ "$VERSION" =~ ^(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})$ ]] || die "version must be X.Y.Z (pass --version or tag android-vX.Y.Z), got '$VERSION'"
VERSION_CODE=$(( BASH_REMATCH[1] * 1000000 + BASH_REMATCH[2] * 1000 + BASH_REMATCH[3] ))
TAG="android-v$VERSION"

# --- Site host (SEC-10: App Links and share links must name the production site) -----------------------------------
if [ "$DRY_RUN" = 1 ]; then BENTO_SITE_HOST="${BENTO_SITE_HOST:-bento-dry-run.test}"; fi
if [ "$SIGN_ONLY" = 0 ] && [ "$SKIP_BUILD" = 0 ]; then
  [ -n "${BENTO_SITE_HOST:-}" ] || die "set BENTO_SITE_HOST to the production site host (for example bentocloud.app)"
  BENTO_SITE_URL="${BENTO_SITE_URL:-https://$BENTO_SITE_HOST}"
fi

# --- Keys ------------------------------------------------------------------------------------------------------------
gradle_prop() {
  local key="$1" props="${GRADLE_USER_HOME:-$HOME/.gradle}/gradle.properties"
  [ -f "$props" ] || return 0
  sed -n "s/^${key}=//p" "$props" | tail -1
}

FEED_URL=""
BASE_URL=""
if [ "$DRY_RUN" = 1 ]; then
  OUT="${OUT:-$ANDROID_DIR/build/release-dry-run}"
  KEYS="$OUT/keys"
  mkdir -p "$KEYS"
  chmod 700 "$KEYS"
  if [ ! -f "$KEYS/dry-run.p12" ]; then
    step "Generating a throwaway keystore (dry run only) in $KEYS"
    {
      echo "export BENTO_ANDROID_KEYSTORE_PASSWORD='$(head -c 24 /dev/urandom | base64 | tr -d '/+=')'"
      echo "export BENTO_ANDROID_KEY_PASSWORD=\"\$BENTO_ANDROID_KEYSTORE_PASSWORD\""
    } > "$KEYS/passwords.env"
    # shellcheck source=/dev/null
    . "$KEYS/passwords.env"
    keytool -genkeypair -keystore "$KEYS/dry-run.p12" -storetype PKCS12 -alias bento-dry-run -keyalg RSA -keysize 4096 \
      -validity 10000 -dname "CN=Bento release dry run" -storepass:env BENTO_ANDROID_KEYSTORE_PASSWORD \
      -keypass:env BENTO_ANDROID_KEY_PASSWORD >/dev/null 2>&1
  fi
  # shellcheck source=/dev/null
  . "$KEYS/passwords.env"
  export BENTO_ANDROID_KEYSTORE="$KEYS/dry-run.p12" BENTO_ANDROID_KEY_ALIAS="bento-dry-run"
  if [ ! -f "$KEYS/update-signing-key.pem" ]; then
    step "Generating a throwaway Ed25519 update-manifest key (dry run only)"
    node_quiet "$REPO_ROOT/apps/desktop/scripts/sign-update-manifest.mjs" --generate-key "$KEYS/update-signing-key.pem" \
      | sed -n 's/^BENTO_UPDATE_PUBLIC_KEY=//p' > "$KEYS/update-public-key.txt"
  fi
  export BENTO_UPDATE_SIGNING_KEY_FILE="$KEYS/update-signing-key.pem"
  BENTO_UPDATE_PUBLIC_KEY="$(cat "$KEYS/update-public-key.txt")"
  export BENTO_UPDATE_PUBLIC_KEY
  unset BENTO_UPDATE_SIGNING_KEY BENTO_ANDROID_CERT_SHA256
  FEED_ORIGIN="http://127.0.0.1:$FEED_PORT"
  FEED_URL="$FEED_ORIGIN/repos/$REPOSITORY/releases"
  BASE_URL="$FEED_ORIGIN/download/$TAG"
elif [ "$UNSIGNED" = 1 ]; then
  OUT="${OUT:-$ANDROID_DIR/build/release/$TAG-unsigned}"
  unset BENTO_ANDROID_KEYSTORE BENTO_ANDROID_KEYSTORE_PASSWORD BENTO_ANDROID_KEY_ALIAS BENTO_ANDROID_KEY_PASSWORD
  unset BENTO_UPDATE_SIGNING_KEY BENTO_UPDATE_SIGNING_KEY_FILE BENTO_ANDROID_CERT_SHA256
  [ -n "${BENTO_UPDATE_PUBLIC_KEY:-}" ] || die "BENTO_UPDATE_PUBLIC_KEY is required (it is embedded in the app)"
  for name in BENTO_TELEGRAM_API_ID BENTO_TELEGRAM_API_HASH BENTO_RELAY_URL; do
    [ -n "${!name:-}" ] || die "$name is required (production builds embed it)"
  done
  [ -z "$(git -C "$REPO_ROOT" status --porcelain)" ] || die "working tree is not clean"
  android_tag_commit="$(git -C "$REPO_ROOT" rev-parse -q --verify "refs/tags/$TAG^{commit}" || true)"
  product_tag_commit="$(git -C "$REPO_ROOT" rev-parse -q --verify "refs/tags/v$VERSION^{commit}" || true)"
  [ -z "$android_tag_commit" ] || [ "$android_tag_commit" = "$COMMIT" ] || die "tag $TAG exists but does not point at HEAD"
  [ -z "$product_tag_commit" ] || [ "$product_tag_commit" = "$COMMIT" ] || die "tag v$VERSION exists but does not point at HEAD"
  if [ "$android_tag_commit" != "$COMMIT" ] && [ "$product_tag_commit" != "$COMMIT" ]; then
    [ "$VERSION_EXPLICIT" = 1 ] || die "tag $TAG or v$VERSION must exist and point at HEAD"
  fi
else
  OUT="${OUT:-$ANDROID_DIR/build/release/$TAG}"
  GRADLE_PROPS="${GRADLE_USER_HOME:-$HOME/.gradle}/gradle.properties"
  if [ -z "${BENTO_ANDROID_KEYSTORE:-}" ] && ! grep -q '^bentoReleaseStoreFile=' "$GRADLE_PROPS" 2>/dev/null; then
    die "no release keystore: set BENTO_ANDROID_KEYSTORE (+ _PASSWORD, _KEY_ALIAS, _KEY_PASSWORD) or bentoRelease* in $GRADLE_PROPS"
  fi
  [ -n "${BENTO_UPDATE_PUBLIC_KEY:-}" ] || die "BENTO_UPDATE_PUBLIC_KEY is required (it is embedded in the app and must match the signing key)"
  if [ "$SIGN_ONLY" = 0 ] && [ "$SKIP_BUILD" = 0 ]; then
    # Without these the APK cannot sign in to Telegram (a stored session is ignored and the app opens on Welcome).
    for name in BENTO_TELEGRAM_API_ID BENTO_TELEGRAM_API_HASH BENTO_RELAY_URL; do
      [ -n "${!name:-}" ] || die "$name is required (production builds embed it)"
    done
  fi
  [ -n "${BENTO_UPDATE_SIGNING_KEY_FILE:-}${BENTO_UPDATE_SIGNING_KEY:-}" ] || die "set BENTO_UPDATE_SIGNING_KEY_FILE (or BENTO_UPDATE_SIGNING_KEY)"
  [ -z "$(git -C "$REPO_ROOT" status --porcelain)" ] || die "working tree is not clean"
  [ "$(git -C "$REPO_ROOT" rev-parse -q --verify "refs/tags/$TAG^{commit}" || true)" = "$COMMIT" ] || die "tag $TAG must exist and point at HEAD"
fi
mkdir -p "$OUT/mapping" "$OUT/verify"
[ "$SKIP_BUILD" = 1 ] || [ "$SIGN_ONLY" = 1 ] || rm -f "$OUT"/bento-android-*.apk
rm -f "$OUT"/bento-update-android-*.json* "$OUT"/SHA256SUMS-android-*.txt
[ "$UNSIGNED" = 1 ] && rm -f "$OUT/SHA256SUMS-unsigned"

# --- Build / Sign ----------------------------------------------------------------------------------------------------
abis_for() { case "$1" in arm64) echo "arm64-v8a" ;; universal) echo "arm64-v8a,x86_64" ;; esac; }
abi_suffix() { case "$1" in arm64) echo "arm64-v8a" ;; universal) echo "universal" ;; esac; }

sign_apk() {
  local label="$1" name apk aligned_tmp signed_tmp ks_file ks_pass ks_alias key_pass
  name="bento-android-$VERSION-$(abi_suffix "$label").apk"
  apk="$OUT/$name"
  [ -f "$apk" ] && [ -f "$OUT/mapping/${name%.apk}-mapping.txt" ] || die "--sign-only: $apk or its mapping is missing"
  ks_file="${BENTO_ANDROID_KEYSTORE:-$(gradle_prop bentoReleaseStoreFile)}"
  ks_pass="${BENTO_ANDROID_KEYSTORE_PASSWORD:-$(gradle_prop bentoReleaseStorePassword)}"
  ks_alias="${BENTO_ANDROID_KEY_ALIAS:-$(gradle_prop bentoReleaseKeyAlias)}"
  key_pass="${BENTO_ANDROID_KEY_PASSWORD:-$(gradle_prop bentoReleaseKeyPassword)}"
  [ -n "$ks_file" ] && [ -f "$ks_file" ] || die "keystore file not found: $ks_file"
  [ -n "$ks_pass" ] && [ -n "$ks_alias" ] && [ -n "$key_pass" ] || die "keystore password, alias, and key password are required for --sign-only"
  if ! "$ZIPALIGN" -c -p 4 "$apk" >/dev/null 2>&1; then
    step "Zipaligning $name"
    aligned_tmp="$OUT/.${name}.aligned.apk"
    "$ZIPALIGN" -f -p 4 "$apk" "$aligned_tmp"
    mv "$aligned_tmp" "$apk"
  fi
  step "Signing $name"
  signed_tmp="$OUT/.${name}.signed.apk"
  rm -f "$signed_tmp"
  BENTO_KS_PASS="$ks_pass" BENTO_KEY_PASS="$key_pass" "$APKSIGNER" sign \
    --ks "$ks_file" \
    --ks-pass env:BENTO_KS_PASS \
    --ks-key-alias "$ks_alias" \
    --key-pass env:BENTO_KEY_PASS \
    --v1-signing-enabled false \
    --v2-signing-enabled true \
    --v3-signing-enabled true \
    --out "$signed_tmp" \
    "$apk"
  mv "$signed_tmp" "$apk"
  chmod 644 "$apk"
}

build() {
  local label="$1" name
  name="bento-android-$VERSION-$(abi_suffix "$label").apk"
  if [ "$SIGN_ONLY" = 1 ]; then
    sign_apk "$label"
    return
  fi
  if [ "$SKIP_BUILD" = 1 ]; then
    [ -f "$OUT/$name" ] && [ -f "$OUT/mapping/${name%.apk}-mapping.txt" ] || die "--skip-build: $OUT/$name or its mapping is missing"
    return
  fi
  step "Building $name (ABIs $(abis_for "$label"), versionCode $VERSION_CODE)"
  local args=(":app:assembleRelease" "-PbentoAbis=$(abis_for "$label")" "-PbentoVersion=$VERSION"
    "-PbentoBuildPython=$BUILD_PYTHON" "-PbentoUpdatePublicKey=$BENTO_UPDATE_PUBLIC_KEY"
    "-PbentoSiteHost=$BENTO_SITE_HOST" "-PbentoSiteUrl=$BENTO_SITE_URL")
  [ -n "$FEED_URL" ] && args+=("-PbentoUpdateFeedUrl=$FEED_URL")
  [ "$UNSIGNED" = 1 ] && args+=("-PbentoReleaseStoreFile=")
  # Through the environment, not -P, so the API hash never shows up in the process list.
  (cd "$ANDROID_DIR" && ORG_GRADLE_PROJECT_bentoTelegramApiId="${BENTO_TELEGRAM_API_ID:-}" \
    ORG_GRADLE_PROJECT_bentoTelegramApiHash="${BENTO_TELEGRAM_API_HASH:-}" ORG_GRADLE_PROJECT_bentoRelayUrl="${BENTO_RELAY_URL:-}" \
    ./gradlew --quiet "${args[@]}")
  local built_apk=""
  if [ "$UNSIGNED" = 1 ]; then
    if [ -f "$ANDROID_DIR/app/build/outputs/apk/release/app-release-unsigned.apk" ]; then
      built_apk="$ANDROID_DIR/app/build/outputs/apk/release/app-release-unsigned.apk"
    elif [ -f "$ANDROID_DIR/app/build/outputs/apk/release/app-release.apk" ]; then
      built_apk="$ANDROID_DIR/app/build/outputs/apk/release/app-release.apk"
    else
      die "Gradle did not produce app-release-unsigned.apk or app-release.apk"
    fi
    if "$ZIPALIGN" -c -p 4 "$built_apk" >/dev/null 2>&1; then
      cp "$built_apk" "$OUT/$name"
    else
      "$ZIPALIGN" -f -p 4 "$built_apk" "$OUT/$name"
    fi
  else
    cp "$ANDROID_DIR/app/build/outputs/apk/release/app-release.apk" "$OUT/$name"
  fi
  chmod 644 "$OUT/$name"
  cp "$ANDROID_DIR/app/build/outputs/mapping/release/mapping.txt" "$OUT/mapping/${name%.apk}-mapping.txt"
  chmod 644 "$OUT/mapping/${name%.apk}-mapping.txt"
}

# --- Verify ----------------------------------------------------------------------------------------------------------
CERT=""
verify() {
  local label="$1" name apk report badging manifest_xml mapping cert signers
  name="bento-android-$VERSION-$(abi_suffix "$label").apk"
  apk="$OUT/$name"
  mapping="$OUT/mapping/${name%.apk}-mapping.txt"
  report="$OUT/verify/${name%.apk}.txt"
  step "Verifying $name"
  if [ "$UNSIGNED" = 1 ]; then
    "$ZIPALIGN" -c -p 4 "$apk" >/dev/null 2>&1 || die "$name is not zipaligned (-p 4)"
  else
    "$APKSIGNER" verify --print-certs --verbose "$apk" > "$OUT/verify/${name%.apk}-apksigner.txt" || die "apksigner rejected $name"
    # minSdk 29: apksigner reports the v3 block (v2 is still present for older verifiers); JAR signing must be off.
    grep -Eq "Verified using v(2|3) scheme \(APK Signature Scheme v(2|3)\): true" "$OUT/verify/${name%.apk}-apksigner.txt" || die "$name is not v2/v3-signed"
    grep -q "Verified using v1 scheme (JAR signing): false" "$OUT/verify/${name%.apk}-apksigner.txt" || die "$name is JAR-signed"
    signers="$(grep -Ec '^(Signer #[0-9]+|V[0-9.]+ Signer:) certificate DN:' "$OUT/verify/${name%.apk}-apksigner.txt" || true)"
    [ "$signers" = 1 ] || die "$name has $signers signers (expected 1)"
    cert="$(sed -nE 's/^(Signer #1|V[0-9.]+ Signer:) certificate SHA-256 digest: //p' "$OUT/verify/${name%.apk}-apksigner.txt" | head -1 | tr 'A-F' 'a-f')"
    [ -n "${BENTO_ANDROID_CERT_SHA256:-}" ] && [ "$cert" != "$(echo "$BENTO_ANDROID_CERT_SHA256" | tr 'A-F:' 'a-f\0' | tr -d '\0')" ] &&
      die "$name is signed by $cert, not the pinned BENTO_ANDROID_CERT_SHA256"
    [ -z "$CERT" ] || [ "$CERT" = "$cert" ] || die "APKs are signed by different certificates"
    CERT="$cert"
  fi

  badging="$("$AAPT2" dump badging "$apk")"
  grep -q "^package: name='dev.bento.app' versionCode='$VERSION_CODE' versionName='$VERSION'" <<<"$badging" || die "$name: wrong package/version"
  ! grep -q "application-debuggable" <<<"$badging" || die "$name is debuggable"
  local native expected
  native="$(sed -n "s/^native-code: //p" <<<"$badging" | tr -d "'")"
  expected="$(abis_for "$label" | tr ',' ' ')"
  [ "$native" = "$expected" ] || die "$name: native code for '$native', expected '$expected'"

  manifest_xml="$("$AAPT2" dump xmltree --file AndroidManifest.xml "$apk")"
  # Debug-only code (debug source sets of app/core/designsystem/feature/photos) must not reach the release APK.
  local leaks=()
  grep -qi "kitchensink" <<<"$manifest_xml" && leaks+=("KitchenSinkActivity in the manifest")
  grep -q "debug_shortcuts" <<<"$manifest_xml" && leaks+=("debug launcher shortcuts")
  grep -q 'android:debuggable.*=true\|0x0101000f.*=true' <<<"$manifest_xml" && leaks+=("android:debuggable")
  # Listings are captured first: with pipefail, `unzip -l | grep -q` fails on SIGPIPE and would hide a match.
  local entries
  entries="$(unzip -Z1 "$apk")"
  grep -q "res/xml/debug_shortcuts" <<<"$entries" && leaks+=("res/xml/debug_shortcuts.xml")
  grep -Eq '^dev\.bento\.designsystem\.(kitchensink|specimen)\.|^dev\.bento\.feature\.photos\.MediaSamples' "$mapping" && leaks+=("kitchen sink/specimens/media samples in dex")
  grep -q 'ui-test-manifest\|androidx\.compose\.ui\.tooling\.PreviewActivity' <<<"$manifest_xml" && leaks+=("compose test/tooling activities")
  [ ${#leaks[@]} -eq 0 ] || die "$name contains debug-only code: ${leaks[*]}"

  # Informational: runtime-gated (not compiled-out) debug paths, for the security pass.
  local dev_options python_fake tmp
  dev_options="absent"
  grep -q '^dev\.bento\.engine\.DebugOptions ->' "$mapping" && dev_options="present (gated by EngineBuildInfo.debugTools=false)"
  tmp="$(mktemp -d)"
  python_fake="absent"
  if unzip -q -o "$apk" 'assets/chaquopy/app.imy' -d "$tmp" 2>/dev/null &&
    grep -q '^bento/adapters/fake_telegram/' <<<"$(unzip -Z1 "$tmp/assets/chaquopy/app.imy")"; then
    python_fake="present (refused when BENTO_ENVIRONMENT=production, interfaces/android/engine.py)"
  fi
  rm -rf "$tmp"

  local sha size
  sha="$(sha256sum "$apk" | cut -d' ' -f1)"
  size="$(stat -c %s "$apk")"
  [ "$UNSIGNED" = 1 ] || echo "$sha  $name" >> "$OUT/SHA256SUMS-android-$VERSION.txt"
  {
    echo "apk: $name"
    echo "size: $size"
    echo "sha256: $sha"
    echo "package: dev.bento.app versionCode=$VERSION_CODE versionName=$VERSION"
    echo "native-code: $native"
    if [ "$UNSIGNED" = 1 ]; then
      echo "signature: unsigned (zipaligned -p 4; awaiting local apksigner sign)"
    else
      echo "signer certificate sha256: $cert"
      grep -E "^Verified using v[0-9]" "$OUT/verify/${name%.apk}-apksigner.txt" | sed 's/^/apksigner: /'
    fi
    echo "r8 mapping: mapping/${name%.apk}-mapping.txt ($(wc -l < "$mapping") lines)"
    echo "debug-only code (kitchen sink, specimens, media samples, debug shortcuts, debuggable): absent"
    echo "dev.bento.engine.DebugOptions (dev endpoint file): $dev_options"
    echo "python fake_telegram adapter: $python_fake"
  } > "$report"
  chmod 644 "$report"
  sed 's/^/    /' "$report"
}

# --- Manifest --------------------------------------------------------------------------------------------------------
manifest() {
  local label="$1" name
  name="bento-android-$VERSION-$(abi_suffix "$label").apk"
  step "Update manifest for android-$label"
  local args=(generate --apk "$OUT/$name" --arch "$label" --version "$VERSION" --commit "$COMMIT" --cert-sha256 "$CERT" --out "$OUT")
  [ -n "$BASE_URL" ] && args+=(--base-url "$BASE_URL")
  node_quiet "$MANIFEST_TOOL" "${args[@]}" | sed 's/^/    /'
}

if [ "$SIGN_ONLY" = 1 ] && [ -f "$OUT/SHA256SUMS-unsigned" ]; then
  step "Verifying $OUT/SHA256SUMS-unsigned before signing"
  (cd "$OUT" && sha256sum --check SHA256SUMS-unsigned)
fi

for label in "${LABELS[@]}"; do build "$label"; verify "$label"; done

if [ "$UNSIGNED" = 1 ]; then
  step "Writing $OUT/SHA256SUMS-unsigned"
  UNSIGNED_FILES=()
  for label in "${LABELS[@]}"; do
    apk_name="bento-android-$VERSION-$(abi_suffix "$label").apk"
    UNSIGNED_FILES+=("$apk_name" "mapping/${apk_name%.apk}-mapping.txt")
  done
  (
    cd "$OUT"
    printf '%s\n' "${UNSIGNED_FILES[@]}" | LC_ALL=C sort | while IFS= read -r rel; do
      sha256sum "$rel"
    done > SHA256SUMS-unsigned
  )
  chmod 644 "$OUT/SHA256SUMS-unsigned"
  step "Unsigned Android APKs ready: $OUT"
  echo "    Sign locally with: apps/android/scripts/release.sh --sign-only --version $VERSION --out $OUT"
  exit 0
fi

[ "$SIGN_ONLY" = 1 ] && rm -f "$OUT/SHA256SUMS-unsigned"

for label in "${LABELS[@]}"; do manifest "$label"; done
step "Checking manifest signatures against BENTO_UPDATE_PUBLIC_KEY"
node_quiet "$MANIFEST_TOOL" verify "$OUT"/bento-update-android-*.json | sed 's/^/    /'

ASSETS=()
for label in "${LABELS[@]}"; do
  ASSETS+=("$OUT/bento-android-$VERSION-$(abi_suffix "$label").apk" "$OUT/bento-update-android-$label.json" "$OUT/bento-update-android-$label.json.sig")
done
ASSETS+=("$OUT/SHA256SUMS-android-$VERSION.txt")
chmod 644 "${ASSETS[@]}"   # public artifacts; umask 077 only protects the keys and logs

if [ "$DRY_RUN" = 1 ]; then
  FEED="$OUT/feed"
  mkdir -p "$FEED/download/$TAG"
  cp "${ASSETS[@]}" "$FEED/download/$TAG/"
  node_quiet "$MANIFEST_TOOL" feed --root "$FEED" --origin "$FEED_ORIGIN" >/dev/null
  step "Dry run complete: $OUT"
  echo "    Local feed (every dry-run version built so far): $FEED"
  echo "    Serve it:  python3 -m http.server $FEED_PORT --bind 127.0.0.1 --directory '$FEED'"
  echo "    Device:    adb reverse tcp:$FEED_PORT tcp:$FEED_PORT   (the dry-run APKs read $FEED_URL)"
  echo "    The keystore and update key in $KEYS are throwaway test keys; never publish dry-run APKs."
else
  step "Release artifacts ready: $OUT"
fi

echo
echo "Owner action (not run by this script). Push the tag, then:"
printf '  gh release create %q --repo %q --verify-tag --latest=false \\\n' "$TAG" "$REPOSITORY"
printf '    --title %q --notes %q \\\n' "Bento para Android $VERSION" "Actualización estable de Bento $VERSION para Android."
for asset in "${ASSETS[@]}"; do printf '    %q \\\n' "${asset/#$REPO_ROOT\//}"; done | sed '$ s/ \\$//'
echo "  (--latest=false keeps the desktop updater, which reads releases/latest, on the desktop release.)"
echo "  Archive the R8 mappings in $OUT/mapping privately; they are not release assets."
