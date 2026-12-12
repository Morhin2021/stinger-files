"""Reproduce the SF-023 mechanical index; never overwrite a reviewed audit."""
from collections import Counter, defaultdict
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

BASE = "3f13bb8be7c3707d4b20d65c67608128aff89357"
FORK = "5bb7629426cd8e30da3db2291bce0e18209f4fff"
RELEASE = "7a0a0c8d7d9bc777e3002e01b3f951e0c5b4a3fe"
MAIN = "344c7b88852324b95d484491838903f83c272c9f"


def git(*args):
    return subprocess.check_output(["git", "-c", "core.quotePath=false", *args])


def group(path):
    for pattern, name in [
        (r"^macos/|rf-mac/", "macOS-specific"),
        (r"Cargo\.|\.lock$|vendor/|package\.json", "Dependency"),
        (r"archive|fastcopy|journal|undo|transfer|fileops|conflict|trash", "Data integrity"),
        (r"ipc|network|nearby|ftp|ferry|hyperdownload|updater|installer|permission", "Security"),
        (r"dock/|hyperglass|convert|desktop/", "Experimental"),
        (r"thumb|cache|index|bench|worker|smb|queue", "Performance"),
        (r"rf-win|rf-dialog|shellguard|msix|\.rc$", "Windows-specific"),
        (r"rf-app|locale|theme|\.svg|\.png", "UI/UX"),
    ]:
        if re.search(pattern, path, re.I):
            return name
    return "unclassified"


def digest(blob):
    return hashlib.sha256(blob).hexdigest()


def index(label, old, new, out):
    flags = ["--no-ext-diff", "--no-textconv", "--no-color", "-M", "-C", old, new]
    for name in ("stat", "numstat", "name-status"):
        (out / f"{label}.{name}").write_bytes(git("diff", "--" + name, *flags))
    changes = git("diff", "--name-status", *flags).decode().splitlines()
    sizes = git("diff", "--numstat", *flags).decode().splitlines()
    sources = defaultdict(list)
    for line in git("log", "--format=commit:%H", "--name-only", "--no-renames", old + ".." + new).decode().splitlines():
        if line.startswith("commit:"):
            commit = line[7:]
        elif line:
            sources[line].append(commit)
    variants = {}
    for mode, extra in [("line", []), ("word", ["--word-diff=porcelain"]),
                        ("char", ["--word-diff=porcelain", "--word-diff-regex=."])]:
        data = git("diff", *extra, *flags)
        (out / f"{label}.{mode}.diff").write_bytes(data)
        variants[mode] = re.split(rb"(?m)(?=^diff --git )", data)[1:]
    rows = []
    for status, size, patch, word, char in zip(changes, sizes, *variants.values(), strict=True):
        state, *paths = status.split("\t")
        path = paths[-1]
        header = f"diff --git a/{paths[0]} b/{path}\n".encode()
        if not all(p.startswith(header) for p in (patch, word, char)):
            raise ValueError(f"unmatched diff header: {status}")
        plus, minus, _ = size.split("\t", 2)
        history = set(sources[path] + sources[paths[0]])
        row = dict(span=label, path=path, status=state, category=group(path),
                   decision="baseline" if label == "fork" else "defer", review="pending",
                   commits=sorted(history), hunks=[])
        if len(paths) == 2:
            row["from"] = paths[0]
        if plus == "-":
            row["binary"] = [digest(git("cat-file", "blob", ref + ":" + key)) if present else None
                             for ref, key, present in [(old, paths[0], state != "A"), (new, path, state != "D")]]
        else:
            row.update(added=int(plus), removed=int(minus))
            for hunk in re.split(rb"(?m)(?=^@@ -)", patch)[1:]:
                row["hunks"].append([hunk.split(b" @@")[0].decode(), digest(hunk)])
            row["char_sha256"] = digest(char)
        rows.append(row)
    return rows


if __name__ == "__main__":
    dest = Path(sys.argv[1])
    dest.mkdir(exist_ok=False)
    if git("merge-base", FORK, MAIN).decode().strip() != BASE:
        raise ValueError("unexpected base")
    fork = index("fork", BASE, FORK, dest)
    release = index("release", BASE, RELEASE, dest)
    main = index("main", RELEASE, MAIN, dest)
    local = {r[k] for r in fork for k in ("path", "from") if k in r}
    with (dest / "UPSTREAM_AUDIT.jsonl").open("x", encoding="utf-8", newline="\n") as f:
        for rows in (fork, release, main):
            for r in rows:
                if rows is not fork:
                    r["overlap"] = bool({r["path"], r.get("from")} & local)
                    if r["path"] == "crates/rf-archive/src/lib.rs" and rows is release:
                        r.update(review="partial", decision="adapt TAR accounting only; defer remaining hunks",
                                 note="SF-024-A; da9fddb9 misses pooled then direct order; see UPSTREAM_AUDIT.md")
                f.write(json.dumps(r, ensure_ascii=False, separators=(",", ":")) + "\n")
            print(rows[0]["span"], len(rows), sum(len(r["hunks"]) for r in rows),
                  sum("binary" in r for r in rows), sum(r.get("overlap", False) for r in rows),
                  sum(not r["commits"] for r in rows), Counter(r["category"] for r in rows))
    print("upstream unique", len({r["path"] for r in release + main}),
          "overlap unique", len({r["path"] for r in release + main if r["overlap"]}))
