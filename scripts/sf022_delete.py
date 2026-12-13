"""Probe only the named opt-in test. No path or deletion target from the caller."""
import argparse
import csv
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

import psutil
import win32com.client
from sf022_sample import sample


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("count", type=int, choices=[10000, 100000, 300000, 700000])
    parser.add_argument("mode", choices=["flat", "tree", "bin", "sparse"])
    args = parser.parse_args()
    root = Path(tempfile.mkdtemp(prefix="sf022-delete-", dir=Path(os.environ["TEMP"]) / "opencode"))
    print(root, flush=True)
    if shutil.disk_usage(root).free < 16 * 1024**3 or psutil.virtual_memory().available < 4 * 1024**3:
        raise RuntimeError("Insufficient disk space or available RAM")
    (root / "cfg").mkdir()
    env = dict(os.environ, TEMP=str(root), TMP=str(root), RUSTYFILES_CONFIG_DIR=str(root / "cfg"),
               RUSTYFILES_MULTI_INSTANCE="1", SF022_COUNT=str(args.count), SF022_MODE=args.mode)
    (root / "case.txt").write_text(f"{args.mode} {args.count}\n", encoding="ascii")
    wmi = win32com.client.GetObject("winmgmts:root/cimv2")
    cmd = ["cargo", "test", "--offline", "--locked", "-p", "rf-win", "--lib", "--no-run", "--message-format=json"]
    artifacts = subprocess.check_output(cmd, env=env, text=True, encoding="utf-8")
    exe, = [e["executable"] for e in map(json.loads, artifacts.splitlines())
            if e.get("executable") and e["target"]["name"] == "rf_win" and e["profile"]["test"]]
    name = "fastrecycle::delete_probe::measure"
    started = time.monotonic()
    with (root / "test.log").open("w") as log, (root / "metrics.csv").open("x", newline="") as out, \
            subprocess.Popen([exe, "--ignored", "--exact", name, "--nocapture"], env=env,
                             cwd=root, stdout=log, stderr=subprocess.STDOUT) as child:
        proc = psutil.Process(child.pid)
        writer = None
        while child.poll() is None:
            try:
                row = sample(proc, wmi, started)
                cpu = proc.cpu_times()
            except psutil.NoSuchProcess:
                break
            row["cpu_s"] = cpu.system + cpu.user
            if writer is None:
                writer = csv.DictWriter(out, fieldnames=row)
                writer.writeheader()
            writer.writerow(row)
            out.flush()
            time.sleep(.15)
        status = child.wait()
    text = (root / "test.log").read_text(encoding="utf-8")
    print(text)
    if status or "1 passed; 0 failed" not in text:
        raise RuntimeError("Test did not complete successfully")


if __name__ == "__main__":
    main()
