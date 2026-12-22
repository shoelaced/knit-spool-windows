# Downloads the pinned upstream knit-spool release and verifies it against the release's
# SHA256SUMS. Writes build/spool/knit-spool-<v>.zip and its .sha256, which the installer ships and
# the service checks again before unpacking.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$version = (Get-Content "$PSScriptRoot/spool-version.txt" -Raw).Trim()
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "bad version in spool-version.txt: $version" }
$base = "https://github.com/getknit/knit-spool/releases/download/v$version"
$out = Join-Path $root 'build/spool'
New-Item -ItemType Directory -Force $out | Out-Null
Get-ChildItem $out -Filter 'knit-spool-*' | Remove-Item -Force
$zipName = "knit-spool-$version.zip"
$zip = Join-Path $out $zipName
Invoke-WebRequest "$base/SHA256SUMS" -OutFile (Join-Path $env:RUNNER_TEMP 'SHA256SUMS') -UseBasicParsing
Invoke-WebRequest "$base/$zipName" -OutFile $zip -UseBasicParsing
$line = Get-Content (Join-Path $env:RUNNER_TEMP 'SHA256SUMS') | Where-Object { $_ -match "^([0-9a-f]{64})\s+\*?(\./)?$([regex]::Escape($zipName))$" } | Select-Object -First 1
if (-not $line) { throw "SHA256SUMS doesn't list $zipName" }
$expected = $Matches[1]
$actual = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant()
if ($actual -ne $expected) { throw "$zipName checksum mismatch: expected $expected, got $actual" }
"$expected  $zipName" | Set-Content -NoNewline -Encoding ascii "$zip.sha256"
Write-Host "knit-spool $version verified ($expected)"
