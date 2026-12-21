# Compila y copia el programa a %LOCALAPPDATA%\Programs\hyper-voice (si está en marcha, lo cierra
# y lo vuelve a abrir). «Arrancar con Windows» apunta a esa copia, no a target\release.
# Uso: powershell -ExecutionPolicy Bypass -File instalar.ps1
$ErrorActionPreference = 'Stop'
$env:Path += ";$env:USERPROFILE\.cargo\bin"
Push-Location $PSScriptRoot
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw 'cargo build falló' }
    $destino = Join-Path $env:LOCALAPPDATA 'Programs\hyper-voice'
    New-Item -ItemType Directory -Force $destino | Out-Null
    $exe = Join-Path $destino 'hyper-voice.exe'
    $enMarcha = @(Get-Process hyper-voice -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe })
    # Antes se llamaba «mic-filtros»: se cierra y se borra esa copia (la config la trae el programa).
    $viejo = Join-Path $env:LOCALAPPDATA 'Programs\mic-filtros'
    $enMarcha += @(Get-Process mic-filtros -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$viejo\*" })
    $enMarcha | Stop-Process -Force
    Start-Sleep -Milliseconds 500
    Copy-Item target\release\hyper-voice.exe $exe -Force
    if (Test-Path $viejo) { Remove-Item -Recurse -Force $viejo }
    Write-Host "Instalado en $exe"
    if ($enMarcha.Count -gt 0) { Start-Process $exe; Write-Host 'Vuelto a arrancar.' }
} finally {
    Pop-Location
}
