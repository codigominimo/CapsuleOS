# Genera el icono de CapsuleOS: una capsula con los colores de codigominimo.github.io.
# Uso: .\scripts\make-icon.ps1 [-Preview vista.png]
param(
    [string]$Output = "$PSScriptRoot\..\crates\capsule-gui\assets\capsule.ico",
    [string]$Preview
)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

function Get-Color($hex) { [Drawing.ColorTranslator]::FromHtml($hex) }

function New-IconImage([int]$size) {
    $bmp = New-Object Drawing.Bitmap $size, $size
    $g = [Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = "AntiAlias"
    $g.PixelOffsetMode = "HighQuality"
    $g.ScaleTransform($size / 256, $size / 256)

    # Fondo: cuadrado de esquinas redondeadas.
    $back = New-Object Drawing.Drawing2D.GraphicsPath
    $back.AddArc(0, 0, 112, 112, 180, 90)
    $back.AddArc(144, 0, 112, 112, 270, 90)
    $back.AddArc(144, 144, 112, 112, 0, 90)
    $back.AddArc(0, 144, 112, 112, 90, 90)
    $back.CloseFigure()
    $g.FillPath((New-Object Drawing.SolidBrush (Get-Color "#111820")), $back)

    # La capsula, inclinada 45 grados: mitad verde y mitad blanca.
    $g.TranslateTransform(128, 128)
    $g.RotateTransform(-45)
    $top = New-Object Drawing.Drawing2D.GraphicsPath
    $top.AddArc(5, -52, 104, 104, 270, 180)
    $top.AddLine(57, 52, 7, 52)
    $top.AddLine(7, 52, 7, -52)
    $top.CloseFigure()
    $g.FillPath((New-Object Drawing.SolidBrush (Get-Color "#9bd66c")), $top)
    $bottom = New-Object Drawing.Drawing2D.GraphicsPath
    $bottom.AddArc(-109, -52, 104, 104, 90, 180)
    $bottom.AddLine(-57, -52, -7, -52)
    $bottom.AddLine(-7, -52, -7, 52)
    $bottom.CloseFigure()
    $g.FillPath((New-Object Drawing.SolidBrush (Get-Color "#f3f4f0")), $bottom)
    $g.Dispose()
    $bmp
}

$sizes = 16, 24, 32, 48, 64, 128, 256
$images = foreach ($size in $sizes) {
    $bmp = New-IconImage $size
    $stream = New-Object IO.MemoryStream
    $bmp.Save($stream, [Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    , $stream.ToArray()
}

# Formato ICO: cabecera, una entrada por tamano y despues los PNG.
$ico = New-Object IO.MemoryStream
$w = New-Object IO.BinaryWriter $ico
$w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) {
    $side = [byte]($sizes[$i] % 256)   # 256 se anota como 0
    $w.Write($side); $w.Write($side); $w.Write([byte]0); $w.Write([byte]0)
    $w.Write([uint16]1); $w.Write([uint16]32)
    $w.Write([uint32]$images[$i].Length); $w.Write([uint32]$offset)
    $offset += $images[$i].Length
}
foreach ($image in $images) { $w.Write([byte[]]$image) }
New-Item -ItemType Directory -Force (Split-Path $Output) | Out-Null
[IO.File]::WriteAllBytes($Output, $ico.ToArray())

if ($Preview) {
    $sheet = New-Object Drawing.Bitmap 420, 280
    $g = [Drawing.Graphics]::FromImage($sheet)
    $g.Clear([Drawing.Color]::White)
    $x = 280
    $g.DrawImage((New-IconImage 256), 12, 12)
    foreach ($size in 64, 32, 16) { $g.DrawImage((New-IconImage $size), $x, 12); $x += $size + 10 }
    $g.Dispose()
    $sheet.Save($Preview)
}
"$Output ($((Get-Item $Output).Length) bytes)"
