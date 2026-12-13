# Tests install.ps1's rename steps (Complete-AgentSyncUpdate) from each state a crashed run can
# leave, in a temporary folder. Runs in PowerShell 7 on any system, and in Windows PowerShell:
#
#   pwsh -NoProfile -File scripts/test-install.ps1
#
# It loads install.ps1's functions without running the install.

Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'

$source = Get-Content -Raw (Join-Path $PSScriptRoot 'install.ps1')
# Everything but the last line, which runs the install.
$functions = $source.Substring(0, $source.TrimEnd().LastIndexOf("`n"))
. ([scriptblock]::Create($functions))

$failures = 0
function Check([string]$Name, [bool]$Ok) {
  if ($Ok) { Write-Host "test-install.ps1: ok: $Name" }
  else { Write-Host "test-install.ps1: FAIL: $Name"; $script:failures++ }
}

function New-Bin {
  $d = Join-Path ([IO.Path]::GetTempPath()) ("agent-sync-test-" + [Guid]::NewGuid().ToString('N'))
  New-Item -ItemType Directory -Path $d | Out-Null
  return $d
}

function Names([string]$Bin) {
  return (@(Get-ChildItem -Path $Bin -File | ForEach-Object { $_.Name } | Sort-Object) -join ',')
}

# placed: the new file and its stamp; the old command is replaced.
$bin = New-Bin
Set-Content (Join-Path $bin 'agent-sync.exe') 'old'
Set-Content (Join-Path $bin 'agent-sync.new.exe') 'new'
Set-Content (Join-Path $bin 'update-1.2.3.stamp') '1.2.3'
Complete-AgentSyncUpdate -Bin $bin
Check 'a verified new file replaces the command' ((Get-Content (Join-Path $bin 'agent-sync.exe')) -eq 'new')
Check 'the stamp and the old copy are gone' ((Names $bin) -eq 'agent-sync.exe')
Remove-Item -Recurse -Force $bin

# A crash between the two renames: no command, the new file and its stamp.
$bin = New-Bin
Set-Content (Join-Path $bin 'agent-sync.new.exe') 'new'
Set-Content (Join-Path $bin 'update-1.2.3.stamp') '1.2.3'
Set-Content (Join-Path $bin 'agent-sync.old-1.exe') 'old'
Complete-AgentSyncUpdate -Bin $bin
Check 'a crash between the renames is finished' ((Get-Content (Join-Path $bin 'agent-sync.exe')) -eq 'new')
Check 'nothing else is left' ((Names $bin) -eq 'agent-sync.exe')
Remove-Item -Recurse -Force $bin

# A crash before the stamp: the new file was never verified.
$bin = New-Bin
Set-Content (Join-Path $bin 'agent-sync.exe') 'old'
Set-Content (Join-Path $bin 'agent-sync.new.exe') 'unverified'
Set-Content (Join-Path $bin 'agent-sync.part-abc.exe') 'half'
Complete-AgentSyncUpdate -Bin $bin
Check 'an unverified new file is deleted, the command stays' ((Get-Content (Join-Path $bin 'agent-sync.exe')) -eq 'old')
Check 'half copies are gone' ((Names $bin) -eq 'agent-sync.exe')
Remove-Item -Recurse -Force $bin

# Done but the stamp stayed: only the stamp goes.
$bin = New-Bin
Set-Content (Join-Path $bin 'agent-sync.exe') 'new'
Set-Content (Join-Path $bin 'update-1.2.3.stamp') '1.2.3'
Complete-AgentSyncUpdate -Bin $bin
Check 'a leftover stamp is removed' ((Names $bin) -eq 'agent-sync.exe')
Check 'and the command is untouched' ((Get-Content (Join-Path $bin 'agent-sync.exe')) -eq 'new')
Remove-Item -Recurse -Force $bin

# Nothing to do.
$bin = New-Bin
Complete-AgentSyncUpdate -Bin $bin
Check 'an empty folder stays empty' ((Names $bin) -eq '')
Remove-Item -Recurse -Force $bin

if ($failures -gt 0) { exit 1 }
