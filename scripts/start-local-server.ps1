$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$server = Join-Path $root 'Open-MyDesk-Server.exe'
$data = Join-Path $root 'remotedesk-data'

if (-not (Test-Path -LiteralPath $server)) {
    throw "找不到 $server。請先從 dist\Open-MyDesk 套件根目錄執行，或將 Open-MyDesk-Server.exe 複製到此目錄。"
}

New-Item -ItemType Directory -Force -Path $data | Out-Null
& $server --listen '0.0.0.0:9001' --data $data

