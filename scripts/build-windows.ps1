<#
    Build Windows release packages.

    Standalone EXE (default): .\scripts\build-windows.ps1
    MSI installer:            .\scripts\build-windows.ps1 -Package msi
    Both packages:            .\scripts\build-windows.ps1 -Package all

    MSI prerequisite (once per machine):
        dotnet tool install --global wix --version 5.0.2
        wix extension add -g WixToolset.UI.wixext
#>
[CmdletBinding()]
param(
    [ValidateSet("exe", "msi", "all")]
    [string]$Package = "exe",
    [string]$Version = "1.0.0"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

Write-Host "==> Building release binaries" -ForegroundColor Cyan
cargo build --locked --release --bins
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

if ($Package -in @("exe", "all")) {
    $out = Join-Path $root "dist\Installers\Windows\Open-MyDesk.exe"
    New-Item -ItemType Directory -Force -Path (Split-Path $out) | Out-Null
    Copy-Item "target\release\open-mydesk.exe" $out -Force
    Write-Host "==> Standalone EXE: $out" -ForegroundColor Green
}

if ($Package -in @("msi", "all")) {
    $wix = Get-Command wix -ErrorAction SilentlyContinue
    if (-not $wix) {
        throw "The 'wix' tool is not installed. Run once: dotnet tool install --global wix --version 5.0.2"
    }
    $outputDir = Join-Path $root "dist\Installers\Windows"
    New-Item -ItemType Directory -Force -Path $outputDir | Out-Null
    $msi = Join-Path $outputDir "Open-MyDesk-$Version.msi"
    wix build (Join-Path $root "installer\Open-MyDesk.wxs") -arch x64 -o $msi
    if ($LASTEXITCODE -ne 0) { throw "wix build failed" }
    Write-Host "==> MSI installer: $msi" -ForegroundColor Green
}
