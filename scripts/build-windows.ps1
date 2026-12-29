# Builds dist\FlowBar: FlowBar.exe, its rill core and the license files, ready to zip.
# Usage: .\scripts\build-windows.ps1 -Core C:\path\rill.exe [-Target aarch64-pc-windows-msvc]
#        [-Geo <directory from scripts/fetch-geo.sh>]
# The notices scripts/build-core.sh puts beside the core (LICENSE-RILL-THIRD-PARTY.txt,
# LICENSE-WINTUN.txt) are bundled when present.
param(
    [string]$Core,
    [string]$Target,
    [string]$Geo
)
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)

if (-not $Core) {
    $Core = @('.agent-artifacts\core\rill.exe', '..\rill\target\release\rill.exe') |
        Where-Object { Test-Path $_ -PathType Leaf } | Select-Object -First 1
}
if (-not $Core) {
    $found = Get-Command rill.exe -CommandType Application -ErrorAction SilentlyContinue
    if (-not $found) {
        throw '请指定 rill.exe 路径：.\scripts\build-windows.ps1 -Core C:\path\rill.exe'
    }
    $Core = $found.Source
}
$arguments = @('build', '--release', '--locked')
$output = 'target\release'
if ($Target) {
    $arguments += @('--target', $Target)
    $output = "target\$Target\release"
}
cargo @arguments
if ($LASTEXITCODE) { exit $LASTEXITCODE }

New-Item -ItemType Directory -Force dist | Out-Null
$staging = Join-Path dist ".pack-$([guid]::NewGuid())"
$app = Join-Path $staging 'FlowBar'
New-Item -ItemType Directory -Force $app | Out-Null
try {
    Copy-Item "$output\flowbar.exe" "$app\FlowBar.exe"
    Copy-Item $Core "$app\rill.exe"
    # Not a program: lets older mihomo-based releases recognise this package when they update,
    # and the uninstaller they left recognise the directory.
    Copy-Item Resources\legacy-core-placeholder.txt "$app\mihomo.exe"
    Copy-Item Resources\THIRD_PARTY.md, Resources\LICENSE-RILL, Resources\NOTICE-RILL, Resources\LICENSE-GPL-3.0 $app
    $coreDirectory = Split-Path (Resolve-Path $Core)
    foreach ($notice in 'LICENSE-RILL-THIRD-PARTY.txt', 'LICENSE-WINTUN.txt', 'CORE-REVISION.txt') {
        if (Test-Path "$coreDirectory\$notice") { Copy-Item "$coreDirectory\$notice" $app }
    }
    if ($Geo) { Copy-Item "$Geo\geoip.metadb", "$Geo\GeoSite.dat" $app }
    $licenseArguments = @('scripts\licenses.py', "$app\LICENSE-RUST-DEPENDENCIES.txt")
    if ($Target) { $licenseArguments += $Target }
    python @licenseArguments
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    # A cross-built executable cannot run here.
    $native = -not $Target -or ($Target -like 'aarch64*') -eq ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64')
    if ($native) {
        if ((& "$app\rill.exe" --version) -notlike 'rill *' -or $LASTEXITCODE) { throw '无效的 rill 内核' }
        & "$app\FlowBar.exe" --version | Out-Host
        if ($LASTEXITCODE) { exit $LASTEXITCODE }
    }
    if (Test-Path dist\FlowBar) { Remove-Item -Recurse -Force dist\FlowBar }
    Move-Item $app dist\FlowBar
} finally {
    Remove-Item -Recurse -Force $staging -ErrorAction SilentlyContinue
}
Write-Host "已生成：$((Resolve-Path dist\FlowBar).Path)"
