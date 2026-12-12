[CmdletBinding()]
param(
    [string]$Listen = '127.0.0.1:9001',
    [string]$DataDirectory
)

$ErrorActionPreference = 'Stop'
$packageRoot = Split-Path -Parent $PSScriptRoot
$serverPath = Join-Path $packageRoot 'Open-MyDesk-Server.exe'
if (-not (Test-Path -LiteralPath $serverPath)) {
    $serverPath = Join-Path $packageRoot 'target\release\open-mydesk-server.exe'
}
if (-not (Test-Path -LiteralPath $serverPath)) {
    throw 'Build the release server or run this script from the portable package.'
}
if (-not $DataDirectory) { $DataDirectory = Join-Path $packageRoot 'signaling-data' }
New-Item -ItemType Directory -Force -Path $DataDirectory | Out-Null
Write-Host "Starting direct-only P2P signaling on $Listen"
Write-Host 'Desktop payload relay is disabled. For internet access, put Caddy with HTTPS in front of this listener.'
& $serverPath --listen $Listen --data $DataDirectory
if ($LASTEXITCODE -ne 0) { throw "Signaling exited with code $LASTEXITCODE" }
