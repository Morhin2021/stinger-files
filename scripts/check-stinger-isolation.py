# -*- coding: utf-8 -*-
"""Checks that the fork stays a fork: its own default settings folder and no automatic
replacement by an official update.

    python scripts/check-stinger-isolation.py

Reads the sources; changes nothing. Exit code 1 when a check fails.
"""
import pathlib
import re
import sys

sys.stdout.reconfigure(encoding="utf-8")

root = pathlib.Path(__file__).resolve().parent.parent
settings = (root / "crates/rf-app/src/settings.rs").read_text(encoding="utf-8")
installer = (root / "crates/rf-app/src/installer.rs").read_text(encoding="utf-8")
stinger = (root / "crates/rf-app/src/stinger.rs").read_text(encoding="utf-8")

# only the code, not the comments that mention downloading and installing
stinger_code = re.sub(r"//[^\n]*", "", stinger)
# SF-026: check the actual roaming-profile fallback, not a local cache or a comment.
app_dir = re.search(r"^pub fn app_dir\([^\n]*\{\n(.*?)^\}", settings, re.M | re.S)
roaming_fallback = app_dir is not None and re.search(
    r'^\s*dirs::config_dir\(\)\.map\(\|d\| d\.join\("stingerfiles"\)\)\s*\Z',
    app_dir.group(1), re.M,
) is not None
checks = [
    ("default settings folder is %APPDATA%\\stingerfiles", roaming_fallback),
    ("settings file is settings.toml", 'join("settings.toml")' in settings),
    ("a test copy can keep its own folder", "RUSTYFILES_CONFIG_DIR" in settings),
    ("SF-006 arrangement lives in the same settings file (menu.shell_exts)", "shell_exts" in settings),
    ("STINGER_FORK is on", "pub const STINGER_FORK: bool = true;" in installer),
    ("manager() finds no update source for the fork", "fn manager() -> Option<UpdateManager>" in installer and "if STINGER_FORK" in installer),
    ("auto-apply at startup is off for the fork", "set_auto_apply_on_startup(!STINGER_FORK" in installer),
    ("upstream base is recorded", "UPSTREAM_BASE" in stinger),
    ("upstream check only reads the releases API", "api.github.com" in stinger and "releases" in stinger),
    ("upstream check has no download or install call", not re.search(r"download|apply|install", stinger_code, re.I)),
]
failed = 0
for name, ok in checks:
    print(("OK   " if ok else "FAIL ") + name)
    failed += not ok
sys.exit(1 if failed else 0)
