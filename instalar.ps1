# Compila y copia el programa a %LOCALAPPDATA%\Programs\mic-filtros (si está en marcha, lo cierra
# y lo vuelve a abrir). «Arrancar con Windows» apunta a esa copia, no a target\release.
# Uso: powershell -ExecutionPolicy Bypass -File instalar.ps1
$ErrorActionPreference = 'Stop'
$env:Path += ";$env:USERPROFILE\.cargo\bin"
Push-Location $PSScriptRoot
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw 'cargo build falló' }
    $destino = Join-Path $env:LOCALAPPDATA 'Programs\mic-filtros'
    New-Item -ItemType Directory -Force $destino | Out-Null
    $exe = Join-Path $destino 'mic-filtros.exe'
    $enMarcha = @(Get-Process mic-filtros -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe })
    $enMarcha | Stop-Process -Force
    Start-Sleep -Milliseconds 500
    Copy-Item target\release\mic-filtros.exe $exe -Force
    Write-Host "Instalado en $exe"
    if ($enMarcha.Count -gt 0) { Start-Process $exe; Write-Host 'Vuelto a arrancar.' }
} finally {
    Pop-Location
}
