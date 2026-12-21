# Draws the installer's side and header pictures from the app icon, at twice the size NSIS
# asks for (it scales them to the window, so a larger picture stays sharp on high-DPI screens).
# Run from the repo root:  powershell -NoProfile -ExecutionPolicy Bypass -File scripts\windows\make-installer-art.ps1
Add-Type -AssemblyName System.Drawing
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$win = Join-Path $root 'apps\desktop\src-tauri\windows'
$icon = [Drawing.Image]::FromFile((Join-Path $root 'apps\desktop\src-tauri\icons\icon.png'))
$S = 2

function New-Canvas([int]$w, [int]$h) {
    $bmp = New-Object Drawing.Bitmap ($w * $S), ($h * $S), ([Drawing.Imaging.PixelFormat]::Format24bppRgb)
    $g = [Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = 'AntiAlias'
    $g.InterpolationMode = 'HighQualityBicubic'
    $g.PixelOffsetMode = 'HighQuality'
    $g.TextRenderingHint = 'AntiAliasGridFit'
    return @($bmp, $g)
}

# Side picture: 164 x 314 (before scaling).
$bmp, $g = New-Canvas 164 314
$grad = New-Object Drawing.Drawing2D.LinearGradientBrush ([Drawing.Point]::new(0, 0)), ([Drawing.Point]::new(164 * $S, 314 * $S)), ([Drawing.Color]::FromArgb(0x14, 0x60, 0x7F)), ([Drawing.Color]::FromArgb(0x0B, 0x26, 0x41))
$g.FillRectangle($grad, 0, 0, 164 * $S, 314 * $S)
$tile = 115 * $S
$g.DrawImage($icon, [int]((164 * $S - $tile) / 2), (102 * $S), $tile, $tile)
$font = New-Object Drawing.Font 'Segoe UI', (15 * $S), ([Drawing.FontStyle]::Bold), ([Drawing.GraphicsUnit]::Pixel)
$fmt = New-Object Drawing.StringFormat
$fmt.Alignment = 'Center'
$g.DrawString('Uggla', $font, [Drawing.Brushes]::White, [Drawing.RectangleF]::new(0, 232 * $S, 164 * $S, 30 * $S), $fmt)
$bmp.Save((Join-Path $win 'sidebar.bmp'), [Drawing.Imaging.ImageFormat]::Bmp)
$g.Dispose(); $bmp.Dispose()

# Header picture: 150 x 57, icon at the right on white.
$bmp, $g = New-Canvas 150 57
$g.Clear([Drawing.Color]::White)
$g.DrawImage($icon, (98 * $S), (4 * $S), (49 * $S), (49 * $S))
$bmp.Save((Join-Path $win 'header.bmp'), [Drawing.Imaging.ImageFormat]::Bmp)
$g.Dispose(); $bmp.Dispose(); $icon.Dispose()
"wrote sidebar.bmp and header.bmp"
