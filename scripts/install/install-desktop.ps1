# Installs Bento Desktop for the current Windows user. No administrator rights needed.
#
#   irm https://bentocloud.app/install.ps1 | iex
#
# What it does, in order (read it before you run it; it is short):
#   1. Finds the latest Bento release on GitHub (or the version you ask for).
#   2. Downloads SHA256SUMS and SHA256SUMS.sig and checks the signature against the Bento release key embedded
#      below, with the OpenSSH ssh-keygen that Windows 10 and 11 ship. If ssh-keygen is missing or older than 8.1,
#      it says so and checks only the SHA-256.
#   3. Downloads Bento-<version>-Setup.exe and compares its SHA-256 with the signed SHA256SUMS. Any mismatch stops
#      it before anything runs.
#   4. Runs that Setup.exe, which installs Bento in %LOCALAPPDATA%\bento for your user, adds it to Start and opens it.
#
# Why a command and not only the .exe: the installer is not code-signed yet (the certificate is pending, see
# CODE_SIGNING.md). A browser download of an unsigned .exe makes SmartScreen warn about every new release; this
# script does the same checks you would do by hand, and stops instead of asking you to click through a warning.
#
# Environment:
#   BENTO_DESKTOP_VERSION   version to install (e.g. 0.3.0); default: the latest Bento release (`vX.Y.Z`)
#   BENTO_DESKTOP_BASE_URL  where the release assets live; default:
#                           https://github.com/invrnt/bento/releases/download/v<version>
#   BENTO_ALLOWED_SIGNERS   an allowed_signers file to check SHA256SUMS.sig against instead of the built-in
#                           release key (for signed dry-run builds)
#
# Uninstall: Settings > Apps > Installed apps > Bento > Uninstall. Your library stays in your Telegram and your
# settings in %APPDATA%\Bento.

# Everything runs in its own scope so that `irm | iex` leaves no functions or settings behind in your session.
& {
  $ErrorActionPreference = "Stop"
  $ProgressPreference = "SilentlyContinue" # Windows PowerShell 5.1 downloads many times slower with a progress bar.
  Set-StrictMode -Version Latest
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

  $Repository = "invrnt/bento"

  function Fail([string] $Message) {
    # `throw`, not `exit`: under `irm | iex` exit would close the person's PowerShell window.
    throw "bento desktop install: $Message"
  }

  function Get-Download([string] $Url, [string] $Destination) {
    Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile $Destination
  }

  # Public key that signs SHA256SUMS: a copy of scripts/release/allowed_signers (kept equal by
  # scripts/release/test/installers.test.ts).
$ReleaseAllowedSigners = 'bento-release namespaces="bento-release" ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFwT4ABdIP8Z/c0yscumdxT8wh2DI9i4YUgpYXf8UJyp'

  function Invoke-SshKeygen([string] $Exe, [string[]] $Arguments, [string] $StdIn) {
    # Feed the file to stdin byte for byte: ssh-keygen verifies a signature over exactly those bytes.
    $info = New-Object Diagnostics.ProcessStartInfo
    $info.FileName = $Exe
    $info.Arguments = ($Arguments | ForEach-Object { if ($_ -match '[\s"]') { '"' + $_ + '"' } else { $_ } }) -join " "
    $info.UseShellExecute = $false
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $process = [Diagnostics.Process]::Start($info)
    $out = $process.StandardOutput.ReadToEndAsync()
    $err = $process.StandardError.ReadToEndAsync()
    $bytes = [IO.File]::ReadAllBytes($StdIn)
    $process.StandardInput.BaseStream.Write($bytes, 0, $bytes.Length)
    $process.StandardInput.Close()
    $process.WaitForExit()
    return @{ ExitCode = $process.ExitCode; Output = ($out.Result + $err.Result).Trim() }
  }

  function Find-SshKeygen([string] $Work) {
    # OpenSSH 8.1+ knows `-Y verify` (this probe only complains about missing arguments); older ones reject -Y.
    $command = Get-Command ssh-keygen -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $command) { return $null }
    $empty = Join-Path $Work "empty"
    [IO.File]::WriteAllText($empty, "")
    $probe = Invoke-SshKeygen $command.Source @("-Y", "verify") $empty
    if ($probe.Output -match 'option|usage:') { return $null }
    return $command.Source
  }

  function Confirm-Signature([string] $BaseUrl, [string] $Sums, [string] $Work) {
    $sshKeygen = Find-SshKeygen $Work
    if (-not $sshKeygen) {
      Write-Host "Note: ssh-keygen with -Y verify (OpenSSH 8.1+) is not available, so the release signature was not checked."
      return
    }
    $signature = Join-Path $Work "SHA256SUMS.sig"
    try { Get-Download "$BaseUrl/SHA256SUMS.sig" $signature } catch {
      Fail "could not download $BaseUrl/SHA256SUMS.sig; nothing was installed"
    }
    if ($env:BENTO_ALLOWED_SIGNERS) {
      $signers = $env:BENTO_ALLOWED_SIGNERS
      if (-not (Test-Path -PathType Leaf $signers)) { Fail "BENTO_ALLOWED_SIGNERS file not found: $signers" }
    } else {
      $signers = Join-Path $Work "allowed_signers"
      [IO.File]::WriteAllText($signers, $ReleaseAllowedSigners + "`n", [Text.Encoding]::ASCII)
    }
    $result = Invoke-SshKeygen $sshKeygen @(
      "-Y", "verify", "-f", $signers, "-I", "bento-release", "-n", "bento-release", "-s", $signature
    ) $Sums
    if ($result.ExitCode -ne 0) {
      Fail "SHA256SUMS is not signed by the Bento release key ($($result.Output)); nothing was installed"
    }
    Write-Host "Release signature OK (Bento release key)."
  }

  # Windows on Arm runs the x64 build through emulation, like the .exe from the releases page.
  if ($env:PROCESSOR_ARCHITECTURE -and $env:PROCESSOR_ARCHITECTURE -notin @("AMD64", "ARM64")) {
    Fail "unsupported processor $($env:PROCESSOR_ARCHITECTURE); Bento Desktop needs 64-bit Windows"
  }

  $work = Join-Path ([IO.Path]::GetTempPath()) ("bento-desktop-install-" + [Guid]::NewGuid().ToString("N"))
  New-Item -ItemType Directory -Path $work | Out-Null
  try {
    $version = $env:BENTO_DESKTOP_VERSION
    $baseUrl = $env:BENTO_DESKTOP_BASE_URL
    if ($baseUrl) {
      $baseUrl = $baseUrl.TrimEnd("/")
      if (-not $version) {
        $versionFile = Join-Path $work "VERSION"
        Get-Download "$baseUrl/VERSION" $versionFile
        $version = (Get-Content -Raw $versionFile).Trim()
      }
    } else {
      if (-not $version) {
        # releases/latest is the product release; Android releases are published with --latest=false.
        $latest = Invoke-RestMethod -UseBasicParsing -Uri "https://api.github.com/repos/$Repository/releases/latest"
        if ($latest.tag_name -notmatch '^v[0-9]') { Fail "no Bento release found; set BENTO_DESKTOP_VERSION" }
        $version = $latest.tag_name.Substring(1)
      }
      $baseUrl = "https://github.com/$Repository/releases/download/v$($version.TrimStart('v'))"
    }
    $version = $version.TrimStart("v")
    if ($version -notmatch '^[0-9A-Za-z.+-]+$') { Fail "invalid version '$version'" }

    $asset = "Bento-$version-Setup.exe"
    $sums = Join-Path $work "SHA256SUMS"
    try { Get-Download "$baseUrl/SHA256SUMS" $sums } catch { Fail "could not download $baseUrl/SHA256SUMS" }
    Confirm-Signature $baseUrl $sums $work

    $expected = $null
    foreach ($line in Get-Content $sums) {
      $parts = $line -split '\s+', 2
      if ($parts.Count -eq 2 -and $parts[1].TrimStart("*") -eq $asset) { $expected = $parts[0].ToLowerInvariant(); break }
    }
    if (-not $expected) { Fail "$asset is not listed in SHA256SUMS" }

    Write-Host "Downloading Bento $version for Windows..."
    $setup = Join-Path $work $asset
    try { Get-Download "$baseUrl/$asset" $setup } catch { Fail "could not download $baseUrl/$asset" }
    $actual = (Get-FileHash -Algorithm SHA256 -Path $setup).Hash.ToLowerInvariant()
    if ($expected -ne $actual) { Fail "SHA-256 mismatch for $asset; nothing was installed" }
    Write-Host "SHA-256 OK ($actual)."

    if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
      Fail "verified $asset, but it only runs on Windows; nothing was installed"
    }
    Write-Host "Installing Bento $version for your user (no administrator rights needed)..."
    $process = Start-Process -FilePath $setup -Wait -PassThru
    if ($process.ExitCode -ne 0) {
      Fail "the installer exited with code $($process.ExitCode); see %LOCALAPPDATA%\SquirrelTemp\SquirrelSetup.log"
    }

    Write-Host ""
    Write-Host "Bento $version is installed and opening. Next time, find it in Start."
    Write-Host "It updates itself from inside the app; you don't need to run this command again."
  } finally {
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
  }
}
