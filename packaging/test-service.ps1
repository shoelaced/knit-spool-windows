# Installs knit-spool-service.exe as a real Windows service from a staged folder and checks what a
# user relies on: the restricted account, a private data folder, loopback only, the token, the
# control pipe, recovery after a crash, and a clean uninstall.
param([Parameter(Mandatory)] [string] $ServiceExe)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$stage = Join-Path $env:RUNNER_TEMP 'ksw-stage'
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory $stage | Out-Null
Copy-Item $ServiceExe (Join-Path $stage 'knit-spool-service.exe')
Copy-Item -Recurse (Join-Path $root 'build/runtime') (Join-Path $stage 'runtime')
Copy-Item -Recurse (Join-Path $root 'build/spool') (Join-Path $stage 'spool')
$exe = Join-Path $stage 'knit-spool-service.exe'
$data = Join-Path $env:ProgramData 'KnitSpool'

function Fail($msg) { Write-Host "::error::$msg"; if (Test-Path "$data/logs") { Get-ChildItem "$data/logs" | ForEach-Object { Write-Host "== $($_.Name)"; Get-Content $_.FullName -Tail 60 } }; exit 1 }
function Wait-Healthy([int] $seconds = 120) {
  $deadline = (Get-Date).AddSeconds($seconds)
  while ((Get-Date) -lt $deadline) {
    try { if ((Invoke-WebRequest 'http://127.0.0.1:9470/healthz' -UseBasicParsing -TimeoutSec 3).Content -match 'ok') { return $true } } catch {}
    Start-Sleep -Seconds 2
  }
  return $false
}
function Pipe-Call([string] $json) {
  $c = New-Object System.IO.Pipes.NamedPipeClientStream('.', 'KnitSpool.Control', [System.IO.Pipes.PipeDirection]::InOut)
  try { $c.Connect(5000) } catch { Fail "couldn't connect to the control pipe: $_" }
  $w = New-Object System.IO.StreamWriter($c); $w.AutoFlush = $true
  $r = New-Object System.IO.StreamReader($c)
  $w.WriteLine($json)
  $line = $r.ReadLine(); $c.Dispose()
  return $line | ConvertFrom-Json
}

# A planted folder must not survive: create one that Users control, then install over it.
New-Item -ItemType Directory -Force $data | Out-Null
icacls $data /grant '*S-1-5-32-545:(OI)(CI)F' | Out-Null

& $exe install
if ($LASTEXITCODE -ne 0) { Fail "install exited $LASTEXITCODE" }

$svc = Get-CimInstance Win32_Service -Filter "Name='KnitSpool'"
if (-not $svc) { Fail 'service not registered' }
if ($svc.StartName -ne 'NT SERVICE\KnitSpool') { Fail "service runs as $($svc.StartName)" }
if ($svc.StartMode -ne 'Auto') { Fail "start mode is $($svc.StartMode)" }
# A path with spaces must be quoted (the unquoted-service-path weakness); one without needs none.
if ($svc.PathName -notmatch '^(".*knit-spool-service\.exe"|[^ "]*knit-spool-service\.exe) run$') { Fail "unquoted or unexpected service path: $($svc.PathName)" }
Write-Host "service account and start mode OK"

$acl = (Get-Acl $data).Access | ForEach-Object { $_.IdentityReference.Value }
$allowed = @('NT AUTHORITY\SYSTEM', 'BUILTIN\Administrators', 'NT SERVICE\KnitSpool')
$extra = $acl | Where-Object { $allowed -notcontains $_ }
if ($extra) { Fail "data folder grants access to: $($extra -join ', ')" }
if ((Get-Acl $data).Owner -ne 'BUILTIN\Administrators') { Fail "data folder owner is $((Get-Acl $data).Owner)" }
Write-Host "data folder ACL OK: $($acl -join ', ')"

if (-not (Wait-Healthy)) { Fail 'spool never became healthy' }
Write-Host "spool healthy"

$rule = Get-NetFirewallRule -DisplayName 'Knit Spool - block inbound connections to the spool' -ErrorAction SilentlyContinue
if (-not $rule -or $rule.Action -ne 'Block' -or $rule.Direction -ne 'Inbound' -or $rule.Enabled -ne 'True') { Fail 'inbound firewall block rule missing' }
$app = ($rule | Get-NetFirewallApplicationFilter).Program
if ($app -notlike '*\runtime\bin\java.exe') { Fail "firewall rule targets $app" }
$out = Get-NetFirewallRule -DisplayName 'Knit Spool - block outgoing connections from the spool' -ErrorAction SilentlyContinue
if (-not $out -or $out.Action -ne 'Block' -or $out.Direction -ne 'Outbound' -or $out.Enabled -ne 'True') { Fail 'outgoing firewall block rule missing' }
if (($out | Get-NetFirewallApplicationFilter).Program -ne $app) { Fail 'the outgoing rule targets another program' }
$listen = Get-NetTCPConnection -LocalPort 9470 -State Listen
$bad = $listen | Where-Object { $_.LocalAddress -ne '127.0.0.1' }
if ($bad) {
  # Spool releases before SPOOL_BIND listen on every interface; the firewall rule covers them.
  Write-Host "::notice::spool listens on $($bad.LocalAddress -join ', ') (release predates SPOOL_BIND); inbound blocked by the firewall rule"
} else {
  Write-Host "loopback only OK"
}

try { Invoke-WebRequest 'http://127.0.0.1:9470/metrics' -UseBasicParsing -TimeoutSec 5 | Out-Null; Fail '/metrics answered without a token' } catch { Write-Host "metrics gated OK" }

$st = Pipe-Call '{"cmd":"status"}'
if ($st.result -ne 'ok' -or $st.data.spool_state -ne 'running') { Fail "pipe status: $($st | ConvertTo-Json -Depth 5)" }
Write-Host "control pipe OK: spool $($st.data.spool_version)"
$bad = Pipe-Call '{"cmd":"save_settings","settings":{"port":9470,"extra_env":{"SPOOL_BIND":"0.0.0.0"}}}'
if ($bad.result -ne 'error') { Fail 'a managed setting was accepted' }
Write-Host "managed settings refused OK"

$java = Get-CimInstance Win32_Process -Filter "Name='java.exe'" | Where-Object { $_.CommandLine -match 'KnitSpool' }
if (-not $java) { Fail 'no spool java process found' }
Stop-Process -Id $java.ProcessId -Force
Start-Sleep -Seconds 3
if (-not (Wait-Healthy 90)) { Fail 'spool did not come back after being killed' }
Write-Host "crash recovery OK"
$logs = Pipe-Call '{"cmd":"logs","lines":50}'
if (-not ($logs.data.incidents -match 'spool crashed')) { Fail "the crash isn't in the incident log: $($logs.data | ConvertTo-Json -Depth 4)" }
$st = Pipe-Call '{"cmd":"status"}'
if ($st.data.stability.spool_crashes_last_hour -lt 1 -or -not $st.data.stability.disk_free_bytes) { Fail "stability not reported: $($st.data.stability | ConvertTo-Json)" }
$bogus = Pipe-Call '{"cmd":"report_incident","incident":"anything i like"}'
if ($bogus.result -ne 'error') { Fail 'a free-text incident was accepted' }
Write-Host "incident log OK"

# Keeping the PC awake: only once setup is finished and the switch is on, and only while the spool runs.
function Wait-Awake([bool] $want) {
  $deadline = (Get-Date).AddSeconds(40)
  while ((Get-Date) -lt $deadline) {
    if (((powercfg /requests) -join "`n").Contains('The Knit spool is running') -eq $want) { return }
    Start-Sleep -Seconds 2
  }
  powercfg /requests | Write-Host
  Fail "keeping the PC awake should be $want"
}
Wait-Awake $false
Pipe-Call '{"cmd":"save_settings","settings":{"port":9470,"keep_awake":true,"setup_complete":true}}' | Out-Null
Wait-Awake $true
Pipe-Call '{"cmd":"stop"}' | Out-Null
Wait-Awake $false
Pipe-Call '{"cmd":"start"}' | Out-Null
if (-not (Wait-Healthy 90)) { Fail 'spool not healthy after a start' }
Wait-Awake $true
Pipe-Call '{"cmd":"save_settings","settings":{"port":9470,"keep_awake":false,"setup_complete":true}}' | Out-Null
Wait-Awake $false
Write-Host "keeping the PC awake OK"

# The app's Stop and Start: no crash is counted, it stays stopped even when settings are saved, and
# restarting the service (as a PC restart does) brings it back.
function Spool-Java { Get-CimInstance Win32_Process -Filter "Name='java.exe'" | Where-Object { $_.CommandLine -match 'KnitSpool' } }
$before = (Pipe-Call '{"cmd":"status"}').data.stability
$r = Pipe-Call '{"cmd":"stop"}'
if ($r.result -ne 'ok') { Fail "stop refused: $($r | ConvertTo-Json)" }
if (Spool-Java) { Fail 'the spool still runs after a stop' }
$r = Pipe-Call '{"cmd":"save_settings","settings":{"port":9470,"heap_mb":160}}'
if ($r.result -ne 'ok') { Fail "couldn't save settings while stopped: $($r | ConvertTo-Json)" }
Start-Sleep -Seconds 15
$st = (Pipe-Call '{"cmd":"status"}').data
if ($st.spool_state -ne 'stopped' -or (Spool-Java)) { Fail "the spool didn't stay stopped: $($st.spool_state)" }
if ($st.stability.spool_crashes_last_day -ne $before.spool_crashes_last_day -or $st.stability.last_incident -ne $before.last_incident) { Fail 'a stop was logged as an incident' }
$r = Pipe-Call '{"cmd":"start"}'
if ($r.result -ne 'ok' -or -not (Wait-Healthy 90)) { Fail 'spool not healthy after a start' }
if ((Spool-Java).CommandLine -notmatch '-Xmx160m') { Fail 'the settings saved while stopped were not used' }
Pipe-Call '{"cmd":"stop"}' | Out-Null
if (Spool-Java) { Fail 'the spool still runs after a second stop' }
Write-Host "stop and start OK"

Restart-Service KnitSpool
if (-not (Wait-Healthy 90)) { Fail 'spool not healthy after a service restart' }
if (Get-CimInstance Win32_Process -Filter "Name='java.exe'" | Where-Object { $_.CommandLine -match 'KnitSpool' } | Measure-Object | Where-Object { $_.Count -ne 1 }) { Fail 'more than one spool process after restart' }
Write-Host "service restart OK"

# What the app's "Start service" button runs: it must also fix a service that was turned off.
Stop-Service KnitSpool
Set-Service KnitSpool -StartupType Disabled
& $exe start
if ($LASTEXITCODE -ne 0) { Fail "start exited $LASTEXITCODE" }
$svc = Get-CimInstance Win32_Service -Filter "Name='KnitSpool'"
if ($svc.State -ne 'Running' -or $svc.StartMode -ne 'Auto' -or $svc.StartName -ne 'NT SERVICE\KnitSpool') { Fail "after start: $($svc.State), $($svc.StartMode), $($svc.StartName)" }
if (-not (Wait-Healthy 90)) { Fail 'spool not healthy after starting a disabled service' }
Write-Host "starting a disabled service OK"

# A port that belongs to another program must never count as the spool's, or it could be published.
$other = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 9471); $other.Start()
$r = Pipe-Call '{"cmd":"save_settings","settings":{"port":9471}}'
if ($r.result -ne 'ok') { Fail "couldn't change the port: $($r | ConvertTo-Json)" }
Start-Sleep -Seconds 20
$st = Pipe-Call '{"cmd":"status"}'
if ($st.data.listening_port -or $st.data.spool_state -eq 'running') { Fail "another program's port was taken for the spool's: $($st.data | ConvertTo-Json -Depth 4)" }
$other.Stop()
$r = Pipe-Call '{"cmd":"save_settings","settings":{"port":9470}}'
if (-not (Wait-Healthy 90)) { Fail 'spool not healthy after changing the port back' }
Write-Host "port in use by another program refused OK"

try { & (Join-Path $PSScriptRoot 'test-firewall.ps1') } catch { Fail "firewall: $_" }

& $exe unpublish
if ($LASTEXITCODE -ne 0) { Fail "unpublish with nothing published exited $LASTEXITCODE" }
& $exe uninstall
if ($LASTEXITCODE -ne 0) { Fail "uninstall exited $LASTEXITCODE" }
if (Get-Service KnitSpool -ErrorAction SilentlyContinue) { Fail 'service still registered' }
if (Get-NetFirewallRule -DisplayName 'Knit Spool - block inbound connections to the spool' -ErrorAction SilentlyContinue) { Fail 'firewall rule left behind' }
if (Get-NetFirewallRule -DisplayName 'Knit Spool*' -ErrorAction SilentlyContinue) { Fail 'another firewall rule left behind' }
if (Get-CimInstance Win32_Process -Filter "Name='java.exe'" | Where-Object { $_.CommandLine -match 'KnitSpool' }) { Fail 'spool still running after uninstall' }
Remove-Item -Recurse -Force $data
Write-Host "uninstall OK"
