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
    [int]$PollSec = 12,
    [int]$WiggleSec = 20,
    [int]$PicWaitSec = 90,
    [string]$MoveMode = 'jump',
    [string]$Exe = '',
    [switch]$KeepOpen
)
$ErrorActionPreference = 'Stop'
if (-not $Exe) { $Exe = Join-Path $env:LOCALAPPDATA 'Programs\Stinger Files\rustyfiles.exe' }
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
  [DllImport("user32.dll", EntryPoint = "mouse_event")] public static extern void mouse_event_rel(uint f, int dx, int dy, uint d, IntPtr e);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint f, IntPtr e);
  [DllImport("user32.dll")] public static extern IntPtr SendMessageTimeout(IntPtr h, uint m, IntPtr w, IntPtr l, uint f, uint t, out IntPtr r);
  [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(POINT p);
  [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr h, uint f);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  public struct RECT { public int Left, Top, Right, Bottom; }
  public struct POINT { public int X, Y; }
  public static string Describe(IntPtr h) {
    var sb = new StringBuilder(256); GetClassName(h, sb, 256);
    var tb = new StringBuilder(256); GetWindowTextW(h, tb, 256);
    uint pid; GetWindowThreadProcessId(h, out pid);
    return "hwnd=" + h + " pid=" + pid + " class='" + sb + "' title='" + tb + "'";
  }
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
$exe = $Exe
function Shot([string]$path) {
    $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($b.X, $b.Y, 0, 0, $bmp.Size)
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()
}
function Click([int]$x, [int]$y) {
    # (the press point itself is set with SetCursorPos: the app takes a press there just as it does for a hand. The moves that
    # follow the press go through `Warp`, so the shell's drag loop sees them.)
    [U]::SetCursorPos($x, $y) | Out-Null
    Start-Sleep -Milliseconds 120
    [U]::mouse_event(0x0002, 0, 0, 0, [IntPtr]::Zero); Start-Sleep -Milliseconds 60
    [U]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
}
# Moves the pointer with real mouse input (MOUSEEVENTF_MOVE | ABSOLUTE | VIRTUALDESK), as a hand does. `SetCursorPos` sets the
# position without the input the shell's drag loop watches: the pointer was seen where it started and never over the target, so
# the target got no DragEnter at all (SF-007 checks).
function Warp([int]$x, [int]$y) {
    $vs = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $nx = [int][math]::Round(($x - $vs.Left) * 65535 / [math]::Max(1, $vs.Width - 1))
    $ny = [int][math]::Round(($y - $vs.Top) * 65535 / [math]::Max(1, $vs.Height - 1))
    [U]::mouse_event(0x0001 -bor 0x8000 -bor 0x4000, [uint32]$nx, [uint32]$ny, 0, [IntPtr]::Zero)
}
# Moves the pointer toward (x, y) in small relative mouse moves, as a hand pushes the mouse across a desk. Relative moves go
# through the same input path as a real mouse, so a window that has taken the mouse for a drag keeps hearing them.
function Hand([int]$x, [int]$y) {
    $p = New-Object U+POINT
    [U]::GetCursorPos([ref]$p) | Out-Null
    $dx = $x - $p.X; $dy = $y - $p.Y
    $steps = [math]::Max(1, [math]::Ceiling([math]::Max([math]::Abs($dx), [math]::Abs($dy)) / 8))
    for ($k = 1; $k -le $steps; $k++) {
        $sx = [int][math]::Round($dx / $steps); $sy = [int][math]::Round($dy / $steps)
        if ($k -eq $steps) { $sx = $dx - $sx * ($steps - 1); $sy = $dy - $sy * ($steps - 1) }
        [U]::mouse_event_rel(0x0001, $sx, $sy, 0, [IntPtr]::Zero)
        Start-Sleep -Milliseconds 2
    }
}
function Key([byte]$vk, [bool]$up) { [U]::keybd_event($vk, 0, $(if ($up) { 2 } else { 0 }), [IntPtr]::Zero) }
# Safety: a drop is delivered to whatever window is under the pointer when the button goes up. If the test's destination
# lost the top spot, the files would go to the editor or a browser instead (it happened twice). So the window under the
# press point, the path the pointer takes and the drop point are checked against the destination's own HWND and PID, and
# the drag is cancelled with Escape, never released, the moment anything else is there.
function RootAt([int]$x, [int]$y) {
    $pt = New-Object U+POINT; $pt.X = $x; $pt.Y = $y
    $h = [U]::WindowFromPoint($pt)
    if ($h -eq [IntPtr]::Zero) { return [IntPtr]::Zero }
    return [U]::GetAncestor($h, 2)
}
function PidOf([IntPtr]$h) { $q = 0; [U]::GetWindowThreadProcessId($h, [ref]$q) | Out-Null; return [int]$q }
function ClassOf([IntPtr]$h) {
    $sb = New-Object System.Text.StringBuilder 128
    [U]::GetClassName($h, $sb, 128) | Out-Null
    return $sb.ToString()
}
# Is `h` the window we mean (same HWND, same process, the app's own class)? Anything else is a refusal.
function CheckTarget([IntPtr]$h, [IntPtr]$want, [int]$procId, [string]$label) {
    if ($h -eq [IntPtr]::Zero) { Write-Host "${label}: nothing is under the pointer"; return $false }
    $ok = ($h -eq $want) -and ((PidOf $h) -eq $procId) -and ((ClassOf $h) -eq 'Zed::Window')
    if (-not $ok) { Write-Host "${label}: another window is there: $([U]::Describe($h))" }
    return $ok
}
$script:target = [IntPtr]::Zero
function CancelDrag([string]$why) {
    # (Escape ends the shell's drag loop; the button then goes up over the source window, never over another program)
    Write-Host "CANCELLED: $why"
    Key 0x1B $false; Start-Sleep -Milliseconds 60; Key 0x1B $true
    Start-Sleep -Milliseconds 250
    [U]::SetCursorPos($script:pressX, $script:pressY) | Out-Null
    Start-Sleep -Milliseconds 100
    [U]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
    throw "drag cancelled: $why"
}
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
    Start-Sleep -Seconds 12
    # (Start-Process may return a launcher that exits and leaves the window to a child: the window's own process is the one
    # whose memory and CPU the test must read, and the one whose death reveals the drag picture's pixels)
    $srcName = Split-Path $Src -Leaf
    $dstName = Split-Path $Dst -Leaf
    $srcProc = Get-Process rustyfiles -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowTitle -like "$srcName*" } | Select-Object -First 1
    $dstProc = Get-Process rustyfiles -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowTitle -like "$dstName*" } | Select-Object -First 1
    if ($srcProc) { $srcP = $srcProc }
    if ($dstProc) { $dstP = $dstProc }
    $srcH = if ($srcProc) { $srcProc.MainWindowHandle } else { [U]::Top([uint32]$srcP.Id, 'Zed::Window') | Select-Object -First 1 }
    $dstH = if ($dstProc) { $dstProc.MainWindowHandle } else { [U]::Top([uint32]$dstP.Id, 'Zed::Window') | Select-Object -First 1 }
    if (-not $srcH -or -not $dstH) {
        # single-instance: the second start may have handed the folder to the first window
        $all = Get-Process rustyfiles
        Write-Host "windows: src=$srcH dst=$dstH; rustyfiles processes: $($all.Id -join ',')"
        foreach ($q in $all) { Write-Host "  pid $($q.Id): $([U]::Top([uint32]$q.Id, 'Zed::Window').Count) window(s)" }
        throw 'could not find both windows'
    }
    $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
    # (the two windows sit edge to edge: a gap between them would be some other program at the pointer, and a drag that
    # crosses it is cancelled by the safety check below)
    $w = [int](($b.Width - 2) / 2); $h = [int]($b.Height - 60)
    [U]::ShowWindow($srcH, 3) | Out-Null; [U]::ShowWindow($dstH, 3) | Out-Null
    # (topmost for the test: otherwise the editor window stays above them and the drop would land on the editor)
    [U]::SetWindowPos($srcH, [IntPtr](-1), $b.X, $b.Y + 40, $w, $h, 0x0040) | Out-Null
    [U]::SetWindowPos($dstH, [IntPtr](-1), $b.X + $w, $b.Y + 40, $w, $h, 0x0040) | Out-Null
    Start-Sleep -Milliseconds 800
    # (the rows of the listing start about 280 px below the top of the window: measured with sf-ui-probe.ps1)
    $sx = $b.X + [int]($w / 2); $sy = $b.Y + 40 + 340
    $dx = $b.X + $w + [int]($w / 2); $dy = $b.Y + 40 + 340
    $script:pressX = $sx; $script:pressY = $sy
    [U]::keybd_event(0x12, 0, 0, [IntPtr]::Zero); [U]::keybd_event(0x12, 0, 2, [IntPtr]::Zero)
    [U]::SetForegroundWindow($srcH) | Out-Null
    Start-Sleep -Milliseconds 500
    # the press must land on the source window: never click into whatever happens to be in front
    if (-not (CheckTarget (RootAt $sx $sy) $srcH $srcP.Id 'press point')) {
        [U]::SetWindowPos($srcH, [IntPtr](-1), $b.X, $b.Y + 40, $w, $h, 0x0040) | Out-Null
        [U]::ShowWindow($srcH, 3) | Out-Null
        [U]::SetForegroundWindow($srcH) | Out-Null
        Start-Sleep -Milliseconds 500
        if (-not (CheckTarget (RootAt $sx $sy) $srcH $srcP.Id 'press point')) {
            throw 'the source window is not under the press point: nothing was clicked (the test window lost the top spot)'
        }
    }
    Click $sx $sy
    Start-Sleep -Milliseconds 300
    if ($SelectAll) {
        Key 0x11 $false; Key 0x41 $false; Start-Sleep -Milliseconds 80; Key 0x41 $true; Key 0x11 $true
        Start-Sleep -Seconds 4
    }
    Sample $srcP; Sample $dstP
    # the destination has to be the window at the drop point before the drag even begins: if the editor or a browser is
    # there, stop here instead of dragging the files over it
    [U]::SetWindowPos($dstH, [IntPtr](-1), $b.X + $w, $b.Y + 40, $w, $h, 0x0040) | Out-Null
    Start-Sleep -Milliseconds 300
    if (-not (CheckTarget (RootAt $dx $dy) $dstH $dstP.Id 'drop point')) {
        throw 'the destination window is not under the drop point: the drag was not started (no files are released anywhere)'
    }
    # press on the row and move in small steps, as a hand does
    $beforeDrag = GrabScreen
    [U]::mouse_event(0x0002, 0, 0, 0, [IntPtr]::Zero)
    # A press alone starts nothing: the app begins the drag when the pointer moves past its threshold. Nudge it, then wait
    # for the drag to really run. Moving all the way to the target before that leaves the pointer already there, and Windows
    # then never sends the target a DragEnter: the target would not see the drag at all (the small picture window appears
    # when the drag is about to start).
    foreach ($nudge in @(6, -6, 10)) {
        [U]::SetCursorPos($sx + $nudge, $sy + 2) | Out-Null
        Start-Sleep -Milliseconds 40
    }
    $dragBegan = [Diagnostics.Stopwatch]::StartNew()
    $picAtStart = $null
    while ($dragBegan.Elapsed.TotalSeconds -lt $PicWaitSec) {
        foreach ($q in Get-Process rustyfiles -ErrorAction SilentlyContinue) {
            $ph = [U]::Top([uint32]$q.Id, 'rustyfiles.DragPicture') | Select-Object -First 1
            if ($ph) { $picAtStart = $ph; break }
        }
        if ($picAtStart) { break }
        Start-Sleep -Milliseconds 50
    }
    Write-Host "drag began $($dragBegan.ElapsedMilliseconds) ms after the nudge (picture: $(if ($picAtStart) { 'yes' } else { "none after $PicWaitSec s" }))"
    # let the OLE loop take the mouse before moving
    Start-Sleep -Milliseconds 250
    $steps = 24
    for ($i = 1; $i -le $steps; $i++) {
        $x = [int]($sx + ($dx - $sx) * $i / $steps); $y = [int]($sy + ($dy - $sy) * $i / $steps)
        if ($MoveMode -eq 'hand') { Hand $x $y } else { [U]::SetCursorPos($x, $y) | Out-Null }
        Start-Sleep -Milliseconds 45
        # (nothing but the two test windows may be under the pointer on the way: a browser or the editor ends the test here)
        $under = RootAt $x $y
        if ($under -ne [IntPtr]::Zero -and $under -ne $srcH -and $under -ne $dstH) {
            CancelDrag ("the pointer crossed another program at $x,$y : " + [U]::Describe($under))
        }
        Sample $srcP; Sample $dstP
    }
    # the destination must still own the drop point before the pointer comes to rest there
    if (-not (CheckTarget (RootAt $dx $dy) $dstH $dstP.Id 'drop point')) {
        [U]::SetWindowPos($dstH, [IntPtr](-1), $b.X + $w, $b.Y + 40, $w, $h, 0x0040) | Out-Null
        Start-Sleep -Milliseconds 350
        [U]::SetCursorPos($dx, $dy) | Out-Null
        Start-Sleep -Milliseconds 150
        if (-not (CheckTarget (RootAt $dx $dy) $dstH $dstP.Id 'drop point')) {
            CancelDrag 'the destination window is not under the drop point'
        }
    }
    # (a hand keeps moving over the target; a still pointer lets a slow handler catch up and hides the freeze. Keep moving until
    # the OLE loop has certainly begun: the picture window is created before `SHDoDragDrop`, and a 256,000-item payload can take
    # seconds to hand over, during which the pointer would otherwise sit still and Windows would never send a DragEnter.)
    $wiggleUntil = [Diagnostics.Stopwatch]::StartNew()
    $i = 0
    while ($wiggleUntil.Elapsed.TotalSeconds -lt $WiggleSec) {
        $wx = $dx + $(if ($i % 2) { 12 } else { -12 }); $wy = $dy + $(if ($i % 3) { 8 } else { -8 })
        if ($MoveMode -eq 'hand') { Hand $wx $wy } else { [U]::SetCursorPos($wx, $wy) | Out-Null }
        Start-Sleep -Milliseconds 40
        if (($i % 10) -eq 0) {
            Sample $srcP; Sample $dstP
            $under = RootAt $wx $wy
            if ($under -ne [IntPtr]::Zero -and $under -ne $dstH) {
                CancelDrag ("another program came under the pointer at $wx,$wy : " + [U]::Describe($under))
            }
        }
        $i++
    }
    Write-Host "moved over the destination for $([int]$wiggleUntil.Elapsed.TotalSeconds) s ($i moves)"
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
    $sr = New-Object U+RECT; [U]::GetWindowRect($srcH, [ref]$sr) | Out-Null
    $dr = New-Object U+RECT; [U]::GetWindowRect($dstH, [ref]$dr) | Out-Null
    $cp = New-Object U+POINT; [U]::GetCursorPos([ref]$cp) | Out-Null
    $under = [U]::WindowFromPoint($cp); $root = [U]::GetAncestor($under, 2)
    Write-Host "windows: src $($sr.Left),$($sr.Top)-$($sr.Right),$($sr.Bottom); dst $($dr.Left),$($dr.Top)-$($dr.Right),$($dr.Bottom); cursor $($cp.X),$($cp.Y) is over $([U]::Describe($root)) (direct $(if ($under -eq $root) { 'yes' } else { [U]::Describe($under) }))"
    # the window must still answer while the drag is held (no freeze)
    $r = [IntPtr]::Zero
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $alive = [U]::SendMessageTimeout($srcH, 0, [IntPtr]::Zero, [IntPtr]::Zero, 1, 800, [ref]$r)
    Write-Host "source window answers while dragging: $([bool]$alive) after $($sw.ElapsedMilliseconds) ms (0 ms timeout = frozen)"
    # (the target is where the drop happens: its answer is the one the user sees as "Not responding")
    $r = [IntPtr]::Zero
    $sw.Restart()
    $aliveDst = [U]::SendMessageTimeout($dstH, 0, [IntPtr]::Zero, [IntPtr]::Zero, 1, 3000, [ref]$r)
    Write-Host "destination window answers while dragging: $([bool]$aliveDst) after $($sw.ElapsedMilliseconds) ms (3000 ms timeout = frozen)"
    $dropAt = [Diagnostics.Stopwatch]::StartNew()
    if ($Drop) {
        # (the last look before the files go to someone: the pointer is put back on the checked point, and only a
        # destination window with the destination's PID may receive the release)
        [U]::SetCursorPos($dx, $dy) | Out-Null
        Start-Sleep -Milliseconds 120
        if (-not (CheckTarget (RootAt $dx $dy) $dstH $dstP.Id 'drop point')) {
            [U]::SetWindowPos($dstH, [IntPtr](-1), $b.X + $w, $b.Y + 40, $w, $h, 0x0040) | Out-Null
            Start-Sleep -Milliseconds 350
            [U]::SetCursorPos($dx, $dy) | Out-Null
            Start-Sleep -Milliseconds 150
            if (-not (CheckTarget (RootAt $dx $dy) $dstH $dstP.Id 'drop point')) {
                CancelDrag 'refusing to release the button over another program'
            }
        }
        # (the moment of the release, for the caller's own timing: written before the button goes up)
        Set-Content -LiteralPath (Join-Path $env:TEMP "sf-ui-$Tag-drop.txt") -Value (Get-Date).ToUniversalTime().ToString('o') -Encoding utf8
        [U]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
    } else {
        Key 0x1B $false; Start-Sleep -Milliseconds 60; Key 0x1B $true
        [U]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
    }
    # how long the window takes to answer, every 100 ms after the release: the freeze the user sees
    $worst = 0; $timeouts = 0; $samples = 0
    while ($dropAt.Elapsed.TotalSeconds -lt $PollSec) {
        $r3 = [IntPtr]::Zero
        $sw3 = [Diagnostics.Stopwatch]::StartNew()
        $a3 = [U]::SendMessageTimeout($dstH, 0, [IntPtr]::Zero, [IntPtr]::Zero, 1, 500, [ref]$r3)
        $sw3.Stop(); $samples++
        if (-not $a3) { $timeouts++; $worst = 500 } elseif ($sw3.ElapsedMilliseconds -gt $worst) { $worst = $sw3.ElapsedMilliseconds }
        Start-Sleep -Milliseconds 100
    }
    Write-Host "after the release: $samples probes in $([int]$dropAt.Elapsed.TotalSeconds) s, $timeouts timed out at 500 ms, worst answer $worst ms"
    foreach ($q in @($srcP, $dstP)) { if ($q) { $q.Refresh(); Write-Host ("now pid {0}: {1:N1} MB, CPU {2:N1} s, responding {3}" -f $q.Id, ($q.WorkingSet64 / 1MB), $q.TotalProcessorTime.TotalSeconds, $q.Responding) } }
    Start-Sleep -Seconds 2
    Sample $srcP; Sample $dstP
    $afterPng = Join-Path $env:TEMP "sf-ui-$Tag-after.png"
    Shot $afterPng
    # the picture's own rectangle during the drag against the same place with the app gone: "a window exists" is not a picture
    # (the comparison needs the app gone; with -KeepOpen the windows are left for the caller's own measurement, so the
    # picture is checked only when this script is allowed to end the app)
    if ($pics -and $picRect -and -not $KeepOpen) {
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
    # (a cleanup that fails must not hide the test's own error: a window that has just closed cannot be killed)
    $old = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    Remove-Item Env:RUSTYFILES_MULTI_INSTANCE, Env:RUSTYFILES_NO_INDEX, Env:RUSTYFILES_CONFIG_DIR -ErrorAction SilentlyContinue
    if (-not $KeepOpen) {
        foreach ($id in $started) { Stop-Process -Id $id -ErrorAction SilentlyContinue }
        foreach ($q in @(Get-Process rustyfiles -ErrorAction SilentlyContinue)) {
            if ($started -contains $q.Id) { try { $q.Kill() } catch {} }
        }
    }
    $ErrorActionPreference = $old
}
