"""Windows diagnostic, not shipped. Uses already installed psutil and pywin32."""
import argparse
import csv
import ctypes
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

import psutil
import win32api
import win32com.client
import win32con
import win32gui
import win32process


class MemoryCountersEx2(ctypes.Structure):
    _fields_ = [
        ("cb", ctypes.c_uint32), ("PageFaultCount", ctypes.c_uint32),
        ("PeakWorkingSetSize", ctypes.c_size_t), ("WorkingSetSize", ctypes.c_size_t),
        ("QuotaPeakPagedPoolUsage", ctypes.c_size_t), ("QuotaPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t), ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
        ("PagefileUsage", ctypes.c_size_t), ("PeakPagefileUsage", ctypes.c_size_t),
        ("PrivateUsage", ctypes.c_size_t), ("PrivateWorkingSetSize", ctypes.c_size_t),
        ("SharedCommitUsage", ctypes.c_uint64),
    ]


def private_working_set(handle):
    # Older providers can accept a larger buffer but fill only its EX prefix.
    missing = ctypes.c_size_t(-1).value
    counters = MemoryCountersEx2(cb=ctypes.sizeof(MemoryCountersEx2), PrivateWorkingSetSize=missing)
    if not ctypes.windll.psapi.GetProcessMemoryInfo(
            ctypes.c_void_p(int(handle)), ctypes.byref(counters), counters.cb):
        return None
    if counters.PrivateWorkingSetSize == missing:
        return None
    return counters.PrivateWorkingSetSize


def windows(pid):
    found = []

    def visit(hwnd, _):
        if win32gui.IsWindowVisible(hwnd) and win32process.GetWindowThreadProcessId(hwnd)[1] == pid:
            found.append(hwnd)
        return True

    win32gui.EnumWindows(visit, None)
    return found


def sample(proc, wmi, started):
    mem = proc.memory_info()
    gui = ctypes.windll.user32.GetGuiResources
    handle = win32api.OpenProcess(win32con.PROCESS_QUERY_INFORMATION, False, proc.pid)
    try:
        private_ws = private_working_set(handle)
        gdi, user = (gui(ctypes.c_void_p(int(handle)), kind) for kind in (0, 1))
    finally:
        handle.Close()
    dedicated = shared = None
    try:
        gpu = [g for g in wmi.ExecQuery(
            "SELECT Name,DedicatedUsage,SharedUsage FROM Win32_PerfFormattedData_GPUPerformanceCounters_GPUProcessMemory"
        ) if g.Name.startswith(f"pid_{proc.pid}_")]
        if gpu:
            dedicated = sum(int(g.DedicatedUsage) for g in gpu)
            shared = sum(int(g.SharedUsage) for g in gpu)
    except win32com.client.pythoncom.com_error:
        pass  # Missing provider: leave blank, not zero.
    return dict(pid=proc.pid, ms=round((time.monotonic() - started) * 1000),
                windows=len(windows(proc.pid)), ws=mem.wset, peak_ws=mem.peak_wset,
                private=mem.private, commit=mem.pagefile, peak_commit=mem.peak_pagefile,
                threads=proc.num_threads(), handles=proc.num_handles(), gdi=gdi, user=user,
                dedicated=dedicated, shared=shared, private_ws=private_ws)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("count", type=int)
    parser.add_argument("--seconds", type=int, default=30)
    args = parser.parse_args()
    if not 0 <= args.count <= 100_000 or not 10 <= args.seconds <= 600:
        parser.error("Expected 0..100000 files and 10..600 seconds")
    # SF-022-G/SF-033: the fork's binary is stingerfiles.exe; the old rustyfiles.exe name is stale since SF-026.
    exe = Path(__file__).resolve().parents[1] / "target/debug/stingerfiles.exe"
    with exe.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    base = Path(os.environ["TEMP"]) / "opencode"
    base.mkdir(exist_ok=True)
    if shutil.disk_usage(base).free < 4 * 1024**3:
        raise RuntimeError("Low disk space")
    root = Path(tempfile.mkdtemp(prefix="sf022-", dir=base))
    print(root, flush=True)
    (root / "build.sha256").write_text(digest, encoding="ascii")
    folder, config = root / "files", root / "config"
    folder.mkdir()
    config.mkdir()
    with (root / "manifest.txt").open("x", encoding="ascii") as manifest:
        for i in range(args.count):
            name = f"sample-{i:06}.txt"
            (folder / name).touch(exist_ok=False)
            print(name, file=manifest)
    if {p.name for p in folder.iterdir()} != set((root / "manifest.txt").read_text().splitlines()):
        raise RuntimeError("Fixture differs from manifest")
    env = dict(os.environ, RUSTYFILES_CONFIG_DIR=str(config), RUSTYFILES_MULTI_INSTANCE="1",
               TEMP=str(root), TMP=str(root))
    env.pop("RUSTYFILES_STATE_API", None)
    wmi = win32com.client.GetObject("winmgmts:root/cimv2")
    started = time.monotonic()
    child = subprocess.Popen([exe, folder], cwd=root, env=env)
    try:
        proc = psutil.Process(child.pid)
        with (root / "samples.csv").open("x", newline="") as out:
            writer = None
            while time.monotonic() - started < args.seconds:
                time.sleep(1)
                if child.poll() is not None:
                    raise RuntimeError(f"Early exit {child.returncode}")
                row = sample(proc, wmi, started)
                if writer is None:
                    writer = csv.DictWriter(out, fieldnames=row.keys())
                    writer.writeheader()
                writer.writerow(row)
                out.flush()
                if row["private"] > 2 * 1024**3:
                    raise RuntimeError("Test safety threshold exceeded")
            print(row)
            if not row["windows"]:
                raise RuntimeError("No visible test window")
    finally:
        # Never enumerate by executable name or force-terminate a file manager.
        if child.poll() is None:
            for hwnd in windows(child.pid):
                if child.poll() is None and win32process.GetWindowThreadProcessId(hwnd)[1] == child.pid:
                    win32gui.PostMessage(hwnd, 0x0010, 0, 0)  # WM_CLOSE
            try:
                child.wait(timeout=10)
            except subprocess.TimeoutExpired as exc:
                raise RuntimeError(f"Test PID {child.pid} still open; close it manually. Profile: {config}") from exc
        print("Exit:", child.returncode)


if __name__ == "__main__":
    main()
