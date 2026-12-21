# Genera las imágenes PNG del plugin del Stream Deck (el micro blanco del icono de la bandeja).
# Uso: powershell -ExecutionPolicy Bypass -File streamdeck\iconos.ps1
Add-Type -AssemblyName System.Drawing
$destino = Join-Path $PSScriptRoot 'com.cali.micfiltros.sdPlugin\images'
New-Item -ItemType Directory -Force $destino | Out-Null

function Dibujar([int]$n, [string]$fichero, [int[]]$fondo, [bool]$circulo, [bool]$tachado) {
    $bmp = New-Object Drawing.Bitmap $n, $n
    $g = [Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = 'AntiAlias'
    $g.Clear([Drawing.Color]::Transparent)
    $s = $n / 32.0
    if ($fondo) {
        $b = New-Object Drawing.SolidBrush ([Drawing.Color]::FromArgb(255, $fondo[0], $fondo[1], $fondo[2]))
        if ($circulo) { $g.FillEllipse($b, 0.5 * $s, 0.5 * $s, 31 * $s, 31 * $s) } else { $g.FillRectangle($b, 0, 0, $n, $n) }
    }
    $blanco = [Drawing.Brushes]::White
    $lapiz = New-Object Drawing.Pen ([Drawing.Color]::White), (1.6 * $s)
    # Cápsula
    $g.FillEllipse($blanco, 11.8 * $s, 5.8 * $s, 8.4 * $s, 8.4 * $s)
    $g.FillRectangle($blanco, 11.8 * $s, 10 * $s, 8.4 * $s, 4 * $s)
    $g.FillEllipse($blanco, 11.8 * $s, 9.8 * $s, 8.4 * $s, 8.4 * $s)
    # Arco
    $g.DrawArc($lapiz, 8.9 * $s, 6.9 * $s, 14.2 * $s, 14.2 * $s, 0, 180)
    # Pie y base
    $g.FillRectangle($blanco, 15 * $s, 21.5 * $s, 2 * $s, 3.5 * $s)
    $g.FillRectangle($blanco, 11.5 * $s, 24.5 * $s, 9 * $s, 1.7 * $s)
    if ($tachado) {
        $t = New-Object Drawing.Pen ([Drawing.Color]::White), (2.6 * $s)
        $g.DrawLine($t, 6 * $s, 6 * $s, 26 * $s, 26 * $s)
    }
    $bmp.Save((Join-Path $destino $fichero), [Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()
}

$verde = 46, 160, 90
$rojo = 205, 45, 45
$gris = 60, 60, 60
Dibujar 256 'plugin.png' $verde $true $false
Dibujar 512 'plugin@2x.png' $verde $true $false
Dibujar 28 'category.png' $null $false $false
Dibujar 56 'category@2x.png' $null $false $false
Dibujar 20 'action.png' $null $false $false
Dibujar 40 'action@2x.png' $null $false $false
Dibujar 72 'key.png' $gris $false $false
Dibujar 144 'key@2x.png' $gris $false $false
Dibujar 72 'key-silenciado.png' $rojo $false $true
Dibujar 144 'key-silenciado@2x.png' $rojo $false $true
"Imágenes en $destino"
