<#
    Builds a self-contained portable Open-MyDesk folder and ZIP.

    The portable build drops a 'portable.txt' marker next to the executables.
    When that marker is present, the desktop app keeps ALL of its data (config,
    device ID, DPAPI-protected secrets, logs) in an 'open-mydesk-data'
    folder beside the executables instead of in %APPDATA%; the relay server
    keeps its SQLite database in a separate 'remotedesk-data' folder beside the
    exe. Copy or move the whole folder (USB stick, another PC) and it carries
    its own databases with it.

    Note: secrets are protected with Windows DPAPI bound to the Windows user
    that saved them. Moving a portable folder to a different Windows user or PC
    means the saved password/token cannot be decrypted there; Open-MyDesk detects
    this and re-registers / asks for the password again automatically.

    From the repository root:
        .\scripts\make-portable.ps1

    Output: dist\Open-MyDesk-portable\  and  dist\Open-MyDesk-portable.zip
#>
[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

Write-Host "==> Building release binaries" -ForegroundColor Cyan
cargo build --release --bins
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

$dest = Join-Path $root "dist\Open-MyDesk-portable"
# Keep the data of a copy that is in use: its device ID and saved computers.
$dataFolders = "open-mydesk-data", "remotedesk-portable-data", "remotedesk-data"
if (Test-Path $dest) {
    Get-ChildItem $dest -Force | Where-Object { $_.Name -notin $dataFolders } | Remove-Item -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $dest | Out-Null

Copy-Item "target\release\open-mydesk.exe"        (Join-Path $dest "Open-MyDesk.exe")
Copy-Item "target\release\open-mydesk-server.exe" (Join-Path $dest "Open-MyDesk-Server.exe")
Copy-Item "README.md"                            $dest
Copy-Item "auth-config.example.json"             $dest
Copy-Item "network-config.example.json"          $dest
# Written by deploy-signaling.ps1; makes the package work across networks.
if (Test-Path "network-config.json") { Copy-Item "network-config.json" $dest }
New-Item -ItemType Directory -Force -Path (Join-Path $dest "docs") | Out-Null
Copy-Item "docs\AUTH_SETUP.md" (Join-Path $dest "docs")
Copy-Item "docs\P2P.md" (Join-Path $dest "docs")
New-Item -ItemType Directory -Force -Path (Join-Path $dest "scripts") | Out-Null
Copy-Item "scripts\start-p2p-signaling.ps1","scripts\Caddyfile.example" (Join-Path $dest "scripts")

# Marker that switches the app into portable (data-beside-exe) mode.
Set-Content -Path (Join-Path $dest "portable.txt") -Encoding utf8 -Value @"
This file switches Open-MyDesk into portable mode: the desktop app stores its
data in the open-mydesk-data folder beside these executables (and the
relay server in remotedesk-data) instead of in %APPDATA%. Delete it to use the
per-user location instead.
"@

$zip = Join-Path $root "dist\Open-MyDesk-portable.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
# The ZIP is for other computers, so it never contains this one's data.
Get-ChildItem $dest | Where-Object { $_.Name -notin $dataFolders } | Compress-Archive -DestinationPath $zip

Write-Host "==> Done:" -ForegroundColor Green
Write-Host "    Folder: $dest"
Write-Host "    Zip:    $zip"
