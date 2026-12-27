$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

function New-ImageIIconBitmap([int]$Size) {
    $bitmap = [System.Drawing.Bitmap]::new($Size, $Size)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $graphics.ScaleTransform($Size / 256.0, $Size / 256.0)
    $path = [System.Drawing.Drawing2D.GraphicsPath]::new()
    $path.AddArc(8, 8, 64, 64, 180, 90)
    $path.AddArc(184, 8, 64, 64, 270, 90)
    $path.AddArc(184, 184, 64, 64, 0, 90)
    $path.AddArc(8, 184, 64, 64, 90, 90)
    $path.CloseFigure()
    $background = [System.Drawing.Drawing2D.LinearGradientBrush]::new(
        [System.Drawing.Point]::new(0, 0), [System.Drawing.Point]::new(256, 256),
        [System.Drawing.ColorTranslator]::FromHtml('#263C54'),
        [System.Drawing.ColorTranslator]::FromHtml('#131B29'))
    $graphics.FillPath($background, $path)
    $frame = [System.Drawing.Pen]::new([System.Drawing.ColorTranslator]::FromHtml('#61BBFF'), 12)
    $frame.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round
    $graphics.DrawRectangle($frame, 43, 52, 170, 152)
    $sun = [System.Drawing.SolidBrush]::new([System.Drawing.ColorTranslator]::FromHtml('#BEE4FF'))
    $graphics.FillEllipse($sun, 151, 78, 31, 31)
    $backMountain = [System.Drawing.SolidBrush]::new([System.Drawing.ColorTranslator]::FromHtml('#4079AE'))
    $graphics.FillPolygon($backMountain, [System.Drawing.PointF[]]@(
        [System.Drawing.PointF]::new(102, 185), [System.Drawing.PointF]::new(156, 126),
        [System.Drawing.PointF]::new(200, 185)))
    $frontMountain = [System.Drawing.SolidBrush]::new([System.Drawing.ColorTranslator]::FromHtml('#61BBFF'))
    $graphics.FillPolygon($frontMountain, [System.Drawing.PointF[]]@(
        [System.Drawing.PointF]::new(56, 185), [System.Drawing.PointF]::new(105, 112),
        [System.Drawing.PointF]::new(165, 185)))
    $frontMountain.Dispose()
    $backMountain.Dispose()
    $sun.Dispose()
    $frame.Dispose()
    $background.Dispose()
    $path.Dispose()
    $graphics.Dispose()
    return $bitmap
}

$images = @()
foreach ($size in @(16, 20, 24, 32, 40, 48, 64, 128, 256)) {
    $bitmap = New-ImageIIconBitmap $size
    $stream = [System.IO.MemoryStream]::new()
    $bitmap.Save($stream, [System.Drawing.Imaging.ImageFormat]::Png)
    $images += [pscustomobject]@{ Size = $size; Bytes = $stream.ToArray() }
    if ($size -eq 256) {
        $bitmap.Save((Join-Path $PSScriptRoot 'imagei.png'), [System.Drawing.Imaging.ImageFormat]::Png)
    }
    $bitmap.Dispose()
    $stream.Dispose()
}
$file = [System.IO.File]::Create((Join-Path $PSScriptRoot 'imagei.ico'))
$writer = [System.IO.BinaryWriter]::new($file)
try {
    $writer.Write([uint16]0)
    $writer.Write([uint16]1)
    $writer.Write([uint16]$images.Count)
    $offset = 6 + 16 * $images.Count
    foreach ($entry in $images) {
        $dimension = if ($entry.Size -eq 256) { 0 } else { $entry.Size }
        $writer.Write([byte]$dimension)
        $writer.Write([byte]$dimension)
        $writer.Write([byte]0)
        $writer.Write([byte]0)
        $writer.Write([uint16]1)
        $writer.Write([uint16]32)
        $writer.Write([uint32]$entry.Bytes.Length)
        $writer.Write([uint32]$offset)
        $offset += $entry.Bytes.Length
    }
    foreach ($entry in $images) { $writer.Write([byte[]]$entry.Bytes) }
} finally {
    $writer.Dispose()
    $file.Dispose()
}
Write-Output '已生成 imagei.ico 和 imagei.png'
