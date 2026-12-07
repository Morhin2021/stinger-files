# Prints the native call stack of one thread of a running process, with symbols from the build's PDB.
#
#   powershell -File scripts\sf-stack.ps1 -ProcId 1234 -ThreadId 5678 [-Frames 40] [-Symbols <dir>]
#
# For diagnosing a frozen or spinning window: the UI thread's stack says where it is. The PDB beside the exe
# (`target\release\rustyfiles.pdb`) has the Rust symbols of a release build.
param(
    [Parameter(Mandatory = $true)][int]$ProcId,
    [Parameter(Mandatory = $true)][int]$ThreadId,
    [int]$Frames = 40,
    [string]$Symbols = ''
)
$ErrorActionPreference = 'Stop'
if (-not $Symbols) { $Symbols = Join-Path (Split-Path $PSScriptRoot -Parent) 'target\release' }
Add-Type @'
using System; using System.Text; using System.Runtime.InteropServices;
public class Stk {
  [DllImport("kernel32.dll", SetLastError=true)] public static extern IntPtr OpenThread(uint access, bool inherit, uint tid);
  [DllImport("kernel32.dll", SetLastError=true)] public static extern IntPtr OpenProcess(uint access, bool inherit, uint pid);
  [DllImport("kernel32.dll")] public static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll")] public static extern uint SuspendThread(IntPtr h);
  [DllImport("kernel32.dll")] public static extern uint ResumeThread(IntPtr h);
  [DllImport("kernel32.dll")] public static extern bool GetThreadContext(IntPtr h, IntPtr ctx);
  [DllImport("kernel32.dll")] public static extern bool ReadProcessMemory(IntPtr p, IntPtr at, IntPtr buf, IntPtr n, out IntPtr read);
  [DllImport("dbghelp.dll")] public static extern bool SymInitialize(IntPtr p, string path, bool invade);
  [DllImport("dbghelp.dll")] public static extern uint SymSetOptions(uint o);
  [DllImport("dbghelp.dll")] public static extern ulong SymGetModuleBase64(IntPtr p, ulong addr);
  [DllImport("dbghelp.dll")] public static extern IntPtr SymFunctionTableAccess64(IntPtr p, ulong addr);
  [DllImport("dbghelp.dll", CharSet=CharSet.Ansi)] public static extern bool SymFromAddr(IntPtr p, ulong addr, out ulong disp, IntPtr sym);
  [DllImport("dbghelp.dll", CharSet=CharSet.Ansi)] public static extern bool SymGetModuleInfo64(IntPtr p, ulong addr, IntPtr info);
  [DllImport("dbghelp.dll")] public static extern bool StackWalk64(uint machine, IntPtr proc, IntPtr thread, ref STACKFRAME64 frame, IntPtr ctx, ReadProc read, FuncAccess fa, FuncBase fb, IntPtr translate);
  public delegate bool ReadProc(IntPtr p, ulong at, IntPtr buf, uint n, out uint read);
  public delegate IntPtr FuncAccess(IntPtr p, ulong addr);
  public delegate ulong FuncBase(IntPtr p, ulong addr);
  [StructLayout(LayoutKind.Sequential)] public struct ADDR { public ulong Offset; public ushort Segment, Pad; public uint Mode, Pad2; }
  [StructLayout(LayoutKind.Sequential)] public struct STACKFRAME64 {
    public ADDR AddrPC, AddrReturn, AddrFrame, AddrStack, AddrBStore, FuncTableEntry;
    [MarshalAs(UnmanagedType.ByValArray, SizeConst=4)] public ulong[] Params;
    public int Far, Virtual;
    [MarshalAs(UnmanagedType.ByValArray, SizeConst=3)] public ulong[] Reserved;
  }
  public static string[] Walk(int pid, int tid, int frames, string symbols) {
    IntPtr proc = OpenProcess(0x0010 | 0x0008 | 0x0400, false, (uint)pid); // VM_READ | VM_WRITE? no: QUERY_INFORMATION(0x400)
    if (proc == IntPtr.Zero) proc = OpenProcess(0x0410, false, (uint)pid);
    IntPtr th = OpenThread(0x0008 | 0x0010 | 0x0002 | 0x0040, false, (uint)tid); // GET_CONTEXT|SUSPEND|QUERY|SET? 0x40
    if (th == IntPtr.Zero) th = OpenThread(0x0008 | 0x0010 | 0x0002, false, (uint)tid);
    if (proc == IntPtr.Zero || th == IntPtr.Zero) throw new Exception("OpenProcess=" + proc + " OpenThread=" + th);
    SymSetOptions(0x00000002 | 0x00000004 | 0x00000010 | 0x00000001); // UNDNAME|DEFERRED|LOAD_LINES|CASE_INSENSITIVE
    bool symOk = SymInitialize(proc, symbols, true);
    int size = 0x4D0;
    IntPtr ctx = Marshal.AllocHGlobal(size);
    for (int i = 0; i < size; i++) Marshal.WriteByte(ctx, i, 0);
    Marshal.WriteInt32(ctx, 0x30, 0x0010000B); // CONTEXT_FULL
    SuspendThread(th);
    var list = new System.Collections.Generic.List<string>();
    try {
      if (!GetThreadContext(th, ctx)) throw new Exception("GetThreadContext failed " + Marshal.GetLastWin32Error());
      ulong rip = (ulong)Marshal.ReadInt64(ctx, 0xF8);
      ulong rsp = (ulong)Marshal.ReadInt64(ctx, 0x98);
      ulong rbp = (ulong)Marshal.ReadInt64(ctx, 0xA0);
      list.Add("diag: symInit=" + symOk + " rip=0x" + rip.ToString("x") + " rsp=0x" + rsp.ToString("x") + " rbp=0x" + rbp.ToString("x") + " base=0x" + SymGetModuleBase64(proc, rip).ToString("x") + " fta=0x" + SymFunctionTableAccess64(proc, rip).ToString("x"));
      var frame = new STACKFRAME64();
      frame.Params = new ulong[4]; frame.Reserved = new ulong[3];
      frame.AddrPC.Offset = rip; frame.AddrPC.Mode = 3;
      frame.AddrStack.Offset = rsp; frame.AddrStack.Mode = 3;
      frame.AddrFrame.Offset = rbp; frame.AddrFrame.Mode = 3;
      ReadProc read = new ReadProc(delegate(IntPtr p, ulong at, IntPtr buf, uint n, out uint got) {
        IntPtr got64;
        bool ok = ReadProcessMemory(p, (IntPtr)(long)at, buf, (IntPtr)(long)n, out got64);
        got = (uint)got64;
        return ok;
      });
      FuncAccess fa = new FuncAccess(delegate(IntPtr p, ulong a) { return SymFunctionTableAccess64(p, a); });
      FuncBase fb = new FuncBase(delegate(IntPtr p, ulong a) { return SymGetModuleBase64(p, a); });
      IntPtr sym = Marshal.AllocHGlobal(4096);
      for (int i = 0; i < frames; i++) {
        if (!StackWalk64(0x8664, proc, th, ref frame, ctx, read, fa, fb, IntPtr.Zero)) {
          list.Add("diag: StackWalk64 stopped at frame " + i + " err=" + Marshal.GetLastWin32Error());
          break;
        }
        ulong a = frame.AddrPC.Offset;
        if (a == 0) break;
        for (int k = 0; k < 4096; k++) Marshal.WriteByte(sym, k, 0);
        Marshal.WriteInt32(sym, 0, 88); // SYMBOL_INFO.SizeOfStruct
        Marshal.WriteInt32(sym, 0x50, 1024); // MaxNameLen
        ulong disp;
        string s;
        if (SymFromAddr(proc, a, out disp, sym)) {
          s = Marshal.PtrToStringAnsi(new IntPtr(sym.ToInt64() + 0x54)) + "+0x" + disp.ToString("x");
        } else {
          s = "";
        }
        IntPtr mi = Marshal.AllocHGlobal(2048);
        for (int k = 0; k < 2048; k++) Marshal.WriteByte(mi, k, 0);
        Marshal.WriteInt32(mi, 0, 2048); // IMAGEHLP_MODULE64.SizeOfStruct
        string mod = "";
        if (SymGetModuleInfo64(proc, a, mi)) {
          var sb = new StringBuilder(); for (int k = 0; k < 32; k++) { byte b = Marshal.ReadByte(mi, 0x24 + k); if (b == 0) break; sb.Append((char)b); }
          mod = sb.ToString();
        }
        Marshal.FreeHGlobal(mi);
        list.Add("0x" + a.ToString("x") + "  " + mod + "  " + s);
      }
      Marshal.FreeHGlobal(sym);
    } finally {
      ResumeThread(th);
      Marshal.FreeHGlobal(ctx);
      CloseHandle(th); CloseHandle(proc);
    }
    return list.ToArray();
  }
}
'@
[Stk]::Walk($ProcId, $ThreadId, $Frames, $Symbols)
