#!/usr/bin/env python3
"""Ctrl-D to end a session: is a phantom command recorded? Also Ctrl-D right at start, and after Ctrl-C."""
import os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ptydrv import *

for label, pre in [("after false", ["false"]), ("after echo ok", ["echo ok"]), ("fresh", []), ("after ctrl-c", None)]:
    e = Env(); s = Sess(e, "ctrld"); s.wait_prompt()
    if pre is None:
        s.send("\x03"); s.wait_prompt()
    else:
        for l in pre: s.run(l)
    s.send("\x04"); rc = s.wait(10)
    ev = [(x["type"], x.get("cmd"), x.get("exit_code")) for x in e.events()]
    r, rep = e.report()
    summ = [l for l in rep.splitlines() if l.startswith("- ") and "command" in l][:1]
    print(f"{label:14} rc={rc} events={ev[1:]}")
    print("               list:", e.bbx("list").stdout.splitlines()[-1][-40:], "| report:", summ)
    e.cleanup()
