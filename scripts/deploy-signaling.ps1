<#
    Deploys the ID coordination service to your own Cloudflare account (the free
    plan is enough) and builds a portable package that already points to it.

    The first run opens a browser so you can sign in to Cloudflare, and may ask
    you to choose a workers.dev name. From the repository root:
        .\scripts\deploy-signaling.ps1
#>
[CmdletBinding()]
param([switch]$SkipPackage)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$outputFile = Join-Path ([IO.Path]::GetTempPath()) "remotedesk-deploy-$PID.ndjson"

Push-Location (Join-Path $root "cloud\signaling")
try {
    npm.cmd install --no-audit --no-fund
    if ($LASTEXITCODE -ne 0) { throw "npm install failed" }
    # Wrangler reports the address here, which keeps its prompts interactive.
    $env:WRANGLER_OUTPUT_FILE_PATH = $outputFile
    npx.cmd wrangler deploy
    if ($LASTEXITCODE -ne 0) { throw "Deployment failed" }
    $deploy = Get-Content $outputFile -Encoding utf8 | ForEach-Object { ConvertFrom-Json $_ } |
        Where-Object { $_.type -eq "deploy" } | Select-Object -Last 1
}
finally {
    $env:WRANGLER_OUTPUT_FILE_PATH = $null
    Remove-Item $outputFile -ErrorAction SilentlyContinue
    Pop-Location
}
$address = $deploy.targets | Where-Object { $_ -match "workers\.dev" } | Select-Object -First 1
if (-not $address) { throw "Deployed, but no workers.dev address was reported" }
$hostName = ($address -replace "^https?://", "").TrimEnd("/")

# A new workers.dev name can take a few minutes to become reachable.
$healthy = $false
for ($i = 0; $i -lt 30 -and -not $healthy; $i++) {
    try {
        $reply = Invoke-WebRequest "https://$hostName/healthz" -UseBasicParsing -TimeoutSec 10
        $healthy = $reply.StatusCode -eq 200
    } catch { Start-Sleep -Seconds 5 }
}
if (-not $healthy) { Write-Warning "https://$hostName/healthz does not answer yet; try it again later." }

# Written without a BOM, which the app's JSON parser would reject.
[IO.File]::WriteAllText((Join-Path $root "network-config.json"), "{`n  `"signal_url`": `"wss://$hostName`"`n}`n")
Write-Host "==> Coordination service: wss://$hostName" -ForegroundColor Green
if (-not $SkipPackage) { & (Join-Path $PSScriptRoot "make-portable.ps1") }
