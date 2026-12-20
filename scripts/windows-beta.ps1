# Run after a native release build on a clean, disposable Windows runner.
param([Parameter(Mandatory)][string]$Target, [Parameter(Mandatory)][string]$Arch)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'Installer tests need a disposable runner' }
$version = (Get-Content Cargo.toml | Select-String '^version = "([0-9.]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$bin = "$PWD\target\$Target\release"
$root = "$PWD\target\beta"
$out = "$root\download\$version"
$cli = "$env:USERPROFILE\.rondun\bin\rondun.exe"
$app = "$env:LOCALAPPDATA\Programs\rondun\rondun-desktop.exe"
if ((Test-Path $app) -or (Test-Path $cli)) { throw 'Expected clean Windows profile' }
New-Item -Type Directory -Path $out | Out-Null
Set-Content "$root\download\latest" $version -Encoding ascii
$msi = "$out\rondun-$Target.msi"
$zip = "$out\rondun-$Target.zip"
Compress-Archive -Path "$bin\rondun.exe",LICENSE,README.md,NOTICE,THIRD-PARTY-NOTICES.md,TRADEMARKS.md -DestinationPath $zip
$hash = (Get-FileHash $zip).Hash.ToLowerInvariant()
Set-Content "$out\SHA256SUMS" "$hash  rondun-$Target.zip" -Encoding ascii
& "$env:RUNNER_TEMP\tools\wix.exe" build -arch $Arch -d "Version=$version" -d "Bin=$bin\rondun-desktop.exe" -d "Command=$bin\rondun.exe" -pdbtype none desktop\packaging\windows\rondun.wxs -o $msi

function Run-Msi($action) {
  $log = "$env:RUNNER_TEMP\msi-$action.log"
  $result = Start-Process msiexec.exe -ArgumentList "/$action `"$msi`" /qn /norestart /L*v `"$log`"" -Wait -PassThru
  if ($result.ExitCode -ne 0) {
    Get-Content $log -Tail 90
    throw "MSI $action failed with $($result.ExitCode)"
  }
}
function Verify-Command($path) {
  if ((Get-FileHash $path).Hash -ne (Get-FileHash "$bin\rondun.exe").Hash) { throw "Wrong CLI at $path" }
  if ((& $path --version) -ne "rondun $version") { throw 'Unexpected version' }
}

New-Item -Type Directory "$PWD\target\packages" | Out-Null
Copy-Item -Path $zip,$msi -Destination "$PWD\target\packages"
Set-Content "$PWD\target\packages\$Target.version" $version -Encoding ascii

Run-Msi i
Verify-Command $cli
if ((Get-FileHash $app).Hash -ne (Get-FileHash "$bin\rondun-desktop.exe").Hash) { throw 'Wrong app' }
$process = Start-Process $app -PassThru
try {
  Start-Sleep 12
  if ($process.HasExited) { throw "Desktop exited with $($process.ExitCode)" }
  if (!(Get-Process rondun -ErrorAction SilentlyContinue)) { throw 'Core did not start' }
} finally {
  Get-Process rondun-desktop,rondun -ErrorAction SilentlyContinue | Stop-Process -Force
}
Run-Msi x
if ((Test-Path $app) -or (Test-Path $cli)) { throw 'Uninstall left installed programs' }

$env:RONDUN_DOWNLOAD_BASE = 'http://127.0.0.1:8776'
$server = Start-Process python -ArgumentList '-m http.server 8776 --bind 127.0.0.1' -WorkingDirectory $root -PassThru
try {
  Start-Sleep 2
  foreach ($shell in 'powershell.exe','pwsh.exe') {
    & $shell -NoProfile -File scripts/test-install.ps1
    & $shell -NoProfile -File scripts/install.ps1
    Verify-Command $cli
  }
} finally {
  Stop-Process -Id $server.Id
}
