# Builds the release executable and creates both release ZIPs in dist/.
# Packages only tracked files, so local catalogs, keys and captures never ship.
param([switch] $Offline)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$version = & (Join-Path $PSScriptRoot 'version.ps1')
$coordinator = Join-Path $repo 'coordinator'
$dist = Join-Path $repo 'dist'
$stageRoot = Join-Path $coordinator ('target\package\' + [Guid]::NewGuid())

function New-Zip([string] $Stage, [string] $Name) {
    $zip = Join-Path $dist $Name
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip }
    Compress-Archive -LiteralPath $Stage -DestinationPath $zip
    $zip
}

& (Join-Path $coordinator 'scripts\build-release.ps1') -Offline:$Offline
New-Item -ItemType Directory -Force -Path $dist | Out-Null

# Coordinator: executable, documentation and the license texts of every crate
# that can be linked for Windows.
Push-Location -LiteralPath $coordinator
try {
    $arguments = @('metadata', '--locked', '--format-version', '1', '--filter-platform', 'x86_64-pc-windows-msvc')
    if ($Offline) { $arguments += '--offline' }
    $metadataText = & cargo @arguments
    if ($LASTEXITCODE) { throw 'Cannot read locked dependency metadata.' }
} finally {
    Pop-Location
}
$metadata = $metadataText | ConvertFrom-Json
$notices = [Collections.Generic.List[string]]::new()
$notices.Add("Third-party software in Zigbee Coordinator $version")
foreach ($package in $metadata.packages | Where-Object { $_.source } | Sort-Object name, version) {
    $notices.Add("$($package.name) $($package.version) - declared license: $($package.license)")
    $folder = Split-Path -Parent $package.manifest_path
    $files = @(Get-ChildItem -LiteralPath $folder -File | Where-Object { $_.Name -match '^(LICENSE|COPYING|NOTICE|UNLICENSE)' })
    if (-not $files) { throw "Missing license text for $($package.name)." }
    foreach ($file in $files) {
        $notices.Add("--- $($file.Name) ---")
        $notices.Add([IO.File]::ReadAllText($file.FullName))
    }
}
$stage = Join-Path $stageRoot "ZigbeeCoordinator-$version"
New-Item -ItemType Directory -Path $stage | Out-Null
Copy-Item -LiteralPath (Join-Path $coordinator 'target\release\zigbee-coordinator.exe') -Destination $stage
Copy-Item -LiteralPath (Join-Path $coordinator 'README.md') -Destination $stage
Copy-Item -LiteralPath (Join-Path $coordinator 'config.example.json') -Destination $stage
Copy-Item -LiteralPath (Join-Path $repo 'LICENSE') -Destination $stage
[IO.File]::WriteAllText((Join-Path $stage 'THIRD_PARTY_LICENSES.txt'), ($notices -join "`r`n`r`n"), [Text.UTF8Encoding]::new($false))
$zips = @(New-Zip $stage "ZigbeeCoordinator-$version-windows-x64-portable.zip")

# Configurator: the tracked sources as they are in Git. uv installs Python and
# pyserial on the user's machine, so no third-party code is bundled.
$stage = Join-Path $stageRoot "ZigbeeConfigurator-$version"
$files = @(git -C $repo ls-files -- configurator)
if ($LASTEXITCODE -or -not $files) { throw 'Cannot list tracked Configurator files.' }
foreach ($file in $files) {
    $target = Join-Path $stage ($file.Substring('configurator/'.Length))
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $target) | Out-Null
    Copy-Item -LiteralPath (Join-Path $repo $file) -Destination $target
}
Copy-Item -LiteralPath (Join-Path $repo 'LICENSE') -Destination $stage
$zips += New-Zip $stage "ZigbeeConfigurator-$version.zip"

$sums = foreach ($zip in $zips) {
    (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant() + '  ' + [IO.Path]::GetFileName($zip)
}
[IO.File]::WriteAllLines((Join-Path $dist 'SHA256SUMS.txt'), $sums, [Text.UTF8Encoding]::new($false))
Remove-Item -LiteralPath $stageRoot -Recurse
$zips
