# Runs the built installer silently, checks the service it sets up, then uninstalls it.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$setup = Get-ChildItem (Join-Path $root 'target/release/bundle/nsis') -Filter '*-setup.exe' | Select-Object -First 1
if (-not $setup) { throw 'no installer was built' }
Write-Host "installer: $($setup.Name) ($([math]::Round($setup.Length / 1MB, 1)) MB)"
$p = Start-Process $setup.FullName -ArgumentList '/S' -Wait -PassThru
if ($p.ExitCode -ne 0) { throw "installer exited $($p.ExitCode)" }
$dir = Join-Path $env:ProgramFiles 'Knit Spool'
foreach ($f in 'knit-spool-tray.exe', 'knit-spool-service.exe', 'runtime/bin/java.exe', 'runtime/legal/java.base/LICENSE', 'licenses/LICENSE.txt', 'licenses/THIRD-PARTY-NOTICES.txt') {
  if (-not (Test-Path (Join-Path $dir $f))) { throw "missing after install: $f" }
}
$svc = Get-Service KnitSpool
$path = (Get-CimInstance Win32_Service -Filter "Name='KnitSpool'").PathName
if ($path -notmatch '^"C:\\Program Files\\Knit Spool\\knit-spool-service\.exe" run$') { throw "unexpected service path: $path" }
$deadline = (Get-Date).AddSeconds(120); $ok = $false
while ((Get-Date) -lt $deadline) {
  try { if ((Invoke-WebRequest 'http://127.0.0.1:9470/healthz' -UseBasicParsing -TimeoutSec 3).Content -match 'ok') { $ok = $true; break } } catch {}
  Start-Sleep -Seconds 2
}
if (-not $ok) { Get-Content "$env:ProgramData/KnitSpool/logs/*.log" -Tail 60; throw 'spool not healthy after install' }
Write-Host "installed; service $($svc.Status); spool healthy"
$size = (Get-ChildItem $dir -Recurse | Measure-Object Length -Sum).Sum
Write-Host "install size: $([math]::Round($size / 1MB, 1)) MB"
$java = Get-CimInstance Win32_Process -Filter "Name='java.exe'" | Where-Object { $_.CommandLine -match 'KnitSpool' }
Write-Host "spool memory (working set): $([math]::Round((Get-Process -Id $java.ProcessId).WorkingSet64 / 1MB, 1)) MB"

# Installing again over the top (what happens with each new build) must replace the old files,
# keep settings and messages, and leave one service and one firewall rule each way.
function Wait-Healthy {
  $deadline = (Get-Date).AddSeconds(120)
  while ((Get-Date) -lt $deadline) {
    try { if ((Invoke-WebRequest 'http://127.0.0.1:9470/healthz' -UseBasicParsing -TimeoutSec 3).Content -match 'ok') { return $true } } catch {}
    Start-Sleep -Seconds 2
  }
  return $false
}
$config = Get-ChildItem "$env:ProgramData/KnitSpool" -Filter 'config*.json' | Select-Object -First 1
if (-not $config) { throw 'no config file in ProgramData\KnitSpool' }
$configHash = (Get-FileHash $config.FullName).Hash
Set-Content (Join-Path $dir 'runtime/stale-from-old-build.txt') 'x'
Set-Content (Join-Path $dir 'spool/knit-spool-0.0.1.zip') 'x'
$p = Start-Process $setup.FullName -ArgumentList '/S' -Wait -PassThru
if ($p.ExitCode -ne 0) { throw "reinstall exited $($p.ExitCode)" }
if (-not (Wait-Healthy)) { Get-Content "$env:ProgramData/KnitSpool/logs/*.log" -Tail 60; throw 'spool not healthy after reinstall' }
foreach ($f in 'runtime/stale-from-old-build.txt', 'spool/knit-spool-0.0.1.zip') {
  if (Test-Path (Join-Path $dir $f)) { throw "left over after reinstall: $f" }
}
if ((Get-FileHash $config.FullName).Hash -ne $configHash) { throw 'reinstall changed the settings' }
$rules = @(Get-NetFirewallRule -DisplayName 'Knit Spool - block inbound connections to the spool' -ErrorAction SilentlyContinue)
if ($rules.Count -ne 1) { throw "expected one firewall rule after reinstall, found $($rules.Count)" }
if (@(Get-CimInstance Win32_Service -Filter "Name LIKE 'KnitSpool%'").Count -ne 1) { throw 'expected one service after reinstall' }
if (@(Get-NetFirewallRule -DisplayName 'Knit Spool*').Count -ne 2) { throw 'expected one incoming and one outgoing firewall rule after reinstall' }
Write-Host "reinstall over the top OK: old files gone, settings kept, one service, one firewall rule each way"

$p = Start-Process (Join-Path $dir 'uninstall.exe') -ArgumentList '/S' -Wait -PassThru
Start-Sleep -Seconds 5
if (Get-Service KnitSpool -ErrorAction SilentlyContinue) { throw 'service still registered after uninstall' }
if (Get-NetFirewallRule -DisplayName 'Knit Spool - block inbound connections to the spool' -ErrorAction SilentlyContinue) { throw 'firewall rule left after uninstall' }
if (Get-NetFirewallRule -DisplayName 'Knit Spool*' -ErrorAction SilentlyContinue) { throw 'another firewall rule left after uninstall' }
if (Test-Path $dir) { Get-ChildItem $dir -Recurse | ForEach-Object { Write-Host "left: $($_.FullName)" }; throw 'install folder left after uninstall' }
Write-Host "uninstalled cleanly"
