# Installs the released app, lets it update its spool to the newest upstream release, as it does on
# people's PCs, and checks that the spool still works and kept everything. Meant for a throwaway
# machine: it installs the app and changes its data.
$ErrorActionPreference = 'Stop'
$work = Join-Path $env:RUNNER_TEMP 'spool-update'
New-Item -ItemType Directory -Force $work | Out-Null
$dir = Join-Path $env:ProgramFiles 'Knit Spool'
$data = Join-Path $env:ProgramData 'KnitSpool'

function Fail($msg) {
  Write-Host "::error::$msg"
  Get-ChildItem "$data/logs" -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "== $($_.Name)"; Get-Content $_.FullName -Tail 60 }
  exit 1
}
function Pipe-Call([string] $json) {
  $c = New-Object System.IO.Pipes.NamedPipeClientStream('.', 'KnitSpool.Control', [System.IO.Pipes.PipeDirection]::InOut)
  try {
    $c.Connect(10000)
    $w = New-Object System.IO.StreamWriter($c); $w.AutoFlush = $true
    $r = New-Object System.IO.StreamReader($c)
    $w.WriteLine($json)
    $answer = $r.ReadLine() | ConvertFrom-Json
  } finally { $c.Dispose() }
  if ($answer.result -ne 'ok') { Fail "the service refused $json`: $($answer.message)" }
  return $answer.data
}
function Wait-Running([string] $version, [string] $when) {
  $deadline = (Get-Date).AddSeconds(120)
  while ((Get-Date) -lt $deadline) {
    try { $s = Pipe-Call '{"cmd":"status"}' } catch { $s = $null }
    if ($s.spool_state -eq 'running' -and $s.spool_version -eq $version) { return }
    Start-Sleep -Seconds 2
  }
  Fail "spool $version isn't running $when (it's $($s.spool_state), version $($s.spool_version): $($s.message))"
}
function Message([string] $what) {
  $key = (Pipe-Call '{"cmd":"get_settings"}').token
  $env:SPOOL_URL = "ws://127.0.0.1:9470/spool/v1?k=$key"
  node (Join-Path $PSScriptRoot 'spool-client.js') $what
  if ($LASTEXITCODE -ne 0) { Fail "a phone couldn't $what a message" }
}

$releases = @(gh api 'repos/getknit/knit-spool/releases?per_page=30' | ConvertFrom-Json | Where-Object { -not $_.draft -and -not $_.prerelease } |
  ForEach-Object { [version] $_.tag_name.TrimStart('v') } | Sort-Object -Descending)
if ($LASTEXITCODE -ne 0 -or $releases.Count -lt 2) { Fail "couldn't list the spool's releases" }
$newest = "$($releases[0])"

$base = 'https://github.com/shoelaced/knit-spool-windows/releases/latest/download'
$sums = Join-Path $work 'SHA256SUMS'
Invoke-WebRequest "$base/SHA256SUMS" -OutFile $sums -UseBasicParsing
$hash, $name = (Get-Content $sums -TotalCount 1) -split '\s+\*?', 2
$setup = Join-Path $work 'setup.exe'
Invoke-WebRequest "$base/$name" -OutFile $setup -UseBasicParsing
if ((Get-FileHash $setup).Hash -ne $hash) { Fail "$name doesn't match its checksum" }
$p = Start-Process $setup -ArgumentList '/S' -Wait -PassThru
if ($p.ExitCode -ne 0) { Fail "the installer exited $($p.ExitCode)" }
$from = (Get-Content "$data/state.json" -Raw | ConvertFrom-Json).current
Wait-Running $from 'after installing the app'
Write-Host "installed $name with spool $from; the newest spool is $newest"

if ($from -eq $newest) {
  # The app already has the newest spool, so start from the one before it.
  $from = "$($releases[1])"
  Stop-Service KnitSpool
  $zip = Join-Path $work "knit-spool-$from.zip"
  Invoke-WebRequest "https://github.com/getknit/knit-spool/releases/download/v$from/knit-spool-$from.zip" -OutFile $zip -UseBasicParsing
  Expand-Archive $zip (Join-Path $work 'older')
  Copy-Item -Recurse (Join-Path $work "older/knit-spool-$from") "$data/versions/$from"
  Remove-Item -Recurse -Force "$data/versions/$newest"
  Remove-Item "$data/data/spool.db*"
  $state = Get-Content "$data/state.json" -Raw | ConvertFrom-Json
  $state.current = $from
  [IO.File]::WriteAllText("$data/state.json", ($state | ConvertTo-Json -Depth 10))
  Start-Service KnitSpool
  Wait-Running $from 'after going back to it for this test'
  Write-Host "went back to spool $from"
}

# Settings other than the defaults, so the new version has to accept those too.
$settings = (Pipe-Call '{"cmd":"get_settings"}').settings
$settings.storage_mb = 1024
$settings.pow_bits = 0
$settings.setup_complete = $true
Pipe-Call (@{ cmd = 'save_settings'; settings = $settings } | ConvertTo-Json -Compress -Depth 10) | Out-Null
Start-Sleep -Seconds 3
Wait-Running $from 'after changing settings'
Message put
$before = Get-Content "$data/config.json" -Raw

# The app asks GitHub without signing in, and GitHub limits that for all of its test machines
# together, so a failed check gets a few more tries. An update that was tried and failed doesn't.
$updated = $false
foreach ($try in 1..5) {
  Pipe-Call '{"cmd":"install_update_now"}' | Out-Null
  $deadline = (Get-Date).AddMinutes(6)
  do {
    Start-Sleep -Seconds 3
    $s = Pipe-Call '{"cmd":"status"}'
  } while ((Get-Date) -lt $deadline -and $s.update.state -ne 'error' -and -not ($s.spool_version -eq $newest -and $s.spool_state -eq 'running' -and $s.update.state -eq 'idle'))
  if ($s.update.state -eq 'idle' -and $s.spool_version -eq $newest) { $updated = $true; break }
  Write-Host "try $try`: $($s.update.state): $($s.update.last_result)"
  if ($s.update.problem) { Fail "the update to spool $newest failed: $($s.update.problem)" }
  Start-Sleep -Seconds 60
}
if (-not $updated) { Fail "couldn't update to spool $newest`: $($s.update.last_result)" }
Write-Host "updated from spool $from to $newest"

Message get
if ((Get-Content "$data/config.json" -Raw) -ne $before) { Fail 'the update changed the settings or the access key' }
# Changed settings go through the new version's own check, and restart it.
$settings.storage_mb = 512
Pipe-Call (@{ cmd = 'save_settings'; settings = $settings } | ConvertTo-Json -Compress -Depth 10) | Out-Null
Start-Sleep -Seconds 3
Wait-Running $newest 'after changing settings'
Restart-Service KnitSpool
Wait-Running $newest 'after restarting the service'
Message get
Message put
$s = Pipe-Call '{"cmd":"status"}'
if ($s.stability.spool_crashes_last_day -or -not $s.metrics) { Fail "crashes: $($s.stability.spool_crashes_last_day), statistics: $($s.metrics | ConvertTo-Json -Compress)" }
Write-Host "settings, access key and messages kept; restarts fine; network: $($s.network)"

# A part of the spool that needs a missing Java module might only fail once it's used.
$jdk = if ($env:JAVA_HOME_21_X64) { $env:JAVA_HOME_21_X64 } else { $env:JAVA_HOME }
$lib = "$data/versions/$newest/lib"
$needed = "$(& "$jdk/bin/jdeps" --ignore-missing-deps --multi-release 21 --print-module-deps --class-path "$lib/*" (Get-ChildItem $lib -Filter '*.jar').FullName 2>$null | Select-Object -Last 1)".Trim().Split(',')
if ($needed -notcontains 'java.base') { Fail "jdeps couldn't read spool $newest" }
$have = & "$dir/runtime/bin/java.exe" --list-modules | ForEach-Object { ($_ -split '@')[0] }
$missing = $needed | Where-Object { $have -notcontains $_ }
if ($missing) { Fail "spool $newest needs Java modules that the app doesn't include: $($missing -join ', ')" }
Write-Host "the app's Java has everything spool $newest needs"
"Spool $newest works with $name (updated from $from)." >> $env:GITHUB_STEP_SUMMARY
