# Draws the stencil-music icon from the 16-color iCE/VGA score palette.
# Black is the tile. The other fifteen colors are a ring. The note is white.
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -File assets\make-icon.ps1

Add-Type -AssemblyName System.Drawing

$ErrorActionPreference = "Stop"

function Lerp([double]$a, [double]$b, [double]$t) {
    return $a + ($b - $a) * $t
}

function New-RoundRect([single]$x, [single]$y, [single]$w, [single]$h, [single]$r) {
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $r * 2
    if ($d > $w) { $d = $w }
    if ($d > $h) { $d = $h }
    $path.AddArc($x, $y, $d, $d, 180, 90)
    $path.AddArc(($x + $w - $d), $y, $d, $d, 270, 90)
    $path.AddArc(($x + $w - $d), ($y + $h - $d), $d, $d, 0, 90)
    $path.AddArc($x, ($y + $h - $d), $d, $d, 90, 90)
    $path.CloseFigure()
    return $path
}

function New-Flag([single]$x, [single]$top, [single]$reach, [single]$drop) {
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $path.StartFigure()
    $path.AddBezier(
        $x, $top,
        ($x + $reach), ($top + $drop * 0.08),
        ($x + $reach * 0.92), ($top + $drop * 0.70),
        ($x + $reach * 0.08), ($top + $drop)
    )
    $path.AddBezier(
        ($x + $reach * 0.08), ($top + $drop),
        ($x + $reach * 0.58), ($top + $drop * 0.58),
        ($x + $reach * 0.62), ($top + $drop * 0.22),
        $x, ($top + $drop * 0.30)
    )
    $path.CloseFigure()
    return $path
}

function New-Segment([single]$cx, [single]$cy, [single]$outer, [single]$inner, [single]$start, [single]$sweep) {
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $path.FillMode = [System.Drawing.Drawing2D.FillMode]::Winding
    $path.AddArc(($cx - $outer), ($cy - $outer), ($outer * 2), ($outer * 2), $start, $sweep)
    $path.AddArc(($cx - $inner), ($cy - $inner), ($inner * 2), ($inner * 2), ($start + $sweep), (-$sweep))
    $path.CloseFigure()
    return $path
}

# iCE/VGA palette, bright color beside its dark pair. Black is the tile.
$Ring = @(
    @(0, 255, 255),
    @(0, 128, 128),
    @(0, 0, 255),
    @(0, 0, 128),
    @(255, 0, 255),
    @(128, 0, 128),
    @(255, 0, 0),
    @(128, 0, 0),
    @(255, 255, 0),
    @(128, 128, 0),
    @(0, 255, 0),
    @(0, 128, 0),
    @(255, 255, 255),
    @(192, 192, 192),
    @(128, 128, 128)
)

function New-IconBitmap {
    param([int]$Size)

    $scale = 4
    $big = New-Object System.Drawing.Bitmap ($Size * $scale), ($Size * $scale), ([System.Drawing.Imaging.PixelFormat]::Format32bppPArgb)
    $g = [System.Drawing.Graphics]::FromImage($big)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.Clear([System.Drawing.Color]::Transparent)
    $g.ScaleTransform($scale, $scale)

    $s = [single]$Size
    $inset = [single]0.4
    $side = $s - 2 * $inset
    $tile = New-RoundRect $inset $inset $side $side ([single]($side * 0.22))
    $black = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 0, 0, 0))
    $white = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::White)
    $g.FillPath($black, $tile)
    $g.SetClip($tile)

    $cx = $s / 2
    $cy = $s / 2
    # The wedges run past the tile and the clip turns them into the rounded square.
    $outer = [single]($s * 0.75)
    $inner = [single]($s * 0.30)
    $count = $Ring.Count
    $slot = 360.0 / $count
    $gap = if ($Size -ge 48) { 1.2 } else { 0.0 }
    $sweep = [single]($slot - $gap)
    for ($i = 0; $i -lt $count; $i++) {
        $rgb = $Ring[$i]
        $brush = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, [int]$rgb[0], [int]$rgb[1], [int]$rgb[2]))
        $start = [single](-90 + ($i * $slot) - ($sweep / 2))
        $segment = New-Segment $cx $cy $outer $inner $start $sweep
        $g.FillPath($brush, $segment)
        $segment.Dispose()
        $brush.Dispose()
    }

    $box = [single]($inner * 2 * 0.82)
    $origin = ($s - $box) / 2
    $t = [Math]::Min(1.0, [Math]::Max(0.0, ($box - 16) / 240.0))
    $headR = [single]($box * (Lerp 0.205 0.162 $t))
    $stemW = [single]($box * (Lerp 0.105 0.050 $t))
    $reach = [single]($box * (Lerp 0.24 0.19 $t))
    $drop = [single]($box * (Lerp 0.32 0.36 $t))
    $hx = [single]($origin + $box * 0.40)
    $hy = [single]($origin + $box * 0.68)
    $stemTop = [single]($origin + $box * 0.12)
    $stemX = [single]($hx + $headR * 0.52)
    $stemBot = [single]($hy + $headR * 0.25)

    $notePath = New-Object System.Drawing.Drawing2D.GraphicsPath
    $notePath.AddEllipse(($hx - $headR), ($hy - $headR), ($headR * 2), ($headR * 2))
    $notePath.AddRectangle((New-Object System.Drawing.RectangleF $stemX, $stemTop, $stemW, ($stemBot - $stemTop)))
    $flag = New-Flag ($stemX + $stemW) $stemTop $reach $drop
    $notePath.AddPath($flag, $false)

    $bounds = $notePath.GetBounds()
    $dx = [single]($cx - ($bounds.Left + $bounds.Width / 2))
    $dy = [single]($cy - ($bounds.Top + $bounds.Height / 2))
    $move = New-Object System.Drawing.Drawing2D.Matrix
    $move.Translate($dx, $dy)
    $notePath.Transform($move)
    $g.FillPath($white, $notePath)

    $hx += $dx
    $hy += $dy
    $pinPx = $headR * 0.34
    if ($Size -ge 48 -and $pinPx -ge 2.4) {
        $wellR = $headR * 0.70
        $g.FillEllipse($black, ($hx - $wellR), ($hy - $wellR), ($wellR * 2), ($wellR * 2))
        $pr = $headR * 0.16
        # Cyan, magenta, yellow, green, red. The same palette, large enough to read as pins.
        $pins = @(
            @(-0.38, -0.28, 0, 255, 255),
            @(0.38, -0.28, 255, 0, 255),
            @(0.00, 0.04, 255, 255, 0),
            @(-0.38, 0.38, 0, 255, 0),
            @(0.38, 0.38, 255, 0, 0)
        )
        foreach ($pin in $pins) {
            $brush = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, [int]$pin[2], [int]$pin[3], [int]$pin[4]))
            $px = $hx + ([single]$pin[0] * $wellR) - $pr
            $py = $hy + ([single]$pin[1] * $wellR) - $pr
            $g.FillEllipse($brush, [single]$px, [single]$py, [single]($pr * 2), [single]($pr * 2))
            $brush.Dispose()
        }
    }

    $g.ResetClip()
    $g.Dispose()
    $black.Dispose()
    $white.Dispose()
    $notePath.Dispose()
    $flag.Dispose()
    $tile.Dispose()
    $move.Dispose()

    $out = New-Object System.Drawing.Bitmap $Size, $Size, ([System.Drawing.Imaging.PixelFormat]::Format32bppPArgb)
    $down = [System.Drawing.Graphics]::FromImage($out)
    $down.Clear([System.Drawing.Color]::Transparent)
    $down.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $down.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $down.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $down.DrawImage($big, (New-Object System.Drawing.Rectangle 0, 0, $Size, $Size))
    $down.Dispose()
    $big.Dispose()
    return $out
}

function Save-Ico {
    param($Bitmaps, [string]$Path)
    $pngs = @()
    foreach ($bitmap in $Bitmaps) {
        $ms = New-Object System.IO.MemoryStream
        $bitmap.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
        $pngs += ,$ms.ToArray()
        $ms.Dispose()
    }
    $stream = [System.IO.File]::Create($Path)
    $writer = New-Object System.IO.BinaryWriter $stream
    $writer.Write([uint16]0)
    $writer.Write([uint16]1)
    $writer.Write([uint16]$pngs.Count)
    $offset = 6 + (16 * $pngs.Count)
    for ($i = 0; $i -lt $pngs.Count; $i++) {
        $side = $Bitmaps[$i].Width
        $dim = if ($side -ge 256) { [byte]0 } else { [byte]$side }
        $writer.Write($dim)
        $writer.Write($dim)
        $writer.Write([byte]0)
        $writer.Write([byte]0)
        $writer.Write([uint16]1)
        $writer.Write([uint16]32)
        $writer.Write([uint32]$pngs[$i].Length)
        $writer.Write([uint32]$offset)
        $offset += $pngs[$i].Length
    }
    foreach ($png in $pngs) { $writer.Write($png) }
    $writer.Close()
}

function New-Sheet {
    param($Icons, [string]$Path)
    $zoom = @(16, 24, 32, 48)
    $cell = 160
    $pad = 16
    $cols = $zoom.Count + 1
    $rows = 2
    $width = $pad + $cols * ($cell + $pad)
    $height = 36 + $rows * ($cell + $pad) + $pad
    $sheet = New-Object System.Drawing.Bitmap $width, $height, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($sheet)
    $g.Clear([System.Drawing.Color]::FromArgb(255, 24, 24, 24))
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::NearestNeighbor
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::Half
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::ClearTypeGridFit
    $font = New-Object System.Drawing.Font "Segoe UI", 12
    $light = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 243, 243, 243))
    $dark = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 32, 32, 32))
    $label = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::White)
    $g.DrawString("dark taskbar", $font, $label, $pad, 8)
    for ($row = 0; $row -lt 2; $row++) {
        $y = 36 + $row * ($cell + $pad)
        $bg = if ($row -eq 0) { $dark } else { $light }
        for ($col = 0; $col -lt $zoom.Count; $col++) {
            $x = $pad + $col * ($cell + $pad)
            $g.FillRectangle($bg, $x, $y, $cell, $cell)
            $icon = $Icons[$zoom[$col]]
            $fit = [int]($cell * 0.72)
            $ox = $x + [int](($cell - $fit) / 2)
            $oy = $y + [int](($cell - $fit) / 2)
            $g.DrawImage($icon, (New-Object System.Drawing.Rectangle $ox, $oy, $fit, $fit))
        }
        $x = $pad + $zoom.Count * ($cell + $pad)
        $g.FillRectangle($bg, $x, $y, $cell, $cell)
        $icon = $Icons[256]
        $fit = [int]($cell * 0.86)
        $ox = $x + [int](($cell - $fit) / 2)
        $oy = $y + [int](($cell - $fit) / 2)
        $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $g.DrawImage($icon, (New-Object System.Drawing.Rectangle $ox, $oy, $fit, $fit))
        $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::NearestNeighbor
    }
    $g.Dispose()
    $sheet.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    $sheet.Dispose()
    $font.Dispose()
    $light.Dispose()
    $dark.Dispose()
    $label.Dispose()
}

$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$previewDir = Join-Path $env:TEMP "stencil-music-icon"
New-Item -ItemType Directory -Force -Path $previewDir | Out-Null

$sizes = @(16, 20, 24, 32, 40, 48, 64, 256)
$set = @{}
foreach ($size in $sizes) {
    $set[$size] = New-IconBitmap -Size $size
}

New-Sheet -Icons $set -Path (Join-Path $previewDir "sheet.png")
$set[256].Save((Join-Path $previewDir "icon-256.png"), [System.Drawing.Imaging.ImageFormat]::Png)
$set[48].Save((Join-Path $previewDir "icon-48.png"), [System.Drawing.Imaging.ImageFormat]::Png)
$set[32].Save((Join-Path $previewDir "icon-32.png"), [System.Drawing.Imaging.ImageFormat]::Png)
$set[16].Save((Join-Path $previewDir "icon-16.png"), [System.Drawing.Imaging.ImageFormat]::Png)

$ico = Join-Path $root "stencil-music.ico"
$ordered = foreach ($size in $sizes) { $set[$size] }
Save-Ico -Bitmaps $ordered -Path $ico

foreach ($size in $sizes) { $set[$size].Dispose() }

Write-Output "ico=$ico"
Write-Output "preview=$previewDir"
