# Builds dist\FreeFlow-Setup.exe — the single file you copy to another machine.
#
#   powershell -ExecutionPolicy Bypass -File build-installer.ps1
#   ... -SkipApp     reuse dist\freeflow.exe instead of rebuilding the app
#   ... -DebugBuild  build the installer with a console window (for testing)
param([switch]$SkipApp, [switch]$DebugBuild)
$ErrorActionPreference = "Stop"
$root = $PSScriptRoot
Write-Host "FreeFlow installer build" -ForegroundColor Cyan

# 1) app exe
New-Item -ItemType Directory -Path "$root\dist" -Force | Out-Null
if (-not $SkipApp) {
    Write-Host "  собираю freeflow.exe…"
    Push-Location $root
    & cargo build --release
    if ($LASTEXITCODE -ne 0) { Pop-Location; throw "cargo build (app) не прошёл" }
    Pop-Location
    Copy-Item "$root\target\release\freeflow.exe" "$root\dist\freeflow.exe" -Force
}
if (-not (Test-Path "$root\dist\freeflow.exe")) { throw "нет dist\freeflow.exe" }

# 2) staging — exactly what lands on the target machine
$stage = Join-Path $env:TEMP "ff-stage"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Path "$stage\server" -Force | Out-Null

Copy-Item "$root\dist\freeflow.exe" "$stage\freeflow.exe"
Copy-Item "$root\launch-freeflow.vbs", "$root\open-panel.vbs", "$root\README.md" $stage
Copy-Item "$root\assets" "$stage\assets" -Recurse
foreach ($f in "whisper_server.py", "dashboard.py", "dashboard.html", "requirements.txt") {
    Copy-Item "$root\server\$f" "$stage\server\$f"
}

# 3) payload
$payload = "$root\installer\payload.zip"
if (Test-Path $payload) { Remove-Item $payload -Force }
Compress-Archive -Path "$stage\*" -DestinationPath $payload -CompressionLevel Optimal
$mb = [math]::Round((Get-Item $payload).Length / 1MB, 1)
Write-Host "  payload.zip — $mb МБ"

# 4) installer exe
Push-Location "$root\installer"
if ($DebugBuild) { & cargo build } else { & cargo build --release }
if ($LASTEXITCODE -ne 0) { Pop-Location; throw "cargo build (installer) не прошёл" }
Pop-Location

$built = if ($DebugBuild) { "$root\installer\target\debug\FreeFlow-Setup.exe" }
         else { "$root\installer\target\release\FreeFlow-Setup.exe" }
Copy-Item $built "$root\dist\FreeFlow-Setup.exe" -Force
Remove-Item $stage -Recurse -Force

$mb = [math]::Round((Get-Item "$root\dist\FreeFlow-Setup.exe").Length / 1MB, 1)
Write-Host "`nГотово: dist\FreeFlow-Setup.exe — $mb МБ" -ForegroundColor Green
