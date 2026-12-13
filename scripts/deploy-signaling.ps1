<#
    把連線伺服器部署到你自己的 Cloudflare 帳號（免費方案即可），並產生一個網址。
    把網址填到軟體的「設定 → 連線 → 伺服器網址」，兩台電腦填同一個。

    網址裡含有隨機金鑰，只有拿到完整網址的人才能使用，請勿公開。
    它只存在你電腦上的 server-url.txt，不會上傳到 GitHub，也不會放進 exe。

    在專案根目錄執行，第一次會開啟瀏覽器請你登入 Cloudflare：
        .\scripts\deploy-signaling.ps1

    網址外流時更換金鑰，舊網址會立即失效：
        .\scripts\deploy-signaling.ps1 -NewKey
#>
[CmdletBinding()]
param([switch]$NewKey)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$urlFile = Join-Path $root "server-url.txt"
$outputFile = Join-Path ([IO.Path]::GetTempPath()) "open-mydesk-deploy-$PID.ndjson"
$secretsFile = Join-Path ([IO.Path]::GetTempPath()) "open-mydesk-secrets-$PID.json"

# Deploying again keeps the address that the computers already use.
$key = $null
if (-not $NewKey -and (Test-Path $urlFile)) {
    if ((Get-Content $urlFile -Raw) -match "^wss://[^/\s]+/([A-Za-z0-9_-]{32,})\s*$") { $key = $Matches[1] }
}
if (-not $key) {
    $bytes = New-Object byte[] 24
    $random = [Security.Cryptography.RandomNumberGenerator]::Create()
    $random.GetBytes($bytes)
    $random.Dispose()
    $key = [Convert]::ToBase64String($bytes).Replace("+", "-").Replace("/", "_")
}

Push-Location (Join-Path $root "cloud\signaling")
try {
    npm.cmd install --no-audit --no-fund
    if ($LASTEXITCODE -ne 0) { throw "npm install 失敗" }
    [IO.File]::WriteAllText($secretsFile, "{`"ACCESS_KEY`":`"$key`"}")
    # Wrangler reports the address here, which keeps its prompts interactive.
    $env:WRANGLER_OUTPUT_FILE_PATH = $outputFile
    npx.cmd wrangler deploy --secrets-file $secretsFile
    if ($LASTEXITCODE -ne 0) { throw "部署失敗" }
    $deploy = Get-Content $outputFile -Encoding utf8 | ForEach-Object { ConvertFrom-Json $_ } |
        Where-Object { $_.type -eq "deploy" } | Select-Object -Last 1
}
finally {
    $env:WRANGLER_OUTPUT_FILE_PATH = $null
    Remove-Item $outputFile, $secretsFile -ErrorAction SilentlyContinue
    Pop-Location
}
$address = $deploy.targets | Where-Object { $_ -match "workers\.dev" } | Select-Object -First 1
if (-not $address) { throw "已部署，但 Cloudflare 沒有回報 workers.dev 網址" }
$hostName = ($address -replace "^https?://", "").TrimEnd("/")
$url = "wss://$hostName/$key"
[IO.File]::WriteAllText($urlFile, "$url`r`n")

# A new workers.dev name can take a few minutes to become reachable. With the
# right key the service asks for a WebSocket (426) instead of denying itself.
Write-Host "==> 等待伺服器生效" -ForegroundColor Cyan
$ready = $false
for ($i = 0; $i -lt 30 -and -not $ready; $i++) {
    try {
        Invoke-WebRequest "https://$hostName/$key/ws" -UseBasicParsing -TimeoutSec 10 | Out-Null
    } catch {
        $ready = $_.Exception.Response -and [int]$_.Exception.Response.StatusCode -eq 426
        if (-not $ready) { Start-Sleep -Seconds 5 }
    }
}

Write-Host ""
if ($ready) { Write-Host "==> 完成，這是你的伺服器網址：" -ForegroundColor Green }
else { Write-Warning "已部署，但伺服器還沒有回應，請過幾分鐘再使用。這是你的伺服器網址：" }
Write-Host ""
Write-Host "    $url" -ForegroundColor Yellow
Write-Host ""
try { Set-Clipboard $url; Write-Host "已複製，可以直接貼上。" } catch { }
Write-Host "填到軟體的「設定 → 連線 → 伺服器網址」，兩台電腦填同一個。"
Write-Host "網址也存在 $urlFile。請勿公開；外流時加上 -NewKey 重新執行即可更換。"
