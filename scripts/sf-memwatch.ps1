# Watches the memory of the test's Stinger Files windows while a mass transfer runs, and stops the test before the PC
# runs out of RAM.
#
#   powershell -File scripts\sf-memwatch.ps1 [-Sec 120] [-StopAt 85] [-Kill]
#
# Every half second it records, for each `rustyfiles` process, the working set and the *peak* working set and commit
# (psapi's PROCESS_MEMORY_COUNTERS_EX), and the system's memory load. When the load reaches -StopAt it writes "STOPPED"
# and, with -Kill, ends the test's processes: the test data is synthetic and in %TEMP%, so stopping loses nothing.
param(
    [int]$Sec = 120,
    [int]$StopAt = 85,
    [switch]$Kill,
    [string]$Report = (Join-Path $env:TEMP 'sf-memwatch.txt')
)
$ErrorActionPreference = 'Stop'
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class Mem {
  [StructLayout(LayoutKind.Sequential)] public struct PMC_EX {
    public uint cb; public uint PageFaultCount;
    public UInt64 PeakWorkingSetSize, WorkingSetSize, QuotaPeakPagedPoolUsage, QuotaPagedPoolUsage,
                  QuotaPeakNonPagedPoolUsage, QuotaNonPagedPoolUsage, PagefileUsage, PeakPagefileUsage,
                  PrivateUsage;
  }
  [DllImport("psapi.dll", SetLastError = true)] public static extern bool GetProcessMemoryInfo(IntPtr h, ref PMC_EX m, uint cb);
  public static PMC_EX Of(IntPtr h) { var m = new PMC_EX(); m.cb = (uint)Marshal.SizeOf(typeof(PMC_EX)); GetProcessMemoryInfo(h, ref m, m.cb); return m; }
  [DllImport("kernel32.dll", SetLastError = true)] public static extern bool SetProcessWorkingSetSize(IntPtr h, IntPtr min, IntPtr max);
}
'@
function Load {
    $os = Get-CimInstance Win32_OperatingSystem
    [math]::Round(100 * (1 - $os.FreePhysicalMemory / $os.TotalVisibleMemorySize), 1)
}
$lines = New-Object System.Collections.Generic.List[string]
Set-Content -LiteralPath $Report -Value '' -Encoding utf8
function Note([string]$s) { $script:lines.Add($s); Add-Content -LiteralPath $Report -Value $s -Encoding utf8 }
$peak = @{}
$ended = $false
$t0 = Get-Date
while (((Get-Date) - $t0).TotalSeconds -lt $Sec) {
    $load = Load
    $now = [math]::Round(((Get-Date) - $t0).TotalSeconds, 1)
    $procs = @(Get-Process rustyfiles -ErrorAction SilentlyContinue)
    foreach ($p in $procs) {
        # A test window that is just closing has no handle to ask: skip it, keep watching the rest.
        # (every access to a closed process can throw, the title too: one dead window must not end the guard)
        try { $m = [Mem]::Of($p.Handle); $title = $p.MainWindowTitle } catch { continue }
        $ws = [math]::Round($m.WorkingSetSize / 1MB, 1)
        $pws = [math]::Round($m.PeakWorkingSetSize / 1MB, 1)
        $commit = [math]::Round($m.PrivateUsage / 1MB, 1)
        $pcommit = [math]::Round($m.PeakPagefileUsage / 1MB, 1)
        $key = "$($p.Id) $title"
        if (-not $peak.ContainsKey($key)) { $peak[$key] = @{ ws = 0; pws = 0; commit = 0; pcommit = 0 } }
        $k = $peak[$key]
        if ($ws -gt $k.ws) { $k.ws = $ws }
        if ($pws -gt $k.pws) { $k.pws = $pws }
        if ($commit -gt $k.commit) { $k.commit = $commit }
        if ($pcommit -gt $k.pcommit) { $k.pcommit = $pcommit }
        if ([math]::Floor($now * 2) % 4 -eq 0) { Note(("{0,6:N1}s load {1,5:N1}%  pid {2} ws {3,8:N1} MB (peak {4,8:N1}) commit {5,8:N1} MB (peak {6,8:N1})  '{7}'" -f $now, $load, $p.Id, $ws, $pws, $commit, $pcommit, $title)) }
    }
    if ($load -ge $StopAt) {
        Note(("STOPPED at {0:N1}s: memory load {1:N1}% reached {2}%" -f $now, $load, $StopAt))
        Note('top processes at the stop:')
        Get-Process | Sort-Object WorkingSet64 -Descending | Select-Object -First 8 | ForEach-Object {
            Note(("  pid {0} {1} {2:N0} MB  '{3}'" -f $_.Id, $_.ProcessName, ($_.WorkingSet64 / 1MB), $_.MainWindowTitle))
        }
        if ($Kill) {
            # Only the test's own windows: the installed app may be the user's, and it is not ours to end.
            foreach ($p in $procs) {
                $test = $p.MainWindowTitle -like 'sf-*' -or $p.MainWindowTitle -like 'src*'
                try { $test = $test -or ($p.Path -like '*stinger-files\target\release\rustyfiles.exe') } catch {}
                if ($test) {
                    Note(("  ending the test's pid {0} ({1:N0} MB) '{2}'" -f $p.Id, ($p.WorkingSet64 / 1MB), $p.MainWindowTitle))
                    try { Stop-Process -Id $p.Id -Force -ErrorAction Stop } catch { Note("  could not end pid $($p.Id): $_") }
                }
            }
        }
        $ended = $true
        break
    }
    Start-Sleep -Milliseconds 500
}
Note('--- peaks')
foreach ($key in $peak.Keys) {
    $k = $peak[$key]
    Note(("pid/title {0}: ws max {1:N1} MB, peak ws {2:N1} MB, commit max {3:N1} MB, peak commit {4:N1} MB" -f $key, $k.ws, $k.pws, $k.commit, $k.pcommit))
}
Note($(if ($ended) { 'ended: memory guard' } else { 'ended: time' }))
$lines | Set-Content -LiteralPath $Report -Encoding utf8
$lines | Select-Object -Last 20
