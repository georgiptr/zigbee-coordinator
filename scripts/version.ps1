# Prints the repository version after checking that both apps declare the same one.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
function Get-Version([string] $Path, [string] $Name) {
    $text = [IO.File]::ReadAllText((Join-Path $repo $Path))
    $match = [regex]::Match($text, "(?m)^name = `"$([regex]::Escape($Name))`"\r?\nversion = `"([^`"]+)`"")
    if (-not $match.Success) { throw "Cannot read the version from $Path." }
    $match.Groups[1].Value
}
$coordinator = Get-Version 'coordinator/Cargo.toml' 'zigbee-coordinator'
$configurator = Get-Version 'configurator/pyproject.toml' 'zigbee-maintenance'
if ($coordinator -ne $configurator) {
    throw "Version mismatch: Coordinator $coordinator, Configurator $configurator."
}
if ($coordinator -notmatch '\A\d+\.\d+\.\d+\z') { throw "Version $coordinator is not MAJOR.MINOR.PATCH." }
$coordinator
