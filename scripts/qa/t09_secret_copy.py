#!/usr/bin/env python3
"""--track-files privacy: a sensitive file's content copied/moved under a harmless name ends up in diffs/."""
import os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ptydrv import *

e = Env()
s = Sess(e, "leak", args=["--track-files"]); s.wait_prompt()
s.run("mkdir -p .ssh; echo 'FAKE-PRIVATE-KEY-MATERIAL-123' > .ssh/id_rsa")
s.run("cp .ssh/id_rsa backup_copy.txt")
s.run("cat .ssh/id_rsa > catted.txt")
s.run("sed 's/a/b/' .ssh/id_rsa > sedded.txt")
s.close()
d = e.sessions()[0]
for ev in e.events():
    if ev["type"] == "command" and ev.get("files"):
        print(ev["cmd"][:40], [(f["change"], os.path.basename(f["path"]), f["skipped"], f["diff"]) for f in ev["files"]])
os.system(f"grep -rl FAKE-PRIVATE {d}")
