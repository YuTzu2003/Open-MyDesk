<#
    Builds the Open-MyDesk MSI installer.

    One-time prerequisite (requires internet, run once per machine):
        dotnet tool install --global wix --version 5.0.2
        wix extension add -g WixToolset.UI.wixext

    Then from the repository root:
        .\scripts\build-msi.ps1

    Output: dist\Open-MyDesk-0.1.0.msi
#>
[CmdletBinding()]
param(
    [string]$Version = "0.1.0"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

Write-Host "==> Building release binaries" -ForegroundColor Cyan
cargo build --release --bins
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

$wix = Get-Command wix -ErrorAction SilentlyContinue
if (-not $wix) {
    throw "The 'wix' tool is not installed. Run once: dotnet tool install --global wix --version 5.0.2"
}

New-Item -ItemType Directory -Force -Path (Join-Path $root "dist") | Out-Null
$out = Join-Path $root "dist\Open-MyDesk-$Version.msi"

Write-Host "==> Building MSI -> $out" -ForegroundColor Cyan
wix build (Join-Path $root "installer\Open-MyDesk.wxs") -arch x64 -o $out
if ($LASTEXITCODE -ne 0) { throw "wix build failed" }

Write-Host "==> Done: $out" -ForegroundColor Green
