# One step of driving the running app: bring its window to the front, click, type, take a screenshot.
#
#   powershell -File scripts\sf-ui-act.ps1 [-ClickX 100 -ClickY 200] [-Text "расширения оболочки"] [-Shot out.png]
#
# Typed text goes in as Unicode characters (KEYEVENTF_UNICODE), so a Russian query does not need a Russian keyboard layout.

param(
    [int]$ClickX = -1,
    [int]$ClickY = -1,
    [switch]$Right,
    [string]$Text = '',
    [string]$Shot = '',
    [int]$Wheel = 0,
    [int]$WheelX = 1400,
    [int]$WheelY = 900,
    [int]$CtrlVk = 0,
    [int]$Vk = 0
)
$ErrorActionPreference = 'Stop'
Add-Type @'
using System; using System.Text; using System.Runtime.InteropServices; using System.Collections.Generic;
public class A {
 [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr c);
 [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
 [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
 [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
 [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
 [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
 [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
 [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, int d, IntPtr e);
 [DllImport("user32.dll")] public static extern void keybd_event(byte v, byte s, uint f, IntPtr e);
 [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
 public delegate bool EnumProc(IntPtr h, IntPtr l);

 [StructLayout(LayoutKind.Sequential)] public struct INPUT { public uint type; public U U; }
 [StructLayout(LayoutKind.Explicit)] public struct U { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
 [StructLayout(LayoutKind.Sequential)] public struct MOUSEINPUT { public int dx, dy; public uint data, flags, time; public IntPtr extra; }
 [StructLayout(LayoutKind.Sequential)] public struct KEYBDINPUT { public ushort vk, scan; public uint flags, time; public IntPtr extra; }
 [DllImport("user32.dll")] public static extern uint SendInput(uint n, INPUT[] i, int size);

 public static void Unicode(string s) {
   foreach (char c in s) {
     var down = new INPUT { type = 1 }; down.U.ki = new KEYBDINPUT { scan = (ushort)c, flags = 4 };
     var up = new INPUT { type = 1 }; up.U.ki = new KEYBDINPUT { scan = (ushort)c, flags = 4 | 2 };
     SendInput(1, new[] { down }, Marshal.SizeOf(typeof(INPUT)));
     SendInput(1, new[] { up }, Marshal.SizeOf(typeof(INPUT)));
   }
 }

 public static IntPtr Window() {
   var found = IntPtr.Zero;
   foreach (var q in System.Diagnostics.Process.GetProcessesByName("rustyfiles")) {
     EnumWindows((h, l) => {
       uint p; GetWindowThreadProcessId(h, out p);
       var sb = new StringBuilder(128); GetClassName(h, sb, 128);
       if (p == (uint)q.Id && IsWindowVisible(h) && sb.ToString() == "Zed::Window") { found = h; return false; }
       return true;
     }, IntPtr.Zero);
     if (found != IntPtr.Zero) break;
   }
   return found;
 }
}
'@
[A]::SetProcessDpiAwarenessContext([IntPtr](-4)) | Out-Null
Add-Type -AssemblyName System.Drawing, System.Windows.Forms
$h = [A]::Window()
if ($h -eq [IntPtr]::Zero) { throw 'no rustyfiles window' }
# (the Alt tap is what lets SetForegroundWindow through from a background process)
[A]::keybd_event(0x12, 0, 0, [IntPtr]::Zero); [A]::keybd_event(0x12, 0, 2, [IntPtr]::Zero)
[A]::SetForegroundWindow($h) | Out-Null
Start-Sleep -Milliseconds 400
if ($ClickX -ge 0) {
    [A]::SetCursorPos($ClickX, $ClickY) | Out-Null
    Start-Sleep -Milliseconds 150
    # (right button down 0x0008 / up 0x0010, left 0x0002 / 0x0004)
    $down = if ($Right) { 0x0008 } else { 0x0002 }
    $up = if ($Right) { 0x0010 } else { 0x0004 }
    [A]::mouse_event($down, 0, 0, 0, [IntPtr]::Zero); Start-Sleep -Milliseconds 70
    [A]::mouse_event($up, 0, 0, 0, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 600
}
if ($CtrlVk -ne 0) {
    [A]::keybd_event(0x11, 0, 0, [IntPtr]::Zero); Start-Sleep -Milliseconds 60
    [A]::keybd_event([byte]$CtrlVk, 0, 0, [IntPtr]::Zero); Start-Sleep -Milliseconds 80
    [A]::keybd_event([byte]$CtrlVk, 0, 2, [IntPtr]::Zero); Start-Sleep -Milliseconds 60
    [A]::keybd_event(0x11, 0, 2, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 800
}
if ($Vk -ne 0) {
    [A]::keybd_event([byte]$Vk, 0, 0, [IntPtr]::Zero); Start-Sleep -Milliseconds 80
    [A]::keybd_event([byte]$Vk, 0, 2, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 800
}
if ($Text -ne '') {
    [A]::Unicode($Text)
    Start-Sleep -Milliseconds 800
}
if ($Wheel -ne 0) {
    [A]::SetCursorPos($WheelX, $WheelY) | Out-Null
    Start-Sleep -Milliseconds 150
    $step = if ($Wheel -gt 0) { 1 } else { -1 }
    for ($i = 0; $i -lt [Math]::Abs($Wheel); $i++) {
        [A]::mouse_event(0x0800, 0, 0, (-120 * $step), [IntPtr]::Zero)
        Start-Sleep -Milliseconds 120
    }
    Start-Sleep -Milliseconds 700
}
if ($Shot -ne '') {
    $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($b.X, $b.Y, 0, 0, $bmp.Size)
    $g.Dispose()
    $bmp.Save($Shot, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    "screenshot: $Shot"
}
