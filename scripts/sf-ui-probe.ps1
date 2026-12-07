# Finds where the rows of a folder are drawn in the installed app, and whether Ctrl+A selects them.
#
#   powershell -File scripts\sf-ui-probe.ps1 -Src <folder> -Tag <name>
#
# 1. opens <folder> in one window and places it on the left half of the screen
# 2. scrolls the pointer 5 notches down at the middle of the window: the band of the screen that changes is the listing
# 3. clicks the middle of that band (a row), then presses Ctrl+A and screenshots again: the band that changes is the selection
# Prints the listing band, the row to press, and how many pixels the selection changed. Leaves the app open (-KeepOpen) unless not.
param(
    [Parameter(Mandatory = $true)][string]$Src,
    [string]$Tag = 'probe',
    [switch]$KeepOpen
)
$ErrorActionPreference = 'Stop'
# (physical pixels everywhere: the app is per-monitor DPI aware, so this script must be too, or its coordinates are scaled by 1.5)
Add-Type @'
using System; using System.Runtime.InteropServices;
public class DpiAware { [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr c); }
'@
[DpiAware]::SetProcessDpiAwarenessContext([IntPtr](-4)) | Out-Null
Add-Type -AssemblyName System.Drawing, System.Windows.Forms
Add-Type @'
using System; using System.Text; using System.Runtime.InteropServices; using System.Collections.Generic;
public class U {
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint f);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, int d, IntPtr e);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint f, IntPtr e);
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  public static List<IntPtr> Top(uint pid, string cls) {
    var list = new List<IntPtr>();
    EnumWindows((h, l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      if (p == pid && IsWindowVisible(h)) {
        var sb = new StringBuilder(256); GetClassName(h, sb, 256);
        if (cls == null || sb.ToString() == cls) list.Add(h);
      }
      return true;
    }, IntPtr.Zero);
    return list;
  }
}
'@
$exe = Join-Path $env:LOCALAPPDATA 'Programs\Stinger Files\rustyfiles.exe'
function Grab {
    $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($b.X, $b.Y, 0, 0, $bmp.Size)
    $g.Dispose()
    return $bmp
}
# rows of the screen whose pixels differ between two grabs, and the count
function DiffRows($a, $b, [int]$x0, [int]$x1) {
    $first = -1; $last = -1; $count = 0
    for ($y = 0; $y -lt $a.Height; $y += 2) {
        $d = 0
        for ($x = $x0; $x -lt $x1; $x += 17) {
            if ($a.GetPixel($x, $y).ToArgb() -ne $b.GetPixel($x, $y).ToArgb()) { $d++ }
        }
        if ($d -gt 3) { if ($first -lt 0) { $first = $y }; $last = $y; $count += $d }
    }
    return @($first, $last, $count)
}
$p = Start-Process $exe -ArgumentList "`"$Src`"" -PassThru
try {
    Start-Sleep -Seconds 8
    $h = [U]::Top([uint32]$p.Id, 'Zed::Window') | Select-Object -First 1
    if (-not $h) { throw 'no window' }
    $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $w = [int](($b.Width - 20) / 2); $hh = [int]($b.Height - 60)
    [U]::ShowWindow($h, 3) | Out-Null
    [U]::SetWindowPos($h, [IntPtr]::Zero, $b.X + 5, $b.Y + 40, $w, $hh, 0x0040) | Out-Null
    [U]::SetForegroundWindow($h) | Out-Null
    Start-Sleep -Milliseconds 800
    $cx = $b.X + 5 + [int]($w / 2); $cy = $b.Y + 40 + [int]($hh / 2)
    $a = Grab
    [U]::SetCursorPos($cx, $cy) | Out-Null
    Start-Sleep -Milliseconds 200
    for ($i = 0; $i -lt 5; $i++) { [U]::mouse_event(0x0800, 0, 0, -120, [IntPtr]::Zero); Start-Sleep -Milliseconds 250 }
    Start-Sleep -Milliseconds 800
    $c = Grab
    $roll = DiffRows $a $c ($b.X + 5) ($b.X + 5 + $w)
    "scrolling changed rows {0}..{1} ({2} sampled pixels); window y from {3}, height {4}" -f $roll[0], $roll[1], $roll[2], ($b.Y + 40), $hh
    $a.Dispose(); $c.Dispose()
    $rowY = $cy
    if ($roll[0] -ge 0) { $rowY = $b.Y + [int](($roll[0] + $roll[1]) / 2) }
    "pressing at $cx,$rowY"
    [U]::SetCursorPos($cx, $rowY) | Out-Null
    Start-Sleep -Milliseconds 200
    [U]::mouse_event(0x0002, 0, 0, 0, [IntPtr]::Zero); Start-Sleep -Milliseconds 80
    [U]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 500
    $d = Grab
    [U]::keybd_event(0x11, 0, 0, [IntPtr]::Zero); Start-Sleep -Milliseconds 80
    [U]::keybd_event(0x41, 0, 0, [IntPtr]::Zero); Start-Sleep -Milliseconds 80
    [U]::keybd_event(0x41, 0, 2, [IntPtr]::Zero); Start-Sleep -Milliseconds 80
    [U]::keybd_event(0x11, 0, 2, [IntPtr]::Zero)
    Start-Sleep -Seconds 3
    $e = Grab
    $sel = DiffRows $d $e ($b.X + 5) ($b.X + 5 + $w)
    "Ctrl+A changed rows {0}..{1} ({2} sampled pixels)" -f $sel[0], $sel[1], $sel[2]
    $png = Join-Path $env:TEMP "sf-ui-$Tag-selected.png"
    $e.Save($png, [System.Drawing.Imaging.ImageFormat]::Png)
    "screenshot: $png"
    $d.Dispose(); $e.Dispose()
}
finally {
    if (-not $KeepOpen) { try { $p.Kill() } catch {} }
}
