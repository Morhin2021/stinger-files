# SF-007/SF-008 real two-window drag test, driven by synthetic input on the installed app.
#
#   powershell -File scripts\sf-ui-drag.ps1 -Src <folder> -Dst <folder> -Tag <name> [-HoldMs 1500] [-SelectAll]
#
# Opens <Src> in one window of rustyfiles and <Dst> in another, puts them side by side, selects the first row (or all with
# -SelectAll), drags it to the other window, and holds the button down there long enough to photograph the pointer. Writes
#   %TEMP%\sf-ui-<Tag>-drag.png     the screen while the drag is held
#   %TEMP%\sf-ui-<Tag>-after.png    the destination after the drop (or the cancel)
# and prints what it saw: the windows of the process, whether a rustyfiles.DragPicture window was up and where, peak working set
# and CPU. The drag is ended with Escape (no copy) unless -Drop is given.
param(
    [Parameter(Mandatory = $true)][string]$Src,
    [Parameter(Mandatory = $true)][string]$Dst,
    [string]$Tag = 'run',
    [int]$HoldMs = 1500,
    [switch]$SelectAll,
    [switch]$Drop,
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
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, int d, IntPtr e);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint f, IntPtr e);
  [DllImport("user32.dll")] public static extern IntPtr SendMessageTimeout(IntPtr h, uint m, IntPtr w, IntPtr l, uint f, uint t, out IntPtr r);
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  public struct RECT { public int Left, Top, Right, Bottom; }
  public static List<IntPtr> Top(uint pid, string cls) {
    var list = new List<IntPtr>();
    EnumWindows((h, l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      if (p == pid && IsWindowVisible(h)) {
        var sb = new StringBuilder(128); GetClassName(h, sb, 128);
        if (cls == null || sb.ToString() == cls) list.Add(h);
      }
      return true;
    }, IntPtr.Zero);
    return list;
  }
}
'@
$exe = 'C:\Users\user\AppData\Local\Programs\Stinger Files\rustyfiles.exe'
function Shot([string]$path) {
    $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($b.X, $b.Y, 0, 0, $bmp.Size)
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()
}
function Click([int]$x, [int]$y) {
    [U]::SetCursorPos($x, $y) | Out-Null
    Start-Sleep -Milliseconds 120
    [U]::mouse_event(0x0002, 0, 0, 0, [IntPtr]::Zero); Start-Sleep -Milliseconds 60
    [U]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
}
function Key([byte]$vk, [bool]$up) { [U]::keybd_event($vk, 0, $(if ($up) { 2 } else { 0 }), [IntPtr]::Zero) }
function GrabScreen {
    $vs = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $bmp = New-Object System.Drawing.Bitmap $vs.Width, $vs.Height
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($vs.X, $vs.Y, 0, 0, $bmp.Size)
    $g.Dispose()
    return $bmp
}

$peaks = @{}
function Sample([System.Diagnostics.Process]$p) {
    $p.Refresh()
    if (-not $peaks.ContainsKey($p.Id) -or $p.WorkingSet64 -gt $peaks[$p.Id]) { $peaks[$p.Id] = $p.WorkingSet64 }
}
$started = @()
try {
    # two instances of our own (the app is otherwise one instance that hands the folder to the running one); no name index in
    # them, so that the drag is measured on its own (the index is measured separately)
    $cfgRoot = Join-Path $env:TEMP "sf-ui-cfg-$Tag"
    Remove-Item $cfgRoot -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory $cfgRoot | Out-Null
    $env:RUSTYFILES_MULTI_INSTANCE = '1'
    $env:RUSTYFILES_NO_INDEX = '1'
    $env:RUSTYFILES_CONFIG_DIR = Join-Path $cfgRoot 'src'
    $srcP = Start-Process $exe -ArgumentList "`"$Src`"" -PassThru; $started += $srcP.Id
    $env:RUSTYFILES_CONFIG_DIR = Join-Path $cfgRoot 'dst'
    $dstP = Start-Process $exe -ArgumentList "`"$Dst`"" -PassThru; $started += $dstP.Id
    Start-Sleep -Seconds 7
    $srcH = [U]::Top([uint32]$srcP.Id, 'Zed::Window') | Select-Object -First 1
    $dstH = [U]::Top([uint32]$dstP.Id, 'Zed::Window') | Select-Object -First 1
    if (-not $srcH -or -not $dstH) {
        # single-instance: the second start may have handed the folder to the first window
        $all = Get-Process rustyfiles
        Write-Host "windows: src=$srcH dst=$dstH; rustyfiles processes: $($all.Id -join ',')"
        foreach ($q in $all) { Write-Host "  pid $($q.Id): $([U]::Top([uint32]$q.Id, 'Zed::Window').Count) window(s)" }
        throw 'could not find both windows'
    }
    $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $w = [int](($b.Width - 20) / 2); $h = [int]($b.Height - 60)
    [U]::ShowWindow($srcH, 3) | Out-Null; [U]::ShowWindow($dstH, 3) | Out-Null
    # (topmost for the test: otherwise the editor window stays above them and the drop would land on the editor)
    [U]::SetWindowPos($srcH, [IntPtr](-1), $b.X + 5, $b.Y + 40, $w, $h, 0x0040) | Out-Null
    [U]::SetWindowPos($dstH, [IntPtr](-1), $b.X + 15 + $w, $b.Y + 40, $w, $h, 0x0040) | Out-Null
    Start-Sleep -Milliseconds 800
    # (the rows of the listing start about 280 px below the top of the window: measured with sf-ui-probe.ps1)
    $sx = $b.X + 5 + [int]($w / 2); $sy = $b.Y + 40 + 340
    $dx = $b.X + 15 + $w + [int]($w / 2); $dy = $b.Y + 40 + 340
    [U]::SetForegroundWindow($srcH) | Out-Null
    Start-Sleep -Milliseconds 500
    Click $sx $sy
    Start-Sleep -Milliseconds 300
    if ($SelectAll) {
        Key 0x11 $false; Key 0x41 $false; Start-Sleep -Milliseconds 80; Key 0x41 $true; Key 0x11 $true
        Start-Sleep -Seconds 3
    }
    Sample $srcP; Sample $dstP
    # press on the row and move in small steps, as a hand does
    $beforeDrag = GrabScreen
    [U]::mouse_event(0x0002, 0, 0, 0, [IntPtr]::Zero)
    $steps = 24
    for ($i = 1; $i -le $steps; $i++) {
        $x = [int]($sx + ($dx - $sx) * $i / $steps); $y = [int]($sy + ($dy - $sy) * $i / $steps)
        [U]::SetCursorPos($x, $y) | Out-Null
        Start-Sleep -Milliseconds 45
        Sample $srcP; Sample $dstP
    }
    Start-Sleep -Milliseconds $HoldMs
    Sample $srcP; Sample $dstP
    $pics = @()
    $picRect = $null
    foreach ($q in Get-Process rustyfiles -ErrorAction SilentlyContinue) {
        foreach ($ph in [U]::Top([uint32]$q.Id, 'rustyfiles.DragPicture')) {
            $r = New-Object U+RECT; [U]::GetWindowRect($ph, [ref]$r) | Out-Null
            if (-not $picRect) { $picRect = $r }
            $pics += "pid=$($q.Id) at $($r.Left),$($r.Top) $($r.Right - $r.Left)x$($r.Bottom - $r.Top)"
        }
    }
    $dragPng = Join-Path $env:TEMP "sf-ui-$Tag-drag.png"
    Shot $dragPng
    # what is drawn at the pointer that was not there before (the drag picture follows the pointer): a band around it
    $during = GrabScreen
    $near = 0; $maxd = 0
    for ($yy = [Math]::Max(0, $dy - $b.Y - 140); $yy -lt [Math]::Min($during.Height, $dy - $b.Y + 140); $yy += 2) {
        for ($xx = [Math]::Max(0, $dx - $b.X - 220); $xx -lt [Math]::Min($during.Width, $dx - $b.X + 220); $xx += 2) {
            $p1 = $beforeDrag.GetPixel($xx, $yy); $p2 = $during.GetPixel($xx, $yy)
            $d = [Math]::Abs($p1.R - $p2.R) + [Math]::Abs($p1.G - $p2.G) + [Math]::Abs($p1.B - $p2.B)
            if ($d -gt 30) { $near++ }
            if ($d -gt $maxd) { $maxd = $d }
        }
    }
    Write-Host "pixels at the pointer that changed while dragging: $near sampled (largest colour difference $maxd of 765)"
    $beforeDrag.Dispose()
    Write-Host "drag held at $dx,$dy; DragPicture windows: $(if ($pics) { $pics -join '; ' } else { 'NONE' })"
    # the window must still answer while the drag is held (no freeze)
    $r = [IntPtr]::Zero
    $alive = [U]::SendMessageTimeout($srcH, 0, [IntPtr]::Zero, [IntPtr]::Zero, 1, 800, [ref]$r)
    Write-Host "source window answers while dragging: $([bool]$alive) (0 = frozen)"
    if ($Drop) {
        [U]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
    } else {
        Key 0x1B $false; Start-Sleep -Milliseconds 60; Key 0x1B $true
        [U]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
    }
    Start-Sleep -Seconds 2
    Sample $srcP; Sample $dstP
    $afterPng = Join-Path $env:TEMP "sf-ui-$Tag-after.png"
    Shot $afterPng
    # the picture's own rectangle during the drag against the same place with the app gone: "a window exists" is not a picture
    if ($pics -and $picRect) {
        try { $srcP.Kill() } catch {}
        Start-Sleep -Seconds 2
        $gone = GrabScreen
        $same = 0; $diff = 0; $sum = 0L; $bright = 0
        for ($yy = [Math]::Max(0, $picRect.Top - $b.Y); $yy -lt [Math]::Min($during.Height, $picRect.Bottom - $b.Y); $yy++) {
            for ($xx = [Math]::Max(0, $picRect.Left - $b.X); $xx -lt [Math]::Min($during.Width, $picRect.Right - $b.X); $xx++) {
                $p1 = $during.GetPixel($xx, $yy); $p2 = $gone.GetPixel($xx, $yy)
                if ($p1.ToArgb() -eq $p2.ToArgb()) { $same++ } else { $diff++ }
                $sum += [int]$p1.R + $p1.G + $p1.B
                if ($p1.R -gt 200 -and $p1.G -gt 200 -and $p1.B -gt 200) { $bright++ }
            }
        }
        $total = [Math]::Max(1, $same + $diff)
        Write-Host ("DragPicture {0}x{1}: {2} of {3} pixels ({4}%) differ from the place with the app gone; {5} white pixels (the count), mean brightness {6}" -f ($picRect.Right - $picRect.Left), ($picRect.Bottom - $picRect.Top), $diff, $total, [int](100 * $diff / $total), $bright, [int]($sum / (3 * $total)))
        $gone.Dispose()
    }
    $during.Dispose()
    $r2 = [IntPtr]::Zero
    $ok = [U]::SendMessageTimeout($srcH, 0, [IntPtr]::Zero, [IntPtr]::Zero, 1, 800, [ref]$r2)
    Write-Host "source window answers after the drag: $([bool]$ok)"
    foreach ($q in Get-Process rustyfiles -ErrorAction SilentlyContinue) {
        $q.Refresh()
        Write-Host ("pid {0}: peak {1:N1} MB, CPU {2:N1} s, threads {3}" -f $q.Id, ($peaks[$q.Id] / 1MB), $q.TotalProcessorTime.TotalSeconds, $q.Threads.Count)
    }
    Write-Host "screenshots: $dragPng ; $afterPng"
}
finally {
    Remove-Item Env:RUSTYFILES_MULTI_INSTANCE, Env:RUSTYFILES_NO_INDEX, Env:RUSTYFILES_CONFIG_DIR -ErrorAction SilentlyContinue
    if (-not $KeepOpen) {
        foreach ($id in $started) { Stop-Process -Id $id -ErrorAction SilentlyContinue }
        Get-Process rustyfiles -ErrorAction SilentlyContinue | Where-Object { $started -contains $_.Id } | ForEach-Object { $_.Kill() }
    }
}
