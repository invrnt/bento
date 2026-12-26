# Verify your downloads

Before installing Bento you can check two things: that the file you downloaded is exactly the one we
published, and that we signed the list of files. It takes a couple of minutes and you don't need to install
anything: the tools come with Windows 10 and 11, macOS and Linux.

Español: [Verificar tus descargas](../es/verificar-descargas.md).

## What each release contains

On the [releases page](https://github.com/invrnt/bento/releases), each release includes, besides the
installers:

- `SHA256SUMS`: the SHA-256 fingerprint of every file in that release.
- `SHA256SUMS.sig`: the signature of that list, made with the Bento release key.

The public key that checks the signature is not in the release but in Bento's repository:
[`allowed_signers`](https://github.com/invrnt/bento/blob/main/scripts/release/allowed_signers). That way, if
someone changed the files of a release, they could not change the key as well.

Android releases are separate (they start with `android-v`) and have their own `SHA256SUMS`.

## 1. Download the files

Into one folder (for example, Downloads), save:

1. the installer you want, for example `Bento-0.6.0-Setup.exe`, `Bento-0.6.0-arm64.dmg` or
   `bento-desktop_0.6.0_amd64.deb`;
2. `SHA256SUMS` and `SHA256SUMS.sig` from the same release;
3. the key file: open
   [this link](https://raw.githubusercontent.com/invrnt/bento/main/scripts/release/allowed_signers) and save it
   as `allowed_signers` (no extension).

## 2. Check the signature

Open a terminal in that folder (on Windows, PowerShell; on macOS, Terminal) and run:

**macOS and Linux**

```sh
ssh-keygen -Y verify -f allowed_signers -I bento-release -n bento-release -s SHA256SUMS.sig < SHA256SUMS
```

**Windows (PowerShell)**

```powershell
cmd /c "ssh-keygen -Y verify -f allowed_signers -I bento-release -n bento-release -s SHA256SUMS.sig < SHA256SUMS"
```

It must say `Good "bento-release" signature`. If it says anything else, or an error, **don't install** and let
us know.

## 3. Check your file

**Linux**

```sh
sha256sum --check --ignore-missing SHA256SUMS
```

**macOS**

```sh
shasum -a 256 --check --ignore-missing SHA256SUMS
```

Every file you downloaded must show `OK`.

**Windows (PowerShell)**

```powershell
(Get-FileHash .\Bento-0.6.0-Setup.exe -Algorithm SHA256).Hash.ToLower()
Select-String -Path SHA256SUMS -Pattern "Bento-0.6.0-Setup.exe"
```

Both lines must show the same 64-character fingerprint.

## Platform signatures and the first launch

The Android APK also carries its platform's signature. The Windows and macOS packages don't yet: they are built
on GitHub-hosted runners with build-provenance attestations, but Bento has no Windows or Apple code-signing
certificate yet. That makes the signed `SHA256SUMS` above the way to check them, so don't skip it.

- **Windows:** the installer has no digital signature, so SmartScreen may show "Windows protected your PC".
  After checking the SHA-256, choose **More info** › **Run anyway**.
- **macOS:** Bento is not signed or notarized by Apple, so Gatekeeper blocks the first launch. After checking the
  SHA-256 and moving Bento to Applications, run `xattr -dr com.apple.quarantine /Applications/Bento.app` in
  Terminal, or use System Settings › Privacy & Security › **Open Anyway** when macOS offers it. Until the app is
  signed, updates on macOS are manual: download the new `.dmg` from the releases page.
- **Android:** the APK is signed; its certificate fingerprint is the one Bento's site publishes in
  `/.well-known/assetlinks.json`. Bento only updates itself from inside the app if the new version is signed
  with the same certificate.

Installed with the one-line installers (`irm https://bentocloud.app/install.ps1 | iex` on Windows,
`curl -fsSL https://bentocloud.app/install.sh | sh` on macOS and Linux), the desktop app doesn't trigger those
warnings: a download made by PowerShell or `curl` is not marked as coming from the internet, and the script does the
checks below before it installs anything. On Windows 11 with Smart App Control turned on, Windows may still block an
unsigned app; that ends when Bento is code-signed.

On macOS, the `bento` command-line tool installed with `curl … | sh` is not stopped by Gatekeeper. If you download
it with a browser instead, remove the quarantine attribute the same way (`xattr -d com.apple.quarantine` on the
file) before running it.

Where Bento updates itself, it does these checks for you: it verifies a signature of its own before downloading
anything. The `curl … | sh` and `irm … | iex` installers (`install.sh`, `install-desktop.sh`, `install.ps1`, `install-desktop.ps1`) also
do steps 2 and 3 for you: they carry the release key, check `SHA256SUMS.sig` and stop without installing anything
if it is missing or doesn't verify. Only where `ssh-keygen` is missing or older than OpenSSH 8.1 do they skip the
signature, say so in one line and check just the SHA-256.

## If something doesn't match

Don't install the file. Delete it, download it again only from
[github.com/invrnt/bento/releases](https://github.com/invrnt/bento/releases) and repeat the steps. If it still
doesn't match, it may be a security problem: report it privately as explained in the
[security policy](https://github.com/invrnt/bento/blob/main/SECURITY.md).
