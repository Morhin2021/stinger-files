# SF-009: a real interrupted transfer in the installed app, then the resume offer.
#
#   powershell -File scripts\sf-ui-transfer.ps1 -Src <256k folder> -Dst <empty folder>
#
# 1. opens Src, selects all, Ctrl+C; opens Dst in a second instance, Ctrl+V
# 2. kills the copying process after -KillAfter seconds (a crash in the middle)
# 3. counts the journals the app left, copies the newest one twice (what the old bug did: three journals for one operation)
# 4. starts the app again on the same settings and photographs what it offers
# 5. prints journals, destination file counts and the screenshots' paths
param(
    [Parameter(Mandatory = $true)][string]$Src,
    [Parameter(Mandatory = $true)][string]$Dst,
    [string]$Tag = 'sf009',
    [int]$KillAfter = 20,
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
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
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
  public static string Title(IntPtr h) { var sb = new StringBuilder(512); GetWindowText(h, sb, 512); return sb.ToString(); }
}
'@
$exe = Join-Path $env:LOCALAPPDATA 'Programs\Stinger Files\rustyfiles.exe'
function Shot([string]$path) {
    $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($b.X, $b.Y, 0, 0, $bmp.Size)
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()
}
function Click([int]$x, [int]$y) {
    [U]::SetCursorPos($x, $y) | Out-Null; Start-Sleep -Milliseconds 120
    [U]::mouse_event(0x0002, 0, 0, 0, [IntPtr]::Zero); Start-Sleep -Milliseconds 60
    [U]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
}
function Key([byte]$vk) { [U]::keybd_event($vk, 0, 0, [IntPtr]::Zero); Start-Sleep -Milliseconds 60; [U]::keybd_event($vk, 0, 2, [IntPtr]::Zero) }
function Combo([byte]$mod, [byte]$vk) {
    [U]::keybd_event($mod, 0, 0, [IntPtr]::Zero); Start-Sleep -Milliseconds 60
    Key $vk; Start-Sleep -Milliseconds 60
    [U]::keybd_event($mod, 0, 2, [IntPtr]::Zero)
}
$cfg = Join-Path $env:TEMP "sf009-cfg-$Tag"
Remove-Item $cfg -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $cfg | Out-Null
$procs = @()
try {
    # 1. copy all in the source window
    $env:RUSTYFILES_CONFIG_DIR = $cfg
    $env:RUSTYFILES_NO_INDEX = '1'
    $env:RUSTYFILES_MULTI_INSTANCE = '1'
    $p1 = Start-Process $exe -ArgumentList "`"$Src`"" -PassThru; $procs += $p1
    Start-Sleep -Seconds 8
    $h1 = [U]::Top([uint32]$p1.Id, 'Zed::Window') | Select-Object -First 1
    if (-not $h1) { throw 'no source window' }
    $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $w = [int](($b.Width - 20) / 2); $h = [int]($b.Height - 60)
    [U]::ShowWindow($h1, 3) | Out-Null
    [U]::SetWindowPos($h1, [IntPtr]::Zero, $b.X + 5, $b.Y + 40, $w, $h, 0x0040) | Out-Null
    [U]::SetForegroundWindow($h1) | Out-Null
    Start-Sleep -Milliseconds 600
    Click ($b.X + 5 + [int]($w / 2)) ($b.Y + 40 + 140)
    Start-Sleep -Milliseconds 400
    Combo 0x11 0x41            # Ctrl+A
    Start-Sleep -Seconds 4
    Combo 0x11 0x43            # Ctrl+C
    Start-Sleep -Seconds 2
    # 2. paste into the destination window of a second instance
    $p2 = Start-Process $exe -ArgumentList "`"$Dst`"" -PassThru; $procs += $p2
    Start-Sleep -Seconds 8
    $h2 = [U]::Top([uint32]$p2.Id, 'Zed::Window') | Select-Object -First 1
    if (-not $h2) { throw 'no destination window' }
    [U]::ShowWindow($h2, 3) | Out-Null
    [U]::SetWindowPos($h2, [IntPtr]::Zero, $b.X + 15 + $w, $b.Y + 40, $w, $h, 0x0040) | Out-Null
    # (a click gives the window and its listing the keyboard; an Alt tap is what lets SetForegroundWindow through)
    [U]::keybd_event(0x12, 0, 0, [IntPtr]::Zero); [U]::keybd_event(0x12, 0, 2, [IntPtr]::Zero)
    [U]::SetForegroundWindow($h2) | Out-Null
    Start-Sleep -Milliseconds 600
    Click ($b.X + 15 + $w + [int]($w / 2)) ($b.Y + 40 + 500)
    Start-Sleep -Milliseconds 500
    Combo 0x11 0x56            # Ctrl+V
    Start-Sleep -Seconds 8
    $jobs = Join-Path $cfg 'jobs'
    "journals 8 s after the paste: $((Get-ChildItem $jobs -File -ErrorAction SilentlyContinue | Measure-Object).Count); destination items: $((Get-ChildItem $Dst -ErrorAction SilentlyContinue | Measure-Object).Count)"
    Start-Sleep -Seconds ([Math]::Max(1, $KillAfter - 8))
    $jobs = Join-Path $cfg 'jobs'
    "journals during the copy: $((Get-ChildItem $jobs -File -ErrorAction SilentlyContinue | Measure-Object).Count)"
    $p2.Refresh()
    "the copying process: ws $([math]::Round($p2.WorkingSet64/1MB)) MB, CPU $([math]::Round($p2.TotalProcessorTime.TotalSeconds)) s"
    try { $p2.Kill() } catch {}
    Start-Sleep -Seconds 2
    # 3. what was left, and the same operation journalled three times (the old bug)
    $js = @(Get-ChildItem $jobs -File -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending)
    "journals left by the crash: $($js.Count)"
    $js | ForEach-Object { "  $($_.Name) $([math]::Round($_.Length/1KB,1)) KB" }
    if ($js.Count -ge 1) {
        $newest = $js[0].FullName
        Copy-Item $newest (Join-Path $jobs 'dup-a.journal') -Force
        Copy-Item $newest (Join-Path $jobs 'dup-b.journal') -Force
        "after adding two copies: $((Get-ChildItem $jobs -File | Measure-Object).Count) journal files for one operation"
    }
    "destination after the crash: $((Get-ChildItem $Dst -ErrorAction SilentlyContinue | Measure-Object).Count) items"
    # 4. the app offers the interrupted job: one entry, or three?
    $p3 = Start-Process $exe -ArgumentList "`"$Dst`"" -PassThru; $procs += $p3
    Start-Sleep -Seconds 12
    $png = Join-Path $env:TEMP "sf-ui-$Tag-resume.png"
    Shot $png
    $wins = @()
    foreach ($q in Get-Process rustyfiles -ErrorAction SilentlyContinue) {
        foreach ($wh in [U]::Top([uint32]$q.Id, $null)) {
            $cls = New-Object System.Text.StringBuilder 256
            [U]::GetClassName($wh, $cls, 256) | Out-Null
            $wins += "pid $($q.Id) class=$cls title=$([U]::Title($wh))"
        }
    }
    "windows after the restart:"
    $wins | ForEach-Object { "  $_" }
    "screenshot: $png"
}
finally {
    Remove-Item Env:RUSTYFILES_CONFIG_DIR, Env:RUSTYFILES_NO_INDEX, Env:RUSTYFILES_MULTI_INSTANCE -ErrorAction SilentlyContinue
    if (-not $KeepOpen) {
        foreach ($p in $procs) { try { $p.Kill() } catch {} }
        Get-Process rustyfiles -ErrorAction SilentlyContinue | ForEach-Object { try { $_.Kill() } catch {} }
    }
}
