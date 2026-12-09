# Releasing Bento

Releases are signed and published on the maintainer's machines with `scripts/release/bento-release`. GitHub Actions
checks every change ([continuous integration](ci.md)) and builds every unsigned release component in parallel
(desktop, CLI, runtime addons, SBOMs, backend and unsigned Android APKs), stages the product assets onto a **Draft**
GitHub Release `vX.Y.Z`, and uploads `release-metadata` and `android-unsigned-apks` (see
[GitHub Actions](#github-actions)). It never holds signing keys and never publishes: signing and publishing happen
only when you run them explicitly on your machine.

Related: [Android release](android-release.md) (APK signing, update manifest, emulator dry run),
[desktop signing and updater manifests](../desktop/releasing.md) (Spanish), [local CI](../dev/local-ci.md),
[how users verify downloads](../user/en/verify-downloads.md).

## Versions and tags

Bento uses [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html) with stable versions only
(`MAJOR.MINOR.PATCH`, no pre-releases). While Bento is `0.y.z`, a breaking change bumps `minor` and must
document the migration in the changelog.

| Thing | Version | Tag / identity |
|---|---|---|
| Desktop app, `bento` CLI, backend (`bento-api` wheel/sdist) | the product version | `vX.Y.Z`, the GitHub release marked **latest** |
| Android app | the product version (`versionName`; `versionCode = X·10⁶ + Y·10³ + Z`) | `android-vX.Y.Z`, a separate release with `--latest=false` |
| Pairing relay (`apps/relay`), public site (`apps/site`) | none: they deploy, they do not release | the deployed commit SHA ([relay](relay.md), [site](site.md)) |

- **Single source of truth:** the [`VERSION`](../../VERSION) file. `bento-release version check` proves that
  every manifest agrees: `apps/desktop` and `apps/web` `package.json` and `package-lock.json`,
  `apps/api/pyproject.toml`, the `bento-api` entry of `uv.lock`, `bento.__version__`, the settings default
  and registry. Android reads `VERSION` itself (`apps/android/app/build.gradle.kts`, after `-PbentoVersion` and
  an exact `android-v*` tag). The check runs in `scripts/local-ci.sh --light`.
- **One version line, two GitHub releases.** Android ships in its own release because the desktop updater
  reads `releases/latest`, and Android's in-app updater reads `android-v*` releases. Normally both tags point
  at the same commit. A version may ship on one channel only (for example an Android-only fix as
  `android-v0.1.1` with no `v0.1.1`); the changelog section says so.
- CLI archives are assets of `vX.Y.Z` (there are no `cli-v*` tags), and `install.sh`/`install.ps1` read
  `releases/latest`.
- Tags are annotated and signed (`git tag -s`), are never moved or reused, and are created only on a
  reviewed commit of `main`.

### Bumping

```sh
scripts/release/bento-release version bump minor      # or major, patch, or an explicit 0.3.0
```

It rewrites `VERSION` and every manifest (text edits: formatting and comments survive) and turns
`## [Unreleased]` in `CHANGELOG.md` into `## [X.Y.Z] - <today>` with updated compare links. It refuses if the
manifests already disagree. When `VERSION` already holds the new version, cut the changelog alone:

```sh
scripts/release/bento-release changelog cut            # [Unreleased] -> [X.Y.Z] - today
```

Commit the bump through a normal pull request.

## Changelog

[`CHANGELOG.md`](../../CHANGELOG.md) follows Keep a Changelog 1.1.0. Every pull request with a user-visible
change adds a line under `## [Unreleased]` in Added, Changed, Deprecated, Removed, Fixed or Security,
starting with the component in bold. `bento-release changelog check` validates the structure (local CI runs it)
and `bento-release changelog notes` prints a version's section. The release notes of both GitHub releases are
that section plus a "Verify your download" block.

## One-time setup (owner)

### Keys

| Key | What it signs | Where it lives | How the tool gets it |
|---|---|---|---|
| Release SSH key (Ed25519) | `SHA256SUMS` of each release (`SHA256SUMS.sig`) and, if you want, the git tags | your machine or a hardware token; never in the repository | `--signing-key <path>` or `BENTO_RELEASE_SIGNING_KEY=<path>`; a `.pub` path signs through ssh-agent |
| Update-manifest key (Ed25519 PEM) | `bento-update-*.json.sig` checked by the desktop and Android updaters | outside the repository, mode 600 | `BENTO_UPDATE_SIGNING_KEY_FILE=<path>`; public half in `BENTO_UPDATE_PUBLIC_KEY` |
| Android keystore | the APKs (v2/v3) | outside the repository | `BENTO_ANDROID_KEYSTORE*` ([Android release](android-release.md#one-time-owner-setup)) |
| Apple Developer ID, Windows Authenticode | macOS / Windows packages | none yet ([#67](https://github.com/invrnt/bento/issues/67), [code signing policy](../../CODE_SIGNING.md)) | [desktop signing](../desktop/releasing.md) (`BENTO_MAC_SIGNING=1`, `BENTO_WINDOWS_SIGNING=1`) |

The tool never generates, prints or copies a private key; it passes paths to `ssh-keygen`, and the update key
reaches only the child process that signs manifests. Tests use throwaway keys in temporary directories. None of
these keys is ever stored as a GitHub Actions secret of this public repository.

**Why `ssh-keygen -Y sign` and not minisign or GPG:** OpenSSH is already on Linux, macOS and Windows 10+, so
neither you nor a user verifying a download installs anything; the key can stay in ssh-agent or on a hardware
token; and one Ed25519 key can sign both the tags (`gpg.format=ssh`) and `SHA256SUMS`, because the
`bento-release` namespace keeps the two kinds of signature apart (a git signature, namespace `git`, never
verifies as a release signature). minisign would add a tool for every verifier; GPG adds a keyring, expiry and
web-of-trust questions for no gain here.

Create the release key once (choose a passphrase):

```sh
ssh-keygen -t ed25519 -C "Bento release signing" -f ~/.ssh/bento_release_ed25519
```

Then publish the public half: add one line to [`scripts/release/allowed_signers`](../../scripts/release/allowed_signers)
in a reviewed commit:

```sh
printf 'bento-release namespaces="bento-release" %s\n' "$(cut -d' ' -f1,2 ~/.ssh/bento_release_ed25519.pub)"
```

Also add the key to your GitHub account as a **signing key** so tags show as verified, and configure git:

```sh
git config --global gpg.format ssh
git config --global user.signingkey ~/.ssh/bento_release_ed25519.pub
git config --global gpg.ssh.allowedSignersFile "$PWD/scripts/release/allowed_signers"   # lets `git tag -v` check
```

Rotation: add the new key line, sign the next release with it, and keep the old line with
`valid-before="YYYYMMDD"` while older releases are still offered. The installers (`install.sh`,
`install-desktop.sh`, `install.ps1`) embed the same lines to check `SHA256SUMS.sig` before installing; update
them in the same commit (`scripts/release/tests/test_installers.py` fails until they match). If the key leaks, remove its line, publish a
release signed with a new key, and say so in the changelog's Security section.

### Release environment

Keep a `release.env` outside the repository (mode 600) and `source` it in the shell that releases:

```sh
export BENTO_RELEASE_SIGNING_KEY=~/.ssh/bento_release_ed25519
export BENTO_TELEGRAM_API_ID=…  BENTO_TELEGRAM_API_HASH=…          # docs/dev/telegram-credentials.md
export BENTO_RELAY_URL=https://…  BENTO_PUBLIC_SITE_URL=https://…
export BENTO_UPDATE_PUBLIC_KEY=…  BENTO_UPDATE_SIGNING_KEY_FILE=~/secure/bento-update-signing-key.pem
export BENTO_ANDROID_KEYSTORE=…  BENTO_ANDROID_KEYSTORE_PASSWORD=…  BENTO_ANDROID_KEY_ALIAS=…  BENTO_ANDROID_KEY_PASSWORD=…
export BENTO_ANDROID_CERT_SHA256=…  BENTO_SITE_HOST=…
```

### Tools on the Linux machine

Python 3.11+, uv, Node.js 24 (`mise install node@24`; desktop packaging refuses Node 26), `ssh-keygen`, `gh`,
JDK 17 and the Android SDK for Android, and `dpkg-deb` + `fakeroot` for the `.deb` packages (Arch:
`sudo pacman -S dpkg fakeroot`). The `addons` component (and a desktop or CLI build with
`BENTO_BUNDLE_LLAMA_SERVER=1`) compiles `llama-server` for smart search, so it also needs CMake and a C/C++
toolchain ([smart search](smart-search.md#llama-server)). `npx` downloads `@cyclonedx/cyclonedx-npm@6.0.1` on first use; Gradle
downloads the CycloneDX plugin 3.6.1.

## What this Linux machine builds

| Component | `--only` name | Output |
|---|---|---|
| CycloneDX SBOMs: Python (`uv export --format cyclonedx1.5`, desktop extra), npm (`@cyclonedx/cyclonedx-npm` 6.0.1 on the web and desktop lock files) | `sbom` | `bento-X.Y.Z-python.cdx.json`, `bento-X.Y.Z-npm-{web,desktop}.cdx.json` |
| Backend wheel and sdist (`uv build`) | `backend` | `bento_api-X.Y.Z-py3-none-any.whl`, `bento_api-X.Y.Z.tar.gz` |
| CLI (PyInstaller), smoke-tested (`--version`, daemon start/status/stop), `.deb`, installers | `cli` | `bento-cli-X.Y.Z-linux-x64.tar.gz`, `bento-cli_X.Y.Z_amd64.deb`, `install.sh`, `install.ps1` |
| Runtime addons the slim desktop and CLI download on demand (see [Runtime addons](#runtime-addons)) | `addons` | `bento-ocr-linux-x64.tar.gz`, `bento-llama-server-linux-x64.tar.gz` |
| Desktop Linux x64 (Electron Forge), smoke-tested, verified | `desktop` | `bento-desktop_X.Y.Z_amd64.deb` (Forge names it after the npm package), `Bento-linux-x64-X.Y.Z.zip`, `Bento-linux-x64-X.Y.Z.tar.xz`, `bento-update-linux-x64.json`, `SHA256SUMS-linux-x64` |
| Android APKs via [`apps/android/scripts/release.sh`](android-release.md) | `android` | `bento-android-X.Y.Z-{arm64-v8a,universal}.apk`, `bento-update-android-*.json(.sig)`, `SHA256SUMS-android-X.Y.Z.txt` |
| Android SBOMs: Gradle (CycloneDX plugin 3.6.1 through an init script, `releaseRuntimeClasspath`) and the Android Python profile | `android-sbom` | `bento-X.Y.Z-android-{gradle,python}.cdx.json` |

On macOS and Windows the default is `desktop,cli,addons`; on Linux arm64 it is `cli,addons`.

### Runtime addons

The base desktop app and CLI ship without RapidOCR and without `llama-server`. When a user turns on OCR or smart
search, the app downloads `https://github.com/invrnt/bento/releases/latest/download/<archive>` and refuses to
install it unless the release's `SHA256SUMS` lists that exact file name
([`addon_manager.py`](../../apps/api/src/bento/adapters/runtime/addon_manager.py)). So every host that builds the
desktop app or the CLI also builds `addons`, and **a release without them is incomplete**: `REPORT.md` lists the
`addons-<host>` targets as missing and `publish` refuses until they are present (or knowingly allowed with
`--allow-missing addons-<host>`, which leaves OCR and smart search uninstallable on that platform).

| Target | Built on | Archives (unversioned; `releases/latest` serves them) |
|---|---|---|
| `addons-linux-x64` | Linux x64 | `bento-ocr-linux-x64.tar.gz`, `bento-llama-server-linux-x64.tar.gz` |
| `addons-linux-arm64` | Linux arm64 | `bento-ocr-linux-arm64.tar.gz`, `bento-llama-server-linux-arm64.tar.gz` |
| `addons-macos-x64` | macOS Intel | `bento-ocr-darwin-x64.tar.gz`, `bento-llama-server-darwin-x64.tar.gz` |
| `addons-macos-arm64` | macOS Apple silicon | `bento-ocr-darwin-arm64.tar.gz`, `bento-llama-server-darwin-arm64.tar.gz` |
| `addons-windows-x64` | Windows x64 | `bento-ocr-win32-x64.zip`, `bento-llama-server-win32-x64.zip` |

The names use Node's platform names (`linux`, `darwin`, `win32`), unlike the CLI archives (`macos`, `windows`),
because the addon manager builds them that way. What goes in each archive:

- **`bento-ocr`**: the PyInstaller onedir of [`apps/api/packaging/bento-ocr.spec`](../../apps/api/packaging/bento-ocr.spec)
  (`uv run --frozen --extra ocr --extra desktop pyinstaller …`). Before it is archived, the smoke test runs real OCR
  on [`scripts/fixtures/ocr-smoke.png`](../../scripts/fixtures/ocr-smoke.png) and requires the text `BENTO OCR` in the
  output; the RapidOCR models ship inside the bundle, so this needs no network. The spec never strips binaries:
  stripping corrupted numpy's OpenBLAS and broke every OCR job in 0.1.0.
- **`llama-server`**: the pinned build of [`scripts/build-llama-server.sh`](../../scripts/build-llama-server.sh)
  (`.ps1` on Windows) with its libraries and licenses, smoke-tested with `llama-server --version`. It reuses
  `dist/llama-server/<platform>-<arch>/` when it already matches the pin.

On Linux and macOS the component runs [`scripts/build-addons.sh`](../../scripts/build-addons.sh) `--out <work dir>`
(also usable by hand; it writes its own `SHA256SUMS` with `sha256sum` or `shasum -a 256`). On Windows the tool
does the same steps in Python and writes `.zip` files. Afterwards it checks that each archive contains its
executable (`bento-ocr`/`llama-server`, `.exe` on Windows; the installer picks the shallowest match) and copies
the archives into `vX.Y.Z/`, where they are listed in the signed `SHA256SUMS` like every other asset.
`BENTO_SKIP_LLAMA_SERVER=1` builds only the OCR addon in a dry run; a release build refuses it.

Without `dpkg-deb` and `fakeroot` a dry run builds the desktop `.zip` only (no `.deb`, so no Linux update
manifest) and skips the CLI `.deb`, and says so in `REPORT.md`; a release build refuses.

**Windows and macOS are not cross-built.** The desktop app embeds a PyInstaller sidecar, and PyInstaller
only builds for the system it runs on; Squirrel.Windows also needs Windows (or Wine and Mono), and macOS
signing and notarization need macOS. The packaging uses Electron Forge, not electron-builder, and switching
would not remove the PyInstaller limit. So Windows and macOS artifacts are built on those systems with the same
tool, either on GitHub-hosted runners (`release-build.yml`) or on your own machines, and imported (below).

## Releasing, step by step

1. **Changelog and version.** On a branch: `bento-release version bump <kind>` (or `changelog cut`), review
   `CHANGELOG.md`, open the pull request and merge it.
2. **CI and local CI on the merged commit** of `main`. The CI workflow must be green on that commit
   (`gh run list --workflow ci.yml --branch main`). Then record the local run, which adds the emulator journeys
   and is the evidence the release build checks:

   ```sh
   git switch main && git pull --ff-only
   scripts/local-ci.sh --full --record ~/.local/state/bento/local-ci.md
   ```

   The evidence log lives outside the repository (override with `BENTO_LOCAL_CI_LOG`); the release check
   accepts a PASS for `HEAD` or for another commit with the same tree. Also run `make e2e` (the multi-process
   journeys, a few minutes): neither CI nor local CI runs them ([multi-device](multi-device.md#automated-tests)).
3. **Dry run** (default; needs no tag, no clean tree, no production credentials):

   ```sh
   scripts/release/bento-release                        # = build, everything this machine can
   scripts/release/bento-release build --only desktop,cli --signing-key ~/.ssh/bento_release_ed25519
   ```

   Output: `dist/release/X.Y.Z/` with `vX.Y.Z/`, `android-vX.Y.Z/`, `notes/`, `logs/`, `REPORT.md` and
   `report.json`. `REPORT.md` lists what was built, every target still missing, and whether `SHA256SUMS` is
   signed. Android dry-run APKs use a throwaway keystore and a local update feed. **Dry-run output can never be
   published** (`publish` refuses it).
4. **Tags** on the release commit (local only):

   ```sh
   scripts/release/bento-release tag                    # git tag -s vX.Y.Z and android-vX.Y.Z at HEAD
   ```

5. **Release build** with the production environment sourced:

   ```sh
   source ~/secure/release.env
   scripts/release/bento-release build --release --only sbom,backend,android,android-sbom
   ```

   With `release-build.yml` (step 6) the Linux x64 desktop app, CLI and addons come from an Ubuntu 22.04 runner,
   so they need glibc 2.35 rather than whatever a rolling-release workstation has; build only the rest here. Drop
   `--only` to build everything this machine can instead.

   It refuses unless the tree is clean, both tags are signed and point at HEAD, a local-CI PASS is recorded,
   `allowed_signers` lists a key, the Telegram/relay/site build values and both signing keys are set, and
   `dpkg-deb`/`fakeroot` exist. It stops at the first failing component.
6. **Windows, macOS and Linux** (the `release-build.yml` workflow or each machine, same commit, see below), then
   `import` their folders.
7. **Check** `dist/release/X.Y.Z/REPORT.md`: every target present, `SHA256SUMS signed: yes`, no unsigned update
   manifest. Verify as a user would: `bento-release verify dist/release/X.Y.Z/vX.Y.Z`.
8. **Publish** (explicit; see [Publishing](#publishing)).
9. **Site**: nothing to do. Publishing triggers `site-deploy.yml`, which points the site at the new release and
   deploys it (see [After publishing](#after-publishing)).

### Building on Windows and macOS

There are two routes. Either way the result is one `dist/release/X.Y.Z/` folder per system, merged on the Linux
release machine with `bento-release import`, which is where the release is signed.

**With GitHub Actions (`release-build.yml`).** The manual workflow builds every unsigned release component in
parallel on GitHub-hosted runners:

- `desktop-cli`: desktop + CLI on Windows x64, macOS Intel, macOS Apple silicon and Linux x64 (Ubuntu 22.04), plus
  CLI on Linux arm64 (`--only desktop,cli` / `--only cli`, artifact `release-desktop-cli-<id>`).
- `addons`: `bento-ocr` and `llama-server` on all five platforms (`--only addons`, artifact `release-addons-<id>`),
  caching `dist/llama-server` per target and pinned build script.
- `sbom-backend`: Python/npm CycloneDX SBOMs and the `bento-api` wheel/sdist (`--only sbom,backend`, artifact
  `release-sbom-backend`).
- `android`: unsigned, zipaligned release APKs (`arm64-v8a` + `universal`) and R8 mappings via
  `apps/android/scripts/release.sh --unsigned`, plus Android SBOMs via `bento-release build --for-import --only android-sbom`,
  uploaded together as `android-unsigned-apks`.
- `stage-draft` (release mode only): downloads the product artifacts at datacenter speed, runs
  `bento-release stage-ci` to verify every per-runner `report.json` and `SHA256SUMS` and check the full product
  inventory, attaches build-provenance attestations to `staged/vX.Y.Z/*`, creates (or replaces an existing) **Draft**
  GitHub Release `vX.Y.Z` (refusing to touch any already-published release), and uploads only the small
  `release-metadata` artifact (`SHA256SUMS-staged`, per-platform `SHA256SUMS-*`, unsigned `bento-update-*.json`,
  per-runner `reports/*.json`, generated `notes/*.md` and `manifest.json`).

It is dispatched on the signed `vX.Y.Z` tag once pushed to GitHub:

```sh
git push origin refs/tags/vX.Y.Z
gh workflow run release-build.yml --ref vX.Y.Z
gh run list --workflow release-build.yml          # note the run id; wait until it succeeds
```

From there, you only need the small `release-metadata` artifact (and `android-unsigned-apks` for Android) rather than
downloading the full ~2.3 GB product build to sign locally; for local Android APK signing against the cloud-built
unsigned APKs, run:

```sh
gh run download <run-id> -n android-unsigned-apks -D ~/incoming/android
apps/android/scripts/release.sh --sign-only --version X.Y.Z --out ~/incoming/android
```

You can also still download all `release-*` artifacts and merge them locally with `bento-release import`:

```sh
gh run download <run-id> -p 'release-*' -D ~/incoming/<run-id>
scripts/release/bento-release import ~/incoming/<run-id>/release-desktop-cli-* \
  ~/incoming/<run-id>/release-addons-* ~/incoming/<run-id>/release-sbom-backend
```

The workflow receives only the public build values and the Telegram
`api_id`/`api_hash`, which ship inside every binary anyway. Those two are secrets of the GitHub environment
`release-build`, which only `v*` tags may use; the repository has no repository-level Actions secrets. No signing
key or certificate is ever given to Actions. **These packages are unsigned**: there are no Apple Developer ID or
Windows Authenticode certificates yet ([#67](https://github.com/invrnt/bento/issues/67);
[code signing policy](../../CODE_SIGNING.md)), so macOS Gatekeeper and Windows SmartScreen warn.

To try the workflow before tagging, dispatch a dry run on any branch:
`gh workflow run release-build.yml --ref main -f release=false`. It uses the empty `release-build-dry-run`
environment (no Telegram values, no attestations, no `stage-draft` job), and its folders can only be imported into a
dry run.

**On your own machines.** On each machine, with the repository at the release commit
(`git fetch --tags && git checkout vX.Y.Z`), Python 3.11+, uv, Node 24, CMake and a C/C++ toolchain (the
`llama-server` addon; Visual Studio Build Tools on Windows), and the signing environment of [desktop signing](../desktop/releasing.md):

```sh
# macOS (once on Apple silicon and once on Intel, or the Intel row on an Intel Mac)
export BENTO_MAC_SIGNING=1 APPLE_SIGNING_IDENTITY=… APPLE_ID=… APPLE_APP_SPECIFIC_PASSWORD=… APPLE_TEAM_ID=…
export BENTO_TELEGRAM_API_ID=… BENTO_TELEGRAM_API_HASH=… BENTO_RELAY_URL=… BENTO_PUBLIC_SITE_URL=… BENTO_UPDATE_PUBLIC_KEY=…
scripts/release/bento-release build --release --for-import
```

```powershell
# Windows x64 (PowerShell)
$env:BENTO_WINDOWS_SIGNING = "1"; $env:WINDOWS_CERTIFICATE_FILE = "C:\secure\bento.pfx"; $env:WINDOWS_CERTIFICATE_PASSWORD = "…"
$env:BENTO_TELEGRAM_API_ID = "…"; $env:BENTO_TELEGRAM_API_HASH = "…"; $env:BENTO_RELAY_URL = "…"; $env:BENTO_PUBLIC_SITE_URL = "…"; $env:BENTO_UPDATE_PUBLIC_KEY = "…"
py scripts\release\bento-release build --release --for-import
```

On those machines the tool builds `desktop,cli,addons`, checks the clean tree and the signed tag at HEAD and the
production build values, and writes the per-target `SHA256SUMS-<target>` and update manifest. `--for-import`
drops only what belongs to the Linux release machine: the release signing key, the update-manifest key and the
local-CI evidence (local CI ran on Linux for the same commit). Their `SHA256SUMS` stays unsigned; the update
manifests and the final `SHA256SUMS` are signed after `import`. A Linux arm64 machine (for example a Raspberry
Pi) builds `cli-linux-arm64` and `addons-linux-arm64` the same way (the default there is `cli,addons`).

Before building there, check the signing: macOS `codesign --verify --deep --strict` and
`spctl -a -t exec -vv` on the `.app`, `xcrun stapler validate` on the `.dmg`; Windows
`Get-AuthenticodeSignature` must say `Valid` for `Bento-X.Y.Z-Setup.exe`. A dry run there (`build` without
`--release`) produces unsigned packages and can only be imported into a dry run.

Copy each machine's whole `dist/release/X.Y.Z/` folder to the Linux machine (any transport; `import` checks
every file against that folder's `SHA256SUMS`) and merge it:

```sh
scripts/release/bento-release import ~/incoming/mac-arm64/0.2.0 ~/incoming/mac-x64/0.2.0 ~/incoming/win-x64/0.2.0
```

`import` refuses a folder from another commit, version or mode, a failed component, a file that is not part
of the release, or a file that would replace a different one (`--replace` to accept). It then signs the new
desktop update manifests with `BENTO_UPDATE_SIGNING_KEY_FILE`, rewrites `SHA256SUMS` over every asset and signs
it again, so the merged release has one signed checksum list. `bento-release sign` repeats that last step.

### Building releases with the Rust engine

The desktop apps bundle the Python (PyInstaller) sidecar by default. To ship the Rust engine (`apps/engine`,
[Rust migration](../architecture/rust-migration.md)) instead, dispatch the release build with `engine=rust`:

```sh
gh workflow run release-build.yml --ref vX.Y.Z -f engine=rust
gh workflow run release-build.yml --ref main -f release=false -f engine=rust     # dry run first
gh workflow run desktop-native.yml --ref main -f engine=rust                     # packaged smoke test only
```

Only the desktop component changes: `bento-sidecar` is the Rust binary with libheif and libde265 next to it, and
`build-config.json` says `"engine": "rust"` (checked by `verify-artifacts.mjs`). The CLI, the addons, the SBOMs and
Android are built as usual, and everything after the workflow (download, `import`, signing, publishing) is the same.
How the native libraries are built and pinned is in
[CI](ci.md#desktop-builds-with-the-rust-engine). PDFium is not bundled yet, so a Rust-engine desktop skips PDF
previews and PDF text extraction.

On your own machines, set `BENTO_ENGINE=rust` and a libheif prefix before `bento-release build`:

```sh
scripts/build-libheif.sh --prefix ~/.cache/bento/libheif               # Linux and macOS; once per pin change
export BENTO_ENGINE=rust BENTO_LIBHEIF_PREFIX=~/.cache/bento/libheif
# Windows: vcpkg install libheif[core]:x64-windows, then BENTO_LIBHEIF_PREFIX=<vcpkg>/installed/x64-windows
scripts/release/bento-release build --release --for-import
```

On macOS also export `MACOSX_DEPLOYMENT_TARGET=12.0`. Signed local builds have not been tried with the Rust
engine yet: before shipping one, check that the bundled dylibs (macOS) and DLLs (Windows) come out signed. The
default stays `python` until the owner switches it.

### Publishing

```sh
scripts/release/bento-release publish                  # alias: bento-release --publish
scripts/release/bento-release publish --channel android
scripts/release/bento-release publish --allow-missing cli-linux-arm64     # knowingly ship without a target
```

It refuses dry-run output, a build from another commit or a dirty tree, failed components, a checksum or
signature that does not verify against the committed `allowed_signers`, missing targets (unless listed in
`--allow-missing`), unsigned update manifests, unknown files and unsigned or misplaced tags. Then it asks you to
type the version and, per release:

1. `git push origin refs/tags/<tag>`;
2. `gh release create <tag> --verify-tag --draft --notes-file notes/<tag>.md <assets…>`;
3. compares the draft's asset names and sizes with the local files;
4. publishes the draft: `--latest` for `vX.Y.Z`, `--latest=false` for `android-vX.Y.Z`.

A release that already exists is never modified. If a step fails, inspect the draft on GitHub, delete it if
it is wrong, and run `publish` again; the tag stays.

### After publishing

1. Open both release pages and check the asset list and the notes.
2. Verify from a clean folder as a user: download `SHA256SUMS`, `SHA256SUMS.sig` and one installer and follow
   [verify downloads](../user/en/verify-downloads.md).
3. Check that the **Site deploy** workflow (`site-deploy.yml`) ran for each published release and that
   [bentocloud.app](https://bentocloud.app) links the new files. It reads the file names and the APK SHA-256 values
   from the published releases (refusing an APK whose GitHub digest disagrees with `SHA256SUMS-android-X.Y.Z.txt`)
   and deploys, so nothing is copied by hand ([site](site.md#download-links)). If it failed, rerun it with
   `gh workflow run site-deploy.yml`. The committed `site.config.json` is only a fallback for local builds; refresh it
   with `npm --prefix apps/site run sync-release` when convenient.
4. Point the Arch recipe at the release: `packaging/arch/update-pkgbuild.sh X.Y.Z` downloads the release's
   `SHA256SUMS` and `SHA256SUMS.sig`, verifies the signature against `allowed_signers` and writes `pkgver` and the
   real SHA-256 of `Bento-linux-x64-X.Y.Z.tar.xz` into `packaging/arch/PKGBUILD` (pass the local release folder
   as a second argument to skip the download). Commit it, then copy it to the AUR `bento-desktop-bin` package.

### Smart search model mirror

The embedding model is not part of the product release: the app downloads it on demand from the pinned
Hugging Face URL, with a copy on a separate GitHub release as fallback (decision D3). That copy has its own
command, run once per model pin, not on every release:

```sh
scripts/release/bento-release models plan                                 # the mirror tags the manifest expects
scripts/release/bento-release models stage --source ~/Downloads/models    # verify size + SHA-256, add the license, sign SHA256SUMS
scripts/release/bento-release models publish                              # draft, inventory check, publish with --latest=false
```

Mirror releases are named `models-<name>-<revision[:8]>`, are never marked latest and are never replaced. The
full procedure, including bumping the model, is in [smart search](smart-search.md#the-model-mirror-d3).

## GitHub Actions

The repository is public, so GitHub Actions runs; every workflow is described in
[continuous integration](ci.md). What matters for releases:

- `ci.yml` must be green on the release commit of `main`. The local `--full` run is still required, because it
  adds the emulator journeys and records the evidence `build --release` checks.
- `release-build.yml` (manual, dispatched on a `v*` tag) builds every unsigned release component in parallel
  (`desktop-cli`, `addons`, `sbom-backend`, `android`) and stages the product assets to a Draft GitHub Release via
  `stage-draft` (see [Building on Windows and macOS](#building-on-windows-and-macos)). `desktop-native.yml` builds and
  smoke-tests unsigned packages on every platform, but its output is never released.
- **Signing keys never go into GitHub Actions of this public repository.** The release SSH key, the
  update-manifest key, the Android keystore and any Apple or Windows certificate stay on the maintainer's
  machine; `bento-release sign`, `import`, local `build --release`, and Android APK signing (`release.sh --sign-only`)
  run there.
- Nothing in Actions creates tags or publishes a release (`stage-draft` creates or replaces only a **Draft** release,
  and refuses to touch any published release).

A repository ruleset on `main` requires the `CI result` check and linear history: pull requests are
squash-merged, and maintainers may fast-forward a mechanical multi-commit pull request (admins can bypass the
ruleset for that push). See [local CI](local-ci.md#5-reaching-main).

## Verifying a release (maintainer)

```sh
scripts/release/bento-release verify ~/Downloads/bento-0.2.0      # folder with SHA256SUMS, .sig and downloads
```

It verifies `SHA256SUMS.sig` against `scripts/release/allowed_signers` and every file in the folder against
`SHA256SUMS`. The user-facing steps are in [verify downloads](../user/en/verify-downloads.md)
([español](../user/es/verificar-descargas.md)).

## Tests

`scripts/release/tests` (stdlib `unittest`, throwaway keys, a fake `gh` and a local bare remote; nothing reaches
GitHub) runs in `scripts/local-ci.sh --light` together with `version check` and `changelog check`:

```sh
cd scripts/release/tests && python3 -m unittest
```
