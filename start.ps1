# Tomika Korea — запуск одной командой (Windows, PowerShell). Нужен Docker Desktop.
#   powershell -ExecutionPolicy Bypass -File .\start.ps1          поднять всё и открыть сайт
#   powershell -ExecutionPolicy Bypass -File .\start.ps1 stop     остановить
#   powershell -ExecutionPolicy Bypass -File .\start.ps1 reset    остановить и удалить базу
param([string]$Action = "")
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot
$Url = "http://localhost:3000"

function Compose { docker compose --profile app @args; if ($LASTEXITCODE -ne 0) { throw "docker compose $args завершился с ошибкой" } }

if ($Action -eq "stop")  { Compose down; exit 0 }
if ($Action -eq "reset") { Compose down -v; Remove-Item .env -ErrorAction SilentlyContinue; Write-Host "База и .env удалены."; exit 0 }

if (-not (Get-Command docker -ErrorAction SilentlyContinue)) { Write-Host "Нужен Docker Desktop: https://docs.docker.com/desktop/" -ForegroundColor Red; exit 1 }
# Windows PowerShell 5.1 turns redirected native stderr into errors; with "Stop" that would throw here.
$ErrorActionPreference = "Continue"
docker info *> $null
$dockerRunning = ($LASTEXITCODE -eq 0)
$ErrorActionPreference = "Stop"
if (-not $dockerRunning) { Write-Host "Docker Desktop не запущен. Откройте его, дождитесь статуса Engine running и повторите." -ForegroundColor Red; exit 1 }

function RandomHex([int]$bytes) {
  $buf = New-Object byte[] $bytes
  (New-Object System.Security.Cryptography.RNGCryptoServiceProvider).GetBytes($buf)
  -join ($buf | ForEach-Object { $_.ToString("x2") })
}

if (-not (Test-Path .env)) {
  $secret = RandomHex 32
  $password = RandomHex 8
  $lines = (Get-Content .env.example -Encoding UTF8) |
    ForEach-Object { $_ -replace '^AUTH_SECRET=.*', "AUTH_SECRET=$secret" -replace '^SEED_OWNER_PASSWORD=.*', "SEED_OWNER_PASSWORD=$password" }
  # UTF-8 without BOM: Docker Compose does not expect a BOM in env files.
  [System.IO.File]::WriteAllLines((Join-Path $PSScriptRoot ".env"), [string[]]$lines, (New-Object System.Text.UTF8Encoding $false))
  Write-Host "Создан .env с новым AUTH_SECRET и паролем владельца."
}

Write-Host "Сборка и запуск (первый раз — около 10 минут)..."
Compose up -d --build

Write-Host -NoNewline "Жду сервер"
$ready = $false
for ($i = 0; $i -lt 120; $i++) {
  try { Invoke-WebRequest "$Url/healthz" -UseBasicParsing -TimeoutSec 2 | Out-Null; $ready = $true; break } catch { Write-Host -NoNewline "."; Start-Sleep 2 }
}
if (-not $ready) { Write-Error "Сервер не ответил. Логи: docker compose logs app"; exit 1 }
Write-Host " — готов."

Write-Host "Тарифы, владелец и демо-данные..."
Compose run --rm --entrypoint /app/seed app

$envLines = Get-Content .env -Encoding UTF8
$email = ($envLines | Where-Object { $_ -match '^SEED_OWNER_EMAIL=' }) -replace '^SEED_OWNER_EMAIL=', ''
$pass = ($envLines | Where-Object { $_ -match '^SEED_OWNER_PASSWORD=' }) -replace '^SEED_OWNER_PASSWORD=', ''
Write-Host ""
Write-Host "Готово."
Write-Host "  Сайт:     $Url"
Write-Host "  Тарифы:   $Url/pricing"
Write-Host "  Админка:  $Url/admin"
Write-Host "  Вход:     $email / $pass"
Write-Host "  Письма:   http://localhost:8025"
Write-Host "Остановить: powershell -ExecutionPolicy Bypass -File .\start.ps1 stop"
Start-Process $Url
