# Full quality check for both apps. Needs no Zigbee hardware or desktop session.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$version = & (Join-Path $PSScriptRoot 'version.ps1')
Write-Output "Version $version"
& (Join-Path $repo 'coordinator\scripts\check.ps1')
Push-Location -LiteralPath (Join-Path $repo 'configurator')
try {
    uv run --locked python scripts/check.py
    if ($LASTEXITCODE) { throw 'Configurator check failed.' }
} finally {
    Pop-Location
}
Write-Output "All checks passed for $version."
