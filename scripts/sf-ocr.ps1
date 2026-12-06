# Prints the text Windows OCR reads in a screenshot, line by line.
#
#   powershell -File scripts\sf-ocr.ps1 -Png <file> [-Only <regex>]
#
# The app draws its own controls, so UI Automation sees one canvas; OCR is the only way to check from a script that a label
# really is on the screen (the settings text is not otherwise machine-readable).

param(
    [Parameter(Mandatory = $true)][string]$Png,
    [string]$Only = '',
    [switch]$Rects
)
$ErrorActionPreference = 'Stop'
# (the console defaults to the ANSI code page here, which turns the Russian lines into question marks)
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType = WindowsRuntime]
$null = [Windows.Storage.StorageFile, Windows.Storage, ContentType = WindowsRuntime]
$null = [Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics.Imaging, ContentType = WindowsRuntime]
$asTask = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
        $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
    })[0]
function Await($op, [Type]$t) { $asTask.MakeGenericMethod($t).Invoke($null, @($op)).GetAwaiter().GetResult() }
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
if (-not $engine) { throw 'no OCR engine for the user profile languages' }
$file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($Png)) ([Windows.Storage.StorageFile])
$stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$result = Await ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
$lines = @($result.Lines | ForEach-Object { $_.Text })
"lines read: $($lines.Count)"
foreach ($l in $result.Lines) {
    if ($Only -ne '' -and $l.Text -notmatch $Only) { continue }
    if ($Rects) {
        # (the union of the words' boxes: where the line is drawn, so a script can click it; indexing a WinRT vector
        # from PowerShell hands back the whole vector, so the words are iterated)
        $left = [double]::MaxValue; $top = [double]::MaxValue; $right = 0.0; $bottom = 0.0
        foreach ($w in $l.Words) {
            $q = $w.BoundingRect
            if ($q.X -lt $left) { $left = $q.X }
            if ($q.Y -lt $top) { $top = $q.Y }
            if ($q.X + $q.Width -gt $right) { $right = $q.X + $q.Width }
            if ($q.Y + $q.Height -gt $bottom) { $bottom = $q.Y + $q.Height }
        }
        "{0},{1},{2},{3}`t{4}" -f [int]$left, [int]$top, [int]$right, [int]$bottom, $l.Text
    } else {
        $l.Text
    }
}
