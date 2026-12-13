"""Windows release probe: build rf-archive --example sf025_probe --release first."""
import ctypes as c
import hashlib
import os
from pathlib import Path
import random
import subprocess
import tempfile
import zipfile


def counters(process):
    handle = c.c_void_p(int(process._handle))
    io = (c.c_uint64 * 6)()
    times = (c.c_uint64 * 4)()
    # PROCESS_MEMORY_COUNTERS_EX (two DWORDs followed by nine SIZE_Ts).
    mem = (c.c_size_t * 10)()
    assert c.sizeof(c.c_void_p) == 8
    kernel = c.windll.kernel32
    if not kernel.GetProcessIoCounters(handle, io):
        raise c.WinError()
    if not kernel.GetProcessTimes(handle, *(c.byref(times, i * 8) for i in range(4))):
        raise c.WinError()
    if not kernel.K32GetProcessMemoryInfo(handle, mem, c.sizeof(mem)):
        raise c.WinError()
    return (times[2] + times[3]) / 1e7, list(io), mem[1], mem[2], mem[7]


def run(kind, count, size, cap):
    with tempfile.TemporaryDirectory(prefix="sf025-") as directory:
        root = Path(directory)
        src = root / "input"
        src.mkdir()
        rng = random.Random(25)
        expected = {}
        for i in range(count):
            name = f"f{i:06}.bin"
            h = hashlib.sha256()
            with (src / name).open("xb") as f:
                for pos in range(0, size, 1 << 20):
                    n = min(size - pos, 1 << 20)
                    block = bytes(n) if kind == "zip64" else rng.randbytes(n)
                    f.write(block)
                    h.update(block)
            expected["input/" + name] = h.digest()
        exe = Path(__file__).resolve().parents[1] / "target/release/examples/sf025_probe.exe"
        with subprocess.Popen([exe, root, str(cap)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as p:
            assert p.stdout.readline().strip() == "ready"
            cpu, io, _, initial, _ = counters(p)
            p.stdin.write("\n")
            p.stdin.flush()
            result = p.stdout.readline().strip()
            end, final, peak, ws, commit = counters(p)
            p.stdin.write("\n")
            p.stdin.flush()
            assert p.wait() == 0
        delta = [a - b for a, b in zip(final, io)]
        for path in (root / "output").iterdir():
            assert path.suffix == ".zip" and path.stat().st_size <= cap
            with zipfile.ZipFile(path) as archive:
                files = [e for e in archive.infolist() if not e.is_dir()]
                assert len(files) <= 1000
                for e in files:
                    with archive.open(e) as reader:
                        assert hashlib.file_digest(reader, "sha256").digest() == expected.pop(e.filename)
        assert not expected
        print(kind, result, f"CPU_s={end-cpu:.6f}", "WS_start_peak_end=", initial, peak, ws,
              "peak_pagefile=", commit, "IO_read_write_other_ops_bytes=", delta, "SHA256 OK", flush=True)


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without -O: verification needs assertions")
    print("logical CPUs:", os.cpu_count())
    run("small", 10000, 4096, 8 << 20)
    run("large", 3, 96 << 20, 160 << 20)
    run("zip64", 1, (4 << 30) + 1, 64 << 20)
