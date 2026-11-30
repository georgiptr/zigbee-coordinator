# Builds the release executable with local paths remapped out of the binary.
param([switch] $Offline)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$repo = Split-Path -Parent $root
$previous = $env:CARGO_ENCODED_RUSTFLAGS
# Environment rustflags replace those in .cargo/config.toml, so repeat them here.
$flags = @('-C', 'target-feature=+crt-static', '-C', 'target-cpu=x86-64-v2')
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
# More specific prefixes come last; both slash spellings can occur.
foreach ($mapping in @(
    @($env:USERPROFILE, '/user'),
    @($cargoHome, '/cargo'),
    @($rustupHome, '/rustup'),
    @($repo, '/build')
)) {
    if ($mapping[0]) {
        $path = [IO.Path]::GetFullPath($mapping[0]).TrimEnd('\', '/')
        $flags += "--remap-path-prefix=$path=$($mapping[1])"
        $flags += "--remap-path-prefix=$($path.Replace('\', '/'))=$($mapping[1])"
    }
}
Push-Location -LiteralPath $root
try {
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
    $arguments = @('build', '--release', '--locked')
    if ($Offline) { $arguments += '--offline' }
    & cargo @arguments
    if ($LASTEXITCODE) { throw 'Release build failed.' }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previous
    Pop-Location
}
