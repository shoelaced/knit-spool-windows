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
# keep settings and messages, and leave one service and one of each firewall rule.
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
if (@(Get-NetFirewallRule -DisplayName 'Knit Spool - *').Count -ne 3) { throw 'expected three firewall rules after reinstall: the spool both ways, and the app window' }
$rule = Get-NetFirewallRule -DisplayName 'Knit Spool - block inbound connections to the app window'
if ($rule.Direction -ne 'Inbound' -or $rule.Action -ne 'Block' -or ($rule | Get-NetFirewallApplicationFilter).Program -ne (Join-Path $dir 'knit-spool-tray.exe')) { throw 'the app window is not covered by its firewall rule' }
Write-Host "reinstall over the top OK: old files gone, settings kept, one service, one of each firewall rule"

# Everything the app keeps: the service's data, the signed-in user's folders and sign-in entry.
$data = Join-Path $env:ProgramData 'KnitSpool'
$id = (Get-Content (Join-Path $root 'app/src-tauri/tauri.conf.json') -Raw | ConvertFrom-Json).identifier
$userDirs = (Join-Path $env:APPDATA $id), (Join-Path $env:LOCALAPPDATA $id)
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$approvedKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
function Get-Config { Get-Content (Join-Path $data 'config.json') -Raw | ConvertFrom-Json }
function Get-RunEntry($key) { (Get-ItemProperty $key -Name 'Knit Spool' -ErrorAction SilentlyContinue).'Knit Spool' }
function Install-Again($when) {
  $p = Start-Process $setup.FullName -ArgumentList '/S' -Wait -PassThru
  if ($p.ExitCode -ne 0) { throw "installing $when exited $($p.ExitCode)" }
  if (-not (Wait-Healthy)) { Get-Content "$data/logs/*.log" -Tail 60; throw "spool not healthy after installing $when" }
}
function Uninstall-App([string[]]$options) {
  # The uninstaller continues in a copy of itself, so wait for its results instead of its exit.
  Start-Process (Join-Path $dir 'uninstall.exe') -ArgumentList $options -Wait
  $uninstallKey = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Knit Spool'
  $deadline = (Get-Date).AddSeconds(60)
  while ((Get-Date) -lt $deadline -and ((Test-Path $dir) -or (Test-Path $uninstallKey) -or (Get-Process 'Un_*', 'Au_*' -ErrorAction SilentlyContinue))) { Start-Sleep -Seconds 1 }
  if (Get-Service KnitSpool -ErrorAction SilentlyContinue) { throw 'service still registered after uninstall' }
  if (Get-NetFirewallRule -DisplayName 'Knit Spool*' -ErrorAction SilentlyContinue) { throw 'a firewall rule was left after uninstall' }
  if (Test-Path $dir) { Get-ChildItem $dir -Recurse | ForEach-Object { Write-Host "left: $($_.FullName)" }; throw 'install folder left after uninstall' }
}

# Finish setup, as the app does, so it's clear whether an uninstall kept or removed that.
Stop-Service KnitSpool
$c = Get-Config
$c.settings.setup_complete = $true
$token = $c.token
[IO.File]::WriteAllText((Join-Path $data 'config.json'), ($c | ConvertTo-Json -Depth 10))
Start-Service KnitSpool
if (-not (Wait-Healthy)) { throw 'spool not healthy after finishing setup' }

Uninstall-App '/S'
$c = Get-Config
if ($c.token -ne $token -or -not $c.settings.setup_complete) { throw 'a plain uninstall changed the settings' }
if (-not (Get-ChildItem (Join-Path $data 'data') -File)) { throw 'a plain uninstall removed the stored messages' }
Install-Again 'after a plain uninstall'
$c = Get-Config
if ($c.token -ne $token -or -not $c.settings.setup_complete) { throw 'settings lost after a plain uninstall and a new install' }
Write-Host 'plain uninstall OK: settings and messages kept'

# "Delete the application data", with the app open so that its real window data exists.
Start-Process (Join-Path $dir 'knit-spool-tray.exe')
$deadline = (Get-Date).AddSeconds(60)
while ((Get-Date) -lt $deadline -and -not (Test-Path (Join-Path $userDirs[1] 'EBWebView'))) { Start-Sleep -Seconds 1 }
if (-not (Test-Path (Join-Path $userDirs[1] 'EBWebView'))) { throw 'the app never opened its window' }
# Nothing in the app may accept connections from the network. If something does, Windows asks the
# person whether to allow it. This follows the app and its web view for a while.
function Get-AppProcesses {
  $all = Get-CimInstance Win32_Process
  $found = @($all | Where-Object { $_.Name -eq 'knit-spool-tray.exe' })
  for ($i = 0; $i -lt $found.Count; $i++) { $found += @($all | Where-Object { $_.ParentProcessId -eq $found[$i].ProcessId }) }
  $found
}
$open = @{}; $outgoing = @{}
$deadline = (Get-Date).AddSeconds(45)
while ((Get-Date) -lt $deadline) {
  $procs = @{}; Get-AppProcesses | ForEach-Object { $procs[[int]$_.ProcessId] = $_ }
  $ports = @(Get-NetTCPConnection -State Listen | ForEach-Object { [pscustomobject]@{ Kind = 'TCP'; Address = $_.LocalAddress; Port = $_.LocalPort; Id = [int]$_.OwningProcess } })
  $ports += @(Get-NetUDPEndpoint | ForEach-Object { [pscustomobject]@{ Kind = 'UDP'; Address = $_.LocalAddress; Port = $_.LocalPort; Id = [int]$_.OwningProcess } })
  foreach ($o in $ports) {
    if (-not $procs.ContainsKey($o.Id) -or $o.Address -in '127.0.0.1', '::1') { continue }
    $line = "$($o.Kind) $($o.Address):$($o.Port) $($procs[$o.Id].CommandLine)"
    # The web view's own outgoing lookups also hold a UDP port for a moment, one that Windows picks
    # from 49152 up. Windows lists it just like a listener, but nothing outside can know to use it.
    if ($o.Kind -eq 'UDP' -and $o.Port -ge 49152 -and $procs[$o.Id].Name -eq 'msedgewebview2.exe') { $outgoing[$line] = 1 } else { $open[$line] = 1 }
  }
  Start-Sleep -Milliseconds 500
}
Write-Host "app processes: $((Get-AppProcesses | ForEach-Object Name) -join ', ')"
$outgoing.Keys | ForEach-Object { Write-Host "temporary UDP port, not counted: $_" }
$open.Keys | ForEach-Object { Write-Host "open to the network: $_" }
if ($open.Count) { throw 'the app accepts connections from the network' }
New-Item -ItemType Directory -Force $userDirs[0] | Out-Null
Set-Content (Join-Path $userDirs[0] 'start-at-login') ''
foreach ($key in $runKey, $approvedKey) {
  if (-not (Test-Path $key)) { New-Item $key -Force | Out-Null }
  Set-ItemProperty $key -Name 'Knit Spool' -Value 'x'
}
Uninstall-App '/S', '/DELETEAPPDATA'
foreach ($left in @($data) + $userDirs) {
  if (Test-Path $left) { Get-ChildItem $left -Recurse -Force | Select-Object -First 40 | ForEach-Object { Write-Host "left: $($_.FullName)" }; throw "left after deleting the application data: $left" }
}
foreach ($key in $runKey, $approvedKey) { if (Get-RunEntry $key) { throw "sign-in entry left in $key" } }
Install-Again 'after deleting the application data'
$c = Get-Config
if ($c.token -eq $token -or $c.settings.setup_complete) { throw 'a new install after deleting the application data did not start from scratch' }
Write-Host 'uninstall with data deleted OK: nothing left, and a new install starts setup again'

Uninstall-App '/S', '/DELETEAPPDATA'
if (Test-Path $data) { throw 'data left after the last uninstall' }
Write-Host "uninstalled cleanly"

# Opening a newer installer by hand over an older release must update it with nothing to click, as
# the in-app update does, and keep the settings, access key, messages and public address.
$old = Join-Path ([IO.Path]::GetTempPath()) 'knit-spool-0.1.2-setup.exe'
Invoke-WebRequest 'https://github.com/shoelaced/knit-spool-windows/releases/download/v0.1.2/Knit.Spool_0.1.2_x64-setup.exe' -OutFile $old -UseBasicParsing
if ((Get-FileHash $old).Hash -ne '369c6911e46e69341c5abde0fae82f91fdb8785155bea842c662514f43cd50ab') { throw 'the downloaded 0.1.2 installer is not the published one' }
$p = Start-Process $old -ArgumentList '/S' -Wait -PassThru
if ($p.ExitCode -ne 0) { throw "installing 0.1.2 exited $($p.ExitCode)" }
if (-not (Wait-Healthy)) { throw 'spool not healthy after installing 0.1.2' }
Stop-Service KnitSpool
$c = Get-Config
$c.settings.setup_complete = $true
$c.settings | Add-Member -Force public_host 'upgrade-test.example.ts.net'
[IO.File]::WriteAllText((Join-Path $data 'config.json'), ($c | ConvertTo-Json -Depth 10))
Start-Service KnitSpool
if (-not (Wait-Healthy)) { throw 'spool 0.1.2 not healthy after finishing setup' }
$before = Get-Config
$messages = @(Get-ChildItem (Join-Path $data 'data') -File | ForEach-Object Name)
# Someone who deleted the desktop shortcut shouldn't get it back.
$shortcut = Join-Path $env:PUBLIC 'Desktop\Knit Spool.lnk'
if (-not (Test-Path $shortcut)) { throw 'no desktop shortcut from 0.1.2' }
Remove-Item $shortcut

$p = Start-Process $setup.FullName -PassThru
if (-not $p.WaitForExit(180000)) { $p.Kill(); throw 'updating 0.1.2 by hand waited for a click' }
if ($p.ExitCode -ne 0) { throw "updating 0.1.2 by hand exited $($p.ExitCode)" }
if (-not (Wait-Healthy)) { Get-Content "$data/logs/*.log" -Tail 60; throw 'spool not healthy after updating 0.1.2 by hand' }
$version = (Get-ItemProperty 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Knit Spool').DisplayVersion
if ($version -eq '0.1.2' -or $setup.Name -notmatch "_$([regex]::Escape($version))_") { throw "still version $version after updating by hand" }
$c = Get-Config
if ($c.token -ne $before.token) { throw 'updating by hand changed the access key' }
foreach ($s in $before.settings.PSObject.Properties) {
  if (($c.settings.($s.Name) | ConvertTo-Json -Depth 10) -ne ($s.Value | ConvertTo-Json -Depth 10)) { throw "updating by hand changed the setting $($s.Name)" }
}
foreach ($f in $messages) { if (-not (Test-Path (Join-Path $data "data/$f"))) { throw "updating by hand removed $f" } }
if (Test-Path $shortcut) { throw 'updating by hand brought back a deleted desktop shortcut' }
if (@(Get-NetFirewallRule -DisplayName 'Knit Spool - *').Count -ne 3) { throw 'expected three firewall rules after updating by hand' }
$deadline = (Get-Date).AddSeconds(30)
while ((Get-Date) -lt $deadline -and -not (Get-Process knit-spool-tray -ErrorAction SilentlyContinue)) { Start-Sleep -Seconds 1 }
if (-not (Get-Process knit-spool-tray -ErrorAction SilentlyContinue)) { throw 'the app did not open after updating by hand' }
Write-Host "updating 0.1.2 to $version by hand OK: nothing to click, everything kept, app opened"
Uninstall-App '/S', '/DELETEAPPDATA'
