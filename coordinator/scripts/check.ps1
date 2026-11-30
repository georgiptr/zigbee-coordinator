# Hardware-free quality check: no serial port, startup registration or tray window.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
$previousFlags = $env:RUSTFLAGS
try {
    $localCov = Join-Path $PWD '.tools\bin\cargo-llvm-cov.exe'
    if (Test-Path -LiteralPath $localCov) {
        $env:PATH = (Split-Path -Parent $localCov) + ';' + $env:PATH
    } elseif (-not (Get-Command cargo-llvm-cov -ErrorAction SilentlyContinue)) {
        throw 'Install cargo-llvm-cov first with cargo install cargo-llvm-cov --locked.'
    }
    cargo fmt --all --check
    if ($LASTEXITCODE) { throw 'Rust formatting check failed.' }
    cargo clippy --locked --all-targets -- -D warnings
    if ($LASTEXITCODE) { throw 'Clippy failed.' }
    cargo test --locked
    if ($LASTEXITCODE) { throw 'Tests failed.' }
    # cargo-llvm-cov passes its flags through RUSTFLAGS, which replaces the
    # .cargo/config.toml rustflags, so repeat them.
    $env:RUSTFLAGS = '-C target-feature=+crt-static -C target-cpu=x86-64-v2'
    # Stale instrumented binaries from earlier versions or flags would add
    # unexecuted regions to the report, so measure from an empty folder.
    $covTarget = Join-Path $PWD 'target\llvm-cov-target'
    if (Test-Path -LiteralPath $covTarget) { Remove-Item -LiteralPath $covTarget -Recurse -Force }
    cargo llvm-cov --locked --summary-only --ignore-filename-regex '[/\](main\.rs|icon\.rs|build\.rs|native[/\].*|tests[/\].*)$' --fail-under-lines 95
    if ($LASTEXITCODE) { throw 'Core line coverage gate failed.' }
    Write-Output 'Native Windows adapter and tray coverage'
    cargo llvm-cov report --summary-only --ignore-filename-regex '[/\](lib\.rs|config\.rs|control\.rs|remote_protocol\.rs|radio\.rs|startup\.rs|znp\.rs|build\.rs|tests[/\].*)$'
    if ($LASTEXITCODE) { throw 'Adapter coverage report failed.' }
    $env:RUSTFLAGS = $previousFlags
    & (Join-Path $PSScriptRoot 'build-release.ps1')
} finally {
    $env:RUSTFLAGS = $previousFlags
    Pop-Location
}
