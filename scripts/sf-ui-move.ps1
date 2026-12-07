# SF-007: what a mass *shortcut* move (Ctrl+X, Ctrl+V) costs, window by window.
#
#   powershell -File scripts\sf-ui-move.ps1 -Src <big folder> -Dst <empty folder> [-LimitSec 180]
#
# Two instances of the release app share one throw-away settings folder: the source window selects all and cuts
# (Ctrl+X), the destination window pastes (Ctrl+V) - the path the user took with 355,202 folders. Every half second
# the script records both processes' working set, peak working set and commit, the destination's item count and the
# system's memory load; at -StopAt (85%) it stops the test and ends the windows it started. A run ends when the
# destination stops changing for a while, or at -LimitSec.
param(
    [Parameter(Mandatory = $true)][string]$Src,
    [Parameter(Mandatory = $true)][string]$Dst,
    [string]$Tag = 'move',
    [int]$LimitSec = 180,
    [int]$StopAt = 85,
    [int]$QuietSec = 12,
    [switch]$KeepOpen
)
$ErrorActionPreference = 'Stop'
Add-Type @'
using System; using System.Runtime.InteropServices;
public class DpiAware { [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr c); }
'@
[DpiAware]::SetProcessDpiAwarenessContext([IntPtr](-4)) | Out-Null
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System; using System.Text; using System.Runtime.InteropServices; using System.Collections.Generic;
public class U {
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint f);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, int d, IntPtr e);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint f, IntPtr e);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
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
Add-Type @'
using System; using System.Runtime.InteropServices;
public class Mem {
  [StructLayout(LayoutKind.Sequential)] public struct PMC_EX {
    public uint cb; public uint PageFaultCount;
    public UInt64 PeakWorkingSetSize, WorkingSetSize, QuotaPeakPagedPoolUsage, QuotaPagedPoolUsage,
                  QuotaPeakNonPagedPoolUsage, QuotaNonPagedPoolUsage, PagefileUsage, PeakPagefileUsage,
                  PrivateUsage;
  }
  [DllImport("psapi.dll", SetLastError = true)] public static extern bool GetProcessMemoryInfo(IntPtr h, ref PMC_EX m, uint cb);
  public static PMC_EX Of(IntPtr h) { var m = new PMC_EX(); m.cb = (uint)Marshal.SizeOf(typeof(PMC_EX)); GetProcessMemoryInfo(h, ref m, m.cb); return m; }
}
'@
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
function Load { $os = Get-CimInstance Win32_OperatingSystem; [math]::Round(100 * (1 - $os.FreePhysicalMemory / $os.TotalVisibleMemorySize), 1) }
function Sample([System.Diagnostics.Process]$p) {
    if (-not $p -or $p.HasExited) { return $null }
    try { $m = [Mem]::Of($p.Handle) } catch { return $null }
    [pscustomobject]@{ ws = $m.WorkingSetSize / 1MB; commit = $m.PrivateUsage / 1MB }
}
$exe = Join-Path $env:LOCALAPPDATA 'Programs\Stinger Files\rustyfiles.exe'
if ($env:SF_EXE) { $exe = $env:SF_EXE }
$cfg = Join-Path $env:TEMP "sf-move-cfg-$Tag"
Remove-Item $cfg -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $cfg | Out-Null
$procs = @()
$series = New-Object System.Collections.Generic.List[string]
try {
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
    Combo 0x11 0x58            # Ctrl+X
    Start-Sleep -Seconds 2
    "cut sent; source ws $([math]::Round((Sample $p1).ws)) MB"
    $p2 = Start-Process $exe -ArgumentList "`"$Dst`"" -PassThru; $procs += $p2
    Start-Sleep -Seconds 8
    $h2 = [U]::Top([uint32]$p2.Id, 'Zed::Window') | Select-Object -First 1
    if (-not $h2) { throw 'no destination window' }
    [U]::ShowWindow($h2, 3) | Out-Null
    [U]::SetWindowPos($h2, [IntPtr]::Zero, $b.X + 15 + $w, $b.Y + 40, $w, $h, 0x0040) | Out-Null
    [U]::keybd_event(0x12, 0, 0, [IntPtr]::Zero); [U]::keybd_event(0x12, 0, 2, [IntPtr]::Zero)
    [U]::SetForegroundWindow($h2) | Out-Null
    Start-Sleep -Milliseconds 600
    Click ($b.X + 15 + $w + [int]($w / 2)) ($b.Y + 40 + 500)
    Start-Sleep -Milliseconds 500
    $t0 = Get-Date
    Combo 0x11 0x56            # Ctrl+V
    "paste sent at 0 s; destination has $((Get-ChildItem $Dst -ErrorAction SilentlyContinue | Measure-Object).Count) items"
    $peak = @{}
    $last = -1
    $lastChange = 0.0
    $stopReason = 'time'
    while (((Get-Date) - $t0).TotalSeconds -lt $LimitSec) {
        $now = ((Get-Date) - $t0).TotalSeconds
        $load = Load
        foreach ($pair in @(@('src', $p1), @('dst', $p2))) {
            $s = Sample $pair[1]
            if ($s) {
                $k = $pair[0]
                if (-not $peak.ContainsKey($k)) { $peak[$k] = @{ ws = 0.0; commit = 0.0 } }
                if ($s.ws -gt $peak[$k].ws) { $peak[$k].ws = $s.ws }
                if ($s.commit -gt $peak[$k].commit) { $peak[$k].commit = $s.commit }
                if ($now -lt 3 -or [math]::Floor($now * 2) % 4 -eq 0) {
                    $series.Add(("{0,6:N1}s load {1,4:N1}%  {2} ws {3,7:N1} MB commit {4,7:N1} MB" -f $now, $load, $k, $s.ws, $s.commit))
                }
            }
        }
        if ($load -ge $StopAt) { $stopReason = "memory guard: load $load%"; break }
        if ([math]::Floor($now) % 5 -eq 0 -and $now -ge 5) {
            $n = (Get-ChildItem $Dst -ErrorAction SilentlyContinue | Measure-Object).Count
            if ($n -ne $last) { $last = $n; $lastChange = $now; $series.Add(("{0,6:N1}s destination has {1} items" -f $now, $n)) }
            if ($last -gt 0 -and ($now - $lastChange) -ge $QuietSec) { $stopReason = "quiet for $QuietSec s"; break }
        }
        Start-Sleep -Milliseconds 500
    }
    $n = (Get-ChildItem $Dst -ErrorAction SilentlyContinue | Measure-Object).Count
    "stopped: $stopReason at $([math]::Round(((Get-Date) - $t0).TotalSeconds,1)) s; destination $n items"
    foreach ($k in $peak.Keys) { "peak ${k}: ws $([math]::Round($peak[$k].ws)) MB, commit $([math]::Round($peak[$k].commit)) MB" }
    $series | Select-Object -Last 40
}
finally {
    Remove-Item Env:RUSTYFILES_CONFIG_DIR, Env:RUSTYFILES_NO_INDEX, Env:RUSTYFILES_MULTI_INSTANCE -ErrorAction SilentlyContinue
    if (-not $KeepOpen) {
        foreach ($p in $procs) { try { $p.Kill() } catch {} }
        Get-Process rustyfiles -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowTitle -like 'sf-*' -or $_.MainWindowTitle -eq 'src' } | ForEach-Object { try { $_.Kill() } catch {} }
    }
}
