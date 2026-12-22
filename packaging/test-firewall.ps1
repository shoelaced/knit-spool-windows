# With the service installed and running: a connection from outside this PC must not get through,
# and the app must notice when the firewall no longer protects it. The outsider is a Windows
# container, which has its own network address, so Windows Firewall treats it like another device.
$ErrorActionPreference = 'Stop'
$in = 'Knit Spool - block inbound connections to the spool'
$allow = 'Knit Spool test - allow'
$java = (Get-NetFirewallRule -DisplayName $in | Get-NetFirewallApplicationFilter).Program

function Pipe-Status {
  $c = New-Object System.IO.Pipes.NamedPipeClientStream('.', 'KnitSpool.Control', [System.IO.Pipes.PipeDirection]::InOut)
  $c.Connect(5000)
  $w = New-Object System.IO.StreamWriter($c); $w.AutoFlush = $true
  $r = New-Object System.IO.StreamReader($c)
  $w.WriteLine('{"cmd":"status"}'); $line = $r.ReadLine(); $c.Dispose()
  return ($line | ConvertFrom-Json).data
}
# The firewall is checked whenever the spool starts, so restart to have it looked at again.
function Expect-Network([string] $want) {
  Restart-Service KnitSpool
  $deadline = (Get-Date).AddSeconds(90); $got = ''
  while ((Get-Date) -lt $deadline) {
    try { $got = (Pipe-Status).network } catch {}
    if ($got -eq $want) { Write-Host "network status '$want' OK"; return }
    Start-Sleep -Seconds 1
  }
  throw "network status is '$got', expected '$want'"
}

$profiles = Get-NetFirewallProfile | Select-Object Name, Enabled
try {
  Set-NetFirewallProfile -All -Enabled True
  Expect-Network 'protected'

  $image = 'mcr.microsoft.com/windows/nanoserver:ltsc2025'
  # Docker isn't always up yet on a fresh build machine: start it if needed, then wait for an answer.
  $deadline = (Get-Date).AddMinutes(3)
  while ($true) {
    docker version --format '{{.Server.Version}}' 2>$null
    if ($LASTEXITCODE -eq 0) { break }
    if ((Get-Date) -gt $deadline) { throw "Docker isn't answering (service: $((Get-Service docker -ErrorAction SilentlyContinue).Status))" }
    Start-Service docker -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 3
  }
  docker pull --quiet $image
  if ($LASTEXITCODE -ne 0) { throw "couldn't pull $image" }
  $gateway = (docker network inspect nat | ConvertFrom-Json).IPAM.Config[0].Gateway
  if (-not $gateway) { $gateway = (Get-NetIPAddress -AddressFamily IPv4 -InterfaceAlias 'vEthernet (nat)').IPAddress }
  function Outsider { docker run --rm $image curl.exe -s -m 8 "http://${gateway}:9470/healthz"; $global:LASTEXITCODE = 0 }

  # Even with an allow rule for the same program, as Windows or another app might add.
  New-NetFirewallRule -DisplayName $allow -Direction Inbound -Action Allow -Program $java | Out-Null
  $answer = Outsider
  if ($answer -match 'ok') { throw 'a connection from outside reached the spool' }
  Write-Host 'connection from outside blocked OK'

  # Without the rule the same connection gets through, which proves the attempt was a real one.
  # Once the bundled spool listens on this PC only, it stays blocked.
  Disable-NetFirewallRule -DisplayName $in
  $answer = Outsider
  $local = -not (Get-NetTCPConnection -LocalPort 9470 -State Listen | Where-Object { $_.LocalAddress -notin '127.0.0.1', '::1' })
  if ($local) {
    if ($answer -match 'ok') { throw 'reached a spool that listens on this PC only' }
    Write-Host 'spool listens on this PC only OK'
  } else {
    if ($answer -notmatch 'ok') { throw "the control attempt failed, so the blocked one proves nothing (got '$answer')" }
    Write-Host 'control attempt without the rule got through, as expected'
    Expect-Network 'rule_missing'
  }
  Enable-NetFirewallRule -DisplayName $in
  Expect-Network 'protected'

  if (-not $local) {
    Set-NetFirewallProfile -All -Enabled False
    Expect-Network 'firewall_off'
  }
} finally {
  Remove-NetFirewallRule -DisplayName $allow -ErrorAction SilentlyContinue
  Enable-NetFirewallRule -DisplayName $in -ErrorAction SilentlyContinue
  foreach ($p in $profiles) { Set-NetFirewallProfile -Name $p.Name -Enabled $p.Enabled }
}
