# How long the disk takes to force one small file out, over and over, on both of the runner's
# disks, and which programs use the processor meanwhile. Only for the evidence branch.
param([string]$Out)
$paths = @{ temp = (Join-Path $env:USERPROFILE 'AppData\Local\Temp\disk-probe.bin'); work = (Join-Path $PWD 'target\disk-probe.bin') }
$bytes = [byte[]]::new(4096)
$last = @{}
$next = Get-Date
while (-not (Test-Path "$Out.stop")) {
  foreach ($k in $paths.Keys) {
    $f = [IO.FileStream]::new($paths[$k], 'OpenOrCreate', 'Write', 'ReadWrite')
    $f.Write($bytes, 0, $bytes.Length)
    $w = [Diagnostics.Stopwatch]::StartNew()
    $f.Flush($true)
    $ms = $w.Elapsed.TotalMilliseconds
    $f.Dispose()
    "{0:HH:mm:ss.fff}`tflush`t{1}`t{2:F1}" -f (Get-Date).ToUniversalTime(), $k, $ms | Add-Content $Out
  }
  if ((Get-Date) -ge $next) {
    $next = (Get-Date).AddSeconds(5)
    $now = @{}
    $n = 0
    foreach ($p in Get-Process) {
      $n++
      $cpu = $p.CPU
      if ($cpu) { $now["$($p.Name)#$($p.Id)"] = $cpu }
    }
    $by = @{}
    foreach ($k in $now.Keys) {
      $d = $now[$k] - $(if ($last.ContainsKey($k)) { $last[$k] } else { 0 })
      $name = $k.Split('#')[0]
      $by[$name] = $d + $(if ($by.ContainsKey($name)) { $by[$name] } else { 0 })
    }
    $top = ($by.GetEnumerator() | Sort-Object Value -Descending | Select-Object -First 7 | ForEach-Object { '{0} {1:F1}' -f $_.Key, $_.Value }) -join ', '
    $ours = ($now.Keys | Where-Object { $_ -like 'rondun*' -or $_ -like 'git#*' }).Count
    "{0:HH:mm:ss.fff}`tcpu`t{1} processes, {2} of rondun and git`t{3}" -f (Get-Date).ToUniversalTime(), $n, $ours, $top | Add-Content $Out
    $last = $now
  }
  Start-Sleep -Milliseconds 150
}
