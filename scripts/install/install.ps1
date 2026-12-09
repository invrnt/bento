# Installs the standalone `bento` CLI (the Rust `bento.exe` and the DLLs it bundles) for the current Windows user.
#
#   irm https://raw.githubusercontent.com/invrnt/bento/main/scripts/install/install.ps1 | iex
#
# Environment:
#   BENTO_CLI_VERSION   version to install (e.g. 0.1.0); default: the latest Bento release (`vX.Y.Z`)
#   BENTO_CLI_BASE_URL  where the release assets live; default:
#                       https://github.com/invrnt/bento/releases/download/v<version>
#   BENTO_INSTALL_DIR   default: %LOCALAPPDATA%\Bento CLI
#   BENTO_ALLOWED_SIGNERS  an allowed_signers file to check SHA256SUMS.sig against instead of the
#                       built-in release key (for signed dry-run builds)
#
# Before anything is installed, SHA256SUMS.sig is checked against the Bento release key (with the OpenSSH
# ssh-keygen that Windows 10 and 11 ship; skipped with a note when it is missing or older than 8.1) and the
# archive's SHA-256 against SHA256SUMS. No administrator rights needed.
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$Repository = "invrnt/bento"

function Fail([string] $Message) {
  # `throw`, not `exit`: under `irm | iex` exit would close the person's PowerShell window.
  throw "bento install: $Message"
}

function Get-Download([string] $Url, [string] $Destination) {
  Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile $Destination
}

# Public key that signs SHA256SUMS: a copy of scripts/release/allowed_signers (kept equal by
# scripts/release/test/installers.test.ts).
$ReleaseAllowedSigners = 'bento-release namespaces="bento-release" ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFwT4ABdIP8Z/c0yscumdxT8wh2DI9i4YUgpYXf8UJyp'

function Invoke-SshKeygen([string] $Exe, [string[]] $Arguments, [string] $StdIn, [string] $Work) {
  # Start-Process is the only built-in way to feed a file to stdin; it joins arguments unquoted, so quote them.
  $quoted = $Arguments | ForEach-Object { if ($_ -match '[\s"]') { '"' + $_ + '"' } else { $_ } }
  $out = Join-Path $Work "ssh-keygen.out"
  $err = Join-Path $Work "ssh-keygen.err"
  $process = Start-Process -FilePath $Exe -ArgumentList $quoted -RedirectStandardInput $StdIn `
    -RedirectStandardOutput $out -RedirectStandardError $err -NoNewWindow -Wait -PassThru
  $text = ((Get-Content -Raw $out -ErrorAction SilentlyContinue) + (Get-Content -Raw $err -ErrorAction SilentlyContinue))
  return @{ ExitCode = $process.ExitCode; Output = "$text".Trim() }
}

function Find-SshKeygen([string] $Work) {
  # OpenSSH 8.1+ knows `-Y verify` (this probe only complains about missing arguments); older ones reject -Y.
  $command = Get-Command ssh-keygen -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
  if (-not $command) { return $null }
  $empty = Join-Path $Work "empty"
  [IO.File]::WriteAllText($empty, "")
  $probe = Invoke-SshKeygen $command.Source @("-Y", "verify") $empty $Work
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
  ) $Sums $Work
  if ($result.ExitCode -ne 0) {
    Fail "SHA256SUMS is not signed by the Bento release key ($($result.Output)); nothing was installed"
  }
}

$arch = switch ($env:PROCESSOR_ARCHITECTURE) {
  "AMD64" { "x64" }
  "ARM64" { "x64" } # Windows on Arm runs the x64 build through emulation.
  default { Fail "unsupported processor $($env:PROCESSOR_ARCHITECTURE)" }
}

$work = Join-Path ([IO.Path]::GetTempPath()) ("bento-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $work | Out-Null
try {
  $version = $env:BENTO_CLI_VERSION
  $baseUrl = $env:BENTO_CLI_BASE_URL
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
      if ($latest.tag_name -notmatch '^v[0-9]') { Fail "no Bento release found; set BENTO_CLI_VERSION" }
      $version = $latest.tag_name.Substring(1)
    }
    $baseUrl = "https://github.com/$Repository/releases/download/v$($version.TrimStart('v'))"
  }
  $version = $version.TrimStart("v")
  if ($version -notmatch '^[0-9A-Za-z.+-]+$') { Fail "invalid version '$version'" }

  $asset = "bento-cli-$version-windows-$arch.zip"
  Write-Host "Downloading Bento CLI $version (windows-$arch)..."
  $archive = Join-Path $work $asset
  $sums = Join-Path $work "SHA256SUMS"
  Get-Download "$baseUrl/$asset" $archive
  Get-Download "$baseUrl/SHA256SUMS" $sums
  Confirm-Signature $baseUrl $sums $work

  $expected = $null
  foreach ($line in Get-Content $sums) {
    $parts = $line -split '\s+', 2
    if ($parts.Count -eq 2 -and $parts[1].TrimStart("*") -eq $asset) { $expected = $parts[0].ToLowerInvariant(); break }
  }
  if (-not $expected) { Fail "$asset is not listed in SHA256SUMS" }
  $actual = (Get-FileHash -Algorithm SHA256 -Path $archive).Hash.ToLowerInvariant()
  if ($expected -ne $actual) { Fail "checksum mismatch for $asset; nothing was installed" }

  $extract = Join-Path $work "extract"
  Expand-Archive -Path $archive -DestinationPath $extract
  if (-not (Test-Path (Join-Path $extract "bento\bento.exe"))) { Fail "unexpected archive layout (bento\bento.exe missing)" }

  $installDir = if ($env:BENTO_INSTALL_DIR) { $env:BENTO_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "Bento CLI" }
  $appDir = Join-Path $installDir "app"
  New-Item -ItemType Directory -Force -Path $installDir | Out-Null
  if (Test-Path $appDir) { Remove-Item -Recurse -Force $appDir }
  Move-Item (Join-Path $extract "bento") $appDir

  $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
  $entries = @($userPath -split ";" | Where-Object { $_ })
  if ($entries -notcontains $appDir) {
    [Environment]::SetEnvironmentVariable("Path", (($entries + $appDir) -join ";"), "User")
    Write-Host "Added $appDir to your PATH (open a new terminal to use it)."
  }
  $env:Path = "$appDir;$env:Path"

  Write-Host "Bento CLI $version installed: $appDir\bento.exe"
  Write-Host ""
  Write-Host "Next step:  bento setup"
} finally {
  Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
