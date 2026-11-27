#!/usr/bin/env python3
"""bbx's exit status when its stderr is unwritable (/dev/full). Was exit 101 before any prompt (QA-04);
fixed 2026-11-27: bbx records and exits with the shell's status (4 here)."""
import os, sys, pty
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ptydrv import *

e = Env()
pid, fd = pty.fork()
if pid == 0:
    os.chdir(e.work)
    os.dup2(os.open("/dev/full", os.O_WRONLY), 2)
    os.execve(BBX, [BBX, "start", "full"], e.vars())
s = Sess.__new__(Sess); s.env = e; s.buf = b""; s.log = b""; s.status = None; s.pid = pid; s.fd = fd
s.wait_prompt(); s.run("echo hi"); s.send("exit 4\n")
print("bbx rc:", s.wait(10))
print("sessions created:", len(e.sessions()))
e.cleanup()
