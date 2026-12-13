<#
    Build Windows release packages from one shared Cargo build.

    Portable ZIP (default): .\scripts\build-windows.ps1
    MSI installer:          .\scripts\build-windows.ps1 -Package msi
    Both packages:          .\scripts\build-windows.ps1 -Package all

    MSI prerequisite (once per machine):
        dotnet tool install --global wix --version 5.0.2
        wix extension add -g WixToolset.UI.wixext
#>
[CmdletBinding()]
param(
    [ValidateSet("portable", "msi", "all")]
    [string]$Package = "portable",
    [string]$Version = "0.1.0"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

Write-Host "==> Building release binaries" -ForegroundColor Cyan
cargo build --locked --release --bins
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

if ($Package -in @("portable", "all")) {
    $dest = Join-Path $root "dist\Open-MyDesk-portable"
    $dataFolders = "open-mydesk-data", "remotedesk-portable-data", "remotedesk-data"
    if (Test-Path -LiteralPath $dest) {
        Get-ChildItem -LiteralPath $dest -Force |
            Where-Object { $_.Name -notin $dataFolders } |
            Remove-Item -Recurse -Force
    }
    New-Item -ItemType Directory -Force -Path $dest | Out-Null

    Copy-Item "target\release\open-mydesk.exe" (Join-Path $dest "Open-MyDesk.exe")
    Copy-Item "target\release\open-mydesk-server.exe" (Join-Path $dest "Open-MyDesk-Server.exe")
    Copy-Item "README.md" $dest
    New-Item -ItemType Directory -Force -Path (Join-Path $dest "docs") | Out-Null
    Copy-Item "docs\P2P.md", "docs\NATIVE.md", "docs\PROJECT.md" (Join-Path $dest "docs")
    New-Item -ItemType Directory -Force -Path (Join-Path $dest "scripts") | Out-Null
    Copy-Item "scripts\start-p2p-signaling.ps1", "scripts\Caddyfile.example" (Join-Path $dest "scripts")

    Set-Content -Path (Join-Path $dest "portable.txt") -Encoding utf8 -Value @"
This file switches Open-MyDesk into portable mode: the desktop app stores its
data in the open-mydesk-data folder beside these executables (and the
relay server in remotedesk-data) instead of in %APPDATA%. Delete it to use the
per-user location instead.
"@

    $zip = Join-Path $root "dist\Open-MyDesk-portable.zip"
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
    Get-ChildItem -LiteralPath $dest |
        Where-Object { $_.Name -notin $dataFolders } |
        Compress-Archive -DestinationPath $zip

    Write-Host "==> Portable folder: $dest" -ForegroundColor Green
    Write-Host "==> Portable ZIP:    $zip" -ForegroundColor Green
}

if ($Package -in @("msi", "all")) {
    $wix = Get-Command wix -ErrorAction SilentlyContinue
    if (-not $wix) {
        throw "The 'wix' tool is not installed. Run once: dotnet tool install --global wix --version 5.0.2"
    }

    New-Item -ItemType Directory -Force -Path (Join-Path $root "dist") | Out-Null
    $out = Join-Path $root "dist\Open-MyDesk-$Version.msi"
    Write-Host "==> Building MSI -> $out" -ForegroundColor Cyan
    wix build (Join-Path $root "installer\Open-MyDesk.wxs") -arch x64 -o $out
    if ($LASTEXITCODE -ne 0) { throw "wix build failed" }
    Write-Host "==> MSI: $out" -ForegroundColor Green
}
