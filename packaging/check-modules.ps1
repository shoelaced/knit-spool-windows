# Fails the build if the pinned spool release needs a Java module the trimmed runtime leaves out.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$zip = Get-ChildItem (Join-Path $root 'build/spool') -Filter 'knit-spool-*.zip' | Select-Object -First 1
$tmp = Join-Path $env:RUNNER_TEMP 'spool-jdeps'
if (Test-Path $tmp) { Remove-Item -Recurse -Force $tmp }
Expand-Archive $zip.FullName $tmp
$lib = Get-ChildItem $tmp -Directory | Select-Object -First 1 | ForEach-Object { Join-Path $_.FullName 'lib' }
$jars = (Get-ChildItem $lib -Filter '*.jar').FullName
$needed = (& "$env:JAVA_HOME/bin/jdeps" --ignore-missing-deps --multi-release 21 --print-module-deps --class-path "$lib/*" $jars 2>$null | Select-Object -Last 1).Trim().Split(',')
$have = (Get-Content "$PSScriptRoot/runtime-modules.txt" -Raw).Trim().Split(',')
$missing = $needed | Where-Object { $_ -and ($have -notcontains $_) }
if ($missing) { throw "runtime-modules.txt is missing: $($missing -join ', ')" }
Write-Host "runtime covers: $($needed -join ', ')"
