# Builds the trimmed Java runtime the spool runs on: only the modules it uses (from jdeps), no
# debug symbols, headers or man pages, plus a class-data-sharing archive for faster starts.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$out = Join-Path $root 'build/runtime'
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
$modules = (Get-Content "$PSScriptRoot/runtime-modules.txt" -Raw).Trim()
& "$env:JAVA_HOME/bin/jlink" --add-modules $modules --strip-debug --no-header-files --no-man-pages `
  --compress zip-6 --generate-cds-archive --output $out
if ($LASTEXITCODE -ne 0) { throw "jlink failed" }
& "$out/bin/java" -version
