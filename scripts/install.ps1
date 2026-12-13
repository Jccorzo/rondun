# Installs the rondun command on Windows, in Windows PowerShell 5.1 or PowerShell 7:
#
#   irm https://<domain>/install.ps1 | iex
#   $env:RONDUN_VERSION = '1.2.3'; irm https://<domain>/install.ps1 | iex
#
# It puts one file, %USERPROFILE%\.rondun\bin\rondun.exe, in place and changes nothing
# else: not PATH, not the registry. Steps:
#
# 1. Pick the build for this machine: x86_64 or arm64.
# 2. Read the newest version (or take RONDUN_VERSION), from the product's domain, else from
#    GitHub Releases, the second copy.
# 3. Download the zip and SHA256SUMS from that same place, and refuse the zip unless its SHA-256
#    matches.
# 4. Replace the command. A running .exe can't be overwritten or deleted, but it can be renamed,
#    so the update is three renames, with a stamp file keyed by the version as its state:
#
#      placed   rondun.new.exe is verified and update-<version>.stamp says so
#      swapped  rondun.exe was renamed to rondun.old-<n>.exe and the new file moved in
#      done     the stamp is gone; old copies are deleted when nothing runs them any more
#
#    Every run first finishes what a crashed run left (Complete-RondunUpdate): a new file with
#    its stamp is moved in; a new file without a stamp was never verified and is deleted. A hook
#    that starts in the instant between the two renames finds no program and the tool goes on
#    without it; that one event is lost.
#
# Environment: RONDUN_VERSION, RONDUN_HOME (default %USERPROFILE%\.rondun),
# RONDUN_DOWNLOAD_BASE and RONDUN_GITHUB_REPOSITORY (a mirror, or a test server).

function Install-Rondun {
  [CmdletBinding()]
  param(
    [string]$Version = $env:RONDUN_VERSION
  )

  Set-StrictMode -Version 2
  $ErrorActionPreference = 'Stop'
  $ProgressPreference = 'SilentlyContinue'

  # Filled from crates/release/src/release.conf by release.yml when it publishes this file.
  $DownloadBase = '@DOWNLOAD_BASE@'
  $GitHubRepository = '@GITHUB_REPOSITORY@'
  if ($env:RONDUN_DOWNLOAD_BASE) { $DownloadBase = $env:RONDUN_DOWNLOAD_BASE }
  if ($null -ne $env:RONDUN_GITHUB_REPOSITORY) { $GitHubRepository = $env:RONDUN_GITHUB_REPOSITORY }
  if ($DownloadBase.StartsWith('@') -or $DownloadBase -match '\.invalid(/|$)') { $DownloadBase = '' }
  if ($GitHubRepository.StartsWith('@')) { $GitHubRepository = '' }
  if (-not $DownloadBase -and -not $GitHubRepository) {
    throw "This copy of install.ps1 wasn't filled in by a release; use the one on the product's site or on GitHub Releases."
  }
  $DownloadBase = $DownloadBase.TrimEnd('/')

  # Windows PowerShell 5.1 may not offer TLS 1.2 by default.
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

  # 1. The build.
  $arch = $null
  try {
    $arch = [string][System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture
  } catch {
    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
  }
  switch -Regex ($arch) {
    '^(X64|AMD64)$' { $target = 'x86_64-pc-windows-msvc' }
    '^(Arm64|ARM64)$' { $target = 'aarch64-pc-windows-msvc' }
    default { throw "No build for $arch; builds exist for x86_64 and arm64." }
  }
  $archive = "rondun-$target.zip"

  function Get-Url([string]$Url, [string]$OutFile) {
    $uri = [Uri]$Url
    $local = $uri.Host -eq '127.0.0.1' -or $uri.Host -eq 'localhost'
    if ($uri.Scheme -ne 'https' -and -not $local) { throw "Refusing ${Url}: HTTPS only." }
    Invoke-WebRequest -Uri $Url -OutFile $OutFile -UseBasicParsing -TimeoutSec 60
  }

  $homeDir = if ($env:RONDUN_HOME) { $env:RONDUN_HOME } else { Join-Path $env:USERPROFILE '.rondun' }
  $bin = Join-Path $homeDir 'bin'
  $exe = Join-Path $bin 'rondun.exe'
  $new = Join-Path $bin 'rondun.new.exe'

  $tmp = Join-Path ([IO.Path]::GetTempPath()) ("rondun-" + [Guid]::NewGuid().ToString('N'))
  New-Item -ItemType Directory -Path $tmp | Out-Null
  try {
    # Each place: the URL of its newest version, and a version's folder with VERSION in it.
    $places = @()
    if ($DownloadBase) { $places += , @("$DownloadBase/download/latest", "$DownloadBase/download/VERSION") }
    if ($GitHubRepository) {
      $places += , @("https://github.com/$GitHubRepository/releases/latest/download/latest",
        "https://github.com/$GitHubRepository/releases/download/vVERSION")
    }

    # 2 and 3, from the first place that has everything.
    $installedFrom = $null
    $zip = Join-Path $tmp $archive
    foreach ($place in $places) {
      $want = $Version
      if (-not $want) {
        try { Get-Url $place[0] (Join-Path $tmp 'latest') } catch { Write-Warning "No answer from $($place[0])"; continue }
        $want = (Get-Content -Raw (Join-Path $tmp 'latest')).Trim()
      }
      if ($want -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') { Write-Warning "'$want' is not a version"; continue }
      $url = $place[1].Replace('VERSION', $want)
      $sums = Join-Path $tmp 'SHA256SUMS'
      try { Get-Url "$url/SHA256SUMS" $sums } catch { Write-Warning "No SHA256SUMS at $url"; continue }
      $expected = $null
      foreach ($line in Get-Content $sums) {
        $parts = $line -split '\s+', 2
        if ($parts.Count -eq 2 -and ($parts[1] -eq $archive -or $parts[1] -eq "*$archive" -or $parts[1] -eq "./$archive")) {
          $expected = $parts[0].ToLowerInvariant()
          break
        }
      }
      if (-not $expected) { Write-Warning "$url/SHA256SUMS has no line for $archive"; continue }
      try { Get-Url "$url/$archive" $zip } catch { Write-Warning "Can't download $url/$archive"; continue }
      $actual = (Get-FileHash -Algorithm SHA256 -Path $zip).Hash.ToLowerInvariant()
      if ($actual -ne $expected) {
        throw "$archive from $url doesn't match its SHA-256 (got $actual, want $expected); nothing was installed."
      }
      $Version = $want
      $installedFrom = $url
      break
    }
    if (-not $installedFrom) { throw "Couldn't download rondun $Version; nothing was installed." }

    $unpacked = Join-Path $tmp 'x'
    Expand-Archive -Path $zip -DestinationPath $unpacked
    $found = Get-ChildItem -Path $unpacked -Recurse -File -Filter 'rondun.exe' | Select-Object -First 1
    if (-not $found) { throw "$archive holds no rondun.exe; nothing was installed." }

    New-Item -ItemType Directory -Force -Path $bin | Out-Null
    # Finish what an earlier run left before starting this one.
    Complete-RondunUpdate -Bin $bin

    # placed: write beside the target, check it runs, then the stamp says it is verified.
    $part = Join-Path $bin ("rondun.part-" + [Guid]::NewGuid().ToString('N') + '.exe')
    Copy-Item -Path $found.FullName -Destination $part
    & $part --version *> $null
    if ($LASTEXITCODE -ne 0) {
      Remove-Item -Force $part
      throw "The downloaded rondun.exe doesn't run here; nothing was installed."
    }
    Move-Item -Force -Path $part -Destination $new
    Set-Content -Path (Join-Path $bin "update-$Version.stamp") -Value $Version -Encoding ASCII

    # swapped, then done.
    Complete-RondunUpdate -Bin $bin

    Write-Host "Installed rondun $Version in $exe (from $installedFrom)."
    $pathParts = ($env:Path -split ';') | ForEach-Object { $_.TrimEnd('\') }
    if ($pathParts -notcontains $bin.TrimEnd('\')) {
      Write-Host "To type it as rondun, add $bin to your PATH:"
      Write-Host "  [Environment]::SetEnvironmentVariable('Path', `"$bin;`" + [Environment]::GetEnvironmentVariable('Path', 'User'), 'User')"
    }
  } finally {
    Remove-Item -Recurse -Force -Path $tmp -ErrorAction SilentlyContinue
  }
}

# Moves a verified rondun.new.exe into place with the rename dance, from whatever step a
# crashed run stopped at, and deletes old copies nothing runs any more. Safe to run any time.
function Complete-RondunUpdate {
  param([Parameter(Mandatory = $true)][string]$Bin)

  $exe = Join-Path $Bin 'rondun.exe'
  $new = Join-Path $Bin 'rondun.new.exe'
  $stamps = @(Get-ChildItem -Path $Bin -Filter 'update-*.stamp' -File -ErrorAction SilentlyContinue)

  if (Test-Path -LiteralPath $new) {
    if ($stamps.Count -eq 0) {
      # Never verified: a crash before the stamp was written.
      Remove-Item -Force -LiteralPath $new
    } else {
      if (Test-Path -LiteralPath $exe) {
        $old = Join-Path $Bin ("rondun.old-" + [DateTime]::UtcNow.Ticks + '.exe')
        Move-Item -LiteralPath $exe -Destination $old
      }
      Move-Item -LiteralPath $new -Destination $exe
    }
  }
  # The new file is in place (or there was none): the stamps are done.
  foreach ($stamp in $stamps) { Remove-Item -Force -LiteralPath $stamp.FullName }
  # Half-copied files of a crashed run, and old copies; one still running stays for next time.
  Get-ChildItem -Path $Bin -File -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -like 'rondun.part-*.exe' -or $_.Name -like 'rondun.old-*.exe' } |
    ForEach-Object { Remove-Item -Force -LiteralPath $_.FullName -ErrorAction SilentlyContinue }
}

Install-Rondun
