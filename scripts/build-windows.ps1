[CmdletBinding()]
param(
    [ValidateSet("exe", "msi", "all")]
    [string]$Package = "exe",
    [string]$Version = "2.0.7"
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
    wix build (Join-Path $root "installer\Open-MyDesk.wxs") -d "ProductVersion=$Version" -arch x64 -o $msi
    if ($LASTEXITCODE -ne 0) { throw "wix build failed" }
    Write-Host "==> MSI installer: $msi" -ForegroundColor Green
}
