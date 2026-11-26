#!/usr/bin/env python3
"""Everyday commands; prints events, list and report for eyeballing."""
import os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ptydrv import *

e = Env()
s = Sess(e, "basic ñandú 🚀 test")
s.wait_prompt()
w = e.work
for line in [
    "echo hi; false",
    "ls /nonexistent",
    "echo a | tr a b | cat",
    "true && false || echo recovered",
    "alias ll='ls -l'; ll >/dev/null",
    "f() { return 7; }; f",
    f"mkdir -p {w}/sub && cd {w}/sub && pwd",
    "pushd /tmp >/dev/null; popd >/dev/null",
    "(exit 5)",
    "cat <<EOF\nline1\nline2\nEOF",
    "echo 'héllo wörld 日本語 🙂'",
    "printf 'a\\tb\\r\\nc\\n'",
    "echo " + "x" * 5000,
    "printf 'no newline'",
    "git init -q . && git status --short",
]:
    s.run(line)
print("exit:", s.close())
for ev in e.events():
    print(str(ev)[:200])
print(e.bbx("list").stdout)
r, rep = e.report()
print(r.returncode, r.stdout, r.stderr)
print(rep)
print("DATA", e.tmp)
