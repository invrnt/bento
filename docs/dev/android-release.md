# Android release (local, signed APK + signed update manifest)

Distribution v1 (`docs/product/android.md` §2): signed APKs (arm64-v8a and universal) attached to a GitHub
release `android-vX.Y.Z`, plus one Ed25519-signed update-manifest entry per APK. The app's updater (`core/update`)
reads that manifest. **Signing and verification happen locally**: `release-build.yml` can build the unsigned APKs
(`release.sh --unsigned`) and a maintainer signs them with `release.sh --sign-only`, or `release.sh` builds and signs
in one go. No signing key reaches GitHub Actions, and `scripts/release.sh` never pushes, tags or publishes; it prints
the `gh` command for the owner.

## Versions

- Tag `android-vX.Y.Z` (each part below 1000). `versionName = X.Y.Z`, `versionCode = X·10⁶ + Y·10³ + Z`
  (e.g. 1.2.3 → 1002003). Both APKs of a release share the versionCode.
- `app/build.gradle.kts` takes `-PbentoVersion=X.Y.Z`, else the exact `android-v*` tag at HEAD, else the
  repository's `VERSION` file (the product version, see [releasing](releasing.md#versions-and-tags)).
- Android releases are separate GitHub releases from the product `vX.Y.Z` release and are created with
  `--latest=false`, because the desktop updater reads `releases/latest`. They share the product version line.
- `scripts/release/bento-release build` runs this script (`--dry-run` unless `--release`), collects its assets
  into `dist/release/X.Y.Z/android-vX.Y.Z/`, adds the Gradle SBOM and a signed `SHA256SUMS`, and publishes with
  `bento-release publish --channel android`. Running `release.sh` directly still works.

## One-time owner setup

1. **Upload/signing keystore** (never committed; `*.jks`/`*.keystore` are git-ignored). Keep it and its passwords in a
   password manager plus an offline backup: losing it means users must uninstall to update, and Google Play's
   later channel must use the same key.

   ```sh
   keytool -genkeypair -keystore ~/secure/bento-android-release.p12 -storetype PKCS12 \
     -alias bento -keyalg RSA -keysize 4096 -validity 10000 -dname "CN=Bento"
   chmod 600 ~/secure/bento-android-release.p12
   keytool -list -v -keystore ~/secure/bento-android-release.p12 -alias bento | grep SHA256   # pin this
   ```

2. **Update-manifest key**: the same Ed25519 key as the desktop updater (`BENTO_UPDATE_SIGNING_KEY`, see
   `docs/desktop/releasing.md`). If it does not exist yet:
   `node apps/desktop/scripts/sign-update-manifest.mjs --generate-key ~/secure/bento-update-signing-key.pem`
   (prints `BENTO_UPDATE_PUBLIC_KEY=…`, the public half that builds embed).

3. Shell environment for a release (e.g. a `release.env` outside the repo, mode 600, sourced by hand):

   ```sh
   export BENTO_ANDROID_KEYSTORE=~/secure/bento-android-release.p12
   export BENTO_ANDROID_KEYSTORE_PASSWORD=…   BENTO_ANDROID_KEY_ALIAS=bento   BENTO_ANDROID_KEY_PASSWORD=…
   export BENTO_UPDATE_SIGNING_KEY_FILE=~/secure/bento-update-signing-key.pem
   export BENTO_UPDATE_PUBLIC_KEY=<base64 raw key>
   export BENTO_ANDROID_CERT_SHA256=<keystore SHA-256, optional pin checked against every APK>
   export BENTO_SITE_HOST=<production site host>   # required (SEC-10); BENTO_SITE_URL defaults to https://$BENTO_SITE_HOST
   ```

   The keystore values can instead live in `~/.gradle/gradle.properties` as `bentoReleaseStoreFile`,
   `bentoReleaseStorePassword`, `bentoReleaseKeyAlias`, `bentoReleaseKeyPassword`. Passwords travel to Gradle through
   the environment or that file, never on the command line.

4. The App Links certificate fingerprint for `/.well-known/assetlinks.json` is the keystore SHA-256 above.

## Releasing

```sh
git tag -s android-v1.2.3 -m "Bento para Android 1.2.3"     # on the reviewed main commit
cd apps/android && source ~/secure/release.env
scripts/release.sh                                          # version from the tag; or --version 1.2.3
git push origin android-v1.2.3
# then run the printed `gh release create … --latest=false` command
```

`release.sh` (JDK 17, `--max-workers=2`, `-Xmx2g`):

1. builds `:app:assembleRelease` twice: `-PbentoAbis=arm64-v8a` → `bento-android-X.Y.Z-arm64-v8a.apk` and
   `-PbentoAbis=arm64-v8a,x86_64` → `bento-android-X.Y.Z-universal.apk` (each APK is its own build with
   `ndk.abiFilters`, which also selects the `libbento_ffi.so` ABIs cargo-ndk builds), embedding `BENTO_UPDATE_PUBLIC_KEY`;
2. verifies each APK: `apksigner verify --print-certs` (v2/v3, one signer, optional pinned cert), `aapt2 dump badging`
   (package, versionCode/Name, native code, not debuggable) and the absence of debug-only code (kitchen sink,
   specimens, media samples, debug shortcuts, Compose test/tooling activities); it also reports the runtime-gated
   debug paths that remain (see below);
3. writes `SHA256SUMS-android-X.Y.Z.txt` and archives the R8 `mapping.txt` per APK under `mapping/` (keep it privately
   to deobfuscate crash traces; it is not a release asset);
4. writes `bento-update-android-{arm64,universal}.json` with `scripts/update_manifest.mjs` and signs each into a
   detached `.sig` with the desktop's format code (`apps/desktop/src/main/update-signature.ts`), then verifies them
   against `BENTO_UPDATE_PUBLIC_KEY`. The signing key path is read from the environment and never printed.

Output: `apps/android/build/release/android-vX.Y.Z/`.

### Dry run

`scripts/release.sh --dry-run [--version 0.1.0]` runs the whole pipeline with a throwaway PKCS12 keystore and a
throwaway Ed25519 key generated once into `build/release-dry-run/keys/` (random passwords in a 0600 file). Dry-run
APKs read a local feed at `http://127.0.0.1:8799` instead of GitHub, so an update can be tested end to end on an
emulator:

```sh
scripts/release.sh --dry-run --abi universal --version 0.1.0
scripts/release.sh --dry-run --abi universal --version 0.1.1
bunx serve --listen tcp://127.0.0.1:8799 build/release-dry-run/feed &
adb install build/release-dry-run/feed/download/android-v0.1.0/bento-android-0.1.0-universal.apk
adb reverse tcp:8799 tcp:8799      # the app's 127.0.0.1:8799 reaches the host feed
# open Ajustes › Acerca de › Actualizaciones → Descargar → Instalar → system confirmation
```

The app being updated must be signed by the same key, so uninstall a debug build first.

Never publish dry-run artifacts: they are signed by a test key.

## Update manifest (Android entry)

Same schema as the desktop's per-target manifests plus an `android` block; detached `<manifest>.sig` in the
desktop format (`{"schemaVersion":1,"algorithm":"ed25519","signatures":[{keyId,signature}]}` over
`"bento-update-manifest:v1\0" + bytes`, `keyId` = first 16 hex of SHA-256 of the raw public key; up to four
signatures during a key rotation).

```json
{
  "schemaVersion": 1,
  "version": "1.2.3",
  "releaseName": "Bento 1.2.3",
  "notes": "…",
  "publishedAt": "…",
  "commit": "<40 hex>",
  "repository": "invrnt/bento",
  "target": "android-arm64",
  "assets": [
    {
      "platform": "android",
      "arch": "arm64",
      "kind": "apk",
      "filename": "bento-android-1.2.3-arm64-v8a.apk",
      "url": "https://github.com/invrnt/bento/releases/download/android-v1.2.3/bento-android-1.2.3-arm64-v8a.apk",
      "sha256": "<64 hex>",
      "size": 123
    }
  ],
  "android": {
    "packageName": "dev.bento.app",
    "versionCode": 1002003,
    "minSdk": 29,
    "signingCertificateSha256": ["<64 hex>"]
  }
}
```

## In-app updater (`core/update`)

- Feed: GitHub releases API (`api.github.com/repos/invrnt/bento/releases`), highest non-draft, non-prerelease
  `android-vX.Y.Z` release; downloads `bento-update-android-<arch>.json` + `.sig` (arm64 on arm64 phones, universal
  otherwise). This is the only network call besides Telegram and the relay. Builds without
  `-PbentoUpdatePublicKey` (debug by default) are `Unavailable` and never contact it.
- Verification order: Ed25519 signature by an embedded key → manifest content (repository, target, package, tag ==
  version, versionCode derived from version, HTTPS URL ending in the file name, `minSdk`) → versionCode greater than
  the installed one (else "up to date") → download to `noBackupFilesDir/bento-update/` with HTTP Range resume →
  size + SHA-256 → `PackageManager.getPackageArchiveInfo`: same package, signed versionCode, signer equals the
  installed app's current certificate (or its v3 rotation lineage contains it) and is listed in the manifest →
  `PackageInstaller` session with `USER_ACTION_REQUIRED` (never silent). "Instalar apps desconocidas" is checked first
  and opened from the card when off; the user cancelling the system dialog returns to "Lista para instalar".
- Daily background check: WorkManager, unmetered network, battery not low; it only checks.
- UI: `UpdateRow()` in Ajustes › Acerca de (`app` `SettingsDestinations.kt`). `UpdateCard()` (calm card, hidden after
  "Ahora no" for that version) exists but no screen places it. Strings in `core/strings/.../strings_update.xml`.
  Goldens: `core/update/screenshots/`.

## Debug code in release

Compiled out (checked by `release.sh`): debug source sets (kitchen sink, specimens, media samples, debug launcher
shortcuts), Compose test/tooling manifests, `debuggable`. Still present but runtime-gated: `DebugOptions` (dev endpoint
file, only written when `EngineBuildInfo.debugTools`, which is `BuildConfig.DEBUG`) and the engine's fake
Telegram backend (part of `libbento_ffi.so`; `bento-ffi`'s `configure` refuses it when the environment is
`production`). `release.sh` also checks that every APK carries `lib/<abi>/libbento_ffi.so` for its ABIs.

## Store listing (IzzyOnDroid, F-Droid)

The listing lives in [`fastlane/metadata/android/`](../../fastlane/metadata/android/) in the Fastlane layout that
F-Droid-compatible repositories read: `title.txt`, `short_description.txt` (≤ 80 characters) and
`full_description.txt` (≤ 4000, simple HTML) per locale (`en-US`, `es`), plus `en-US/images/icon.png` (512 × 512) and
`en-US/images/phoneScreenshots/` (shared by every locale). The screenshots are copies of Roborazzi goldens
(`feature/*/screenshots/*/light.png`) and are plain PNGs, not Git LFS, so the repositories can fetch them. Update the
text when a user-facing feature changes. IzzyOnDroid picks up the signed APK from each `android-vX.Y.Z` GitHub
release, so nothing else changes in the steps above.

## Own F-Droid repository

Bento serves its own F-Droid repository at `https://bentocloud.app/fdroid/repo`. It lists the same signed
`arm64-v8a` APK as the GitHub release (the universal APK is over Cloudflare Pages' 25 MiB file limit), with the
Fastlane listing above and the metadata in [`packaging/fdroid/dev.bento.app.yml`](../../packaging/fdroid/dev.bento.app.yml)
(anti-features `NonFreeNet` for Telegram and `NonFreeDep` for ML Kit). Only the newest version is listed.

The repository index is signed with its own key (not the APK keystore), on the release machine:

1. Once: install [fdroidserver](https://f-droid.org/docs/Installing_the_Server_and_Repo_Tools/) (2.3 or later,
   e.g. `pipx install fdroidserver`), add `BENTO_FDROID_KEYSTORE`, `BENTO_FDROID_KEYSTORE_PASSWORD` (and optionally
   `BENTO_FDROID_KEY_ALIAS`, default `bento-fdroid`) to `release.env`, then run `scripts/fdroid-repo.sh --init-key`.
   Back the keystore up with the APK keystore: a new key means every user has to remove and re-add the repository.
2. After each Android release is published: `cd apps/android && source ~/secure/release.env && scripts/fdroid-repo.sh`
   (`ANDROID_HOME` must point at an SDK with build-tools). It downloads the release's `arm64-v8a` APK, checks it
   against `SHA256SUMS-android-X.Y.Z.txt`, runs `fdroid update`, attaches `bento-fdroid-repo.tar.gz` (the signed index,
   icons and screenshots, without the APK) to the release and starts the Site deploy workflow. `--no-upload` stops
   after signing (output in `build/fdroid-repo/`). It prints the repository fingerprint and the add link
   (`https://bentocloud.app/fdroid/repo?fingerprint=…`).

On every deploy, `apps/site/scripts/fdroid-repo.mjs` takes `bento-fdroid-repo.tar.gz` from the newest published
release that has one, unpacks it into `dist/fdroid/`, downloads the APK that `index-v2.json` names from the same
release and fails the deploy unless its size and SHA-256 match the signed index. No release with the asset means no
`/fdroid` folder. The repository key never reaches GitHub Actions.
