#!/usr/bin/env python3
"""Run bbx with the REAL ~/.bashrc (read-only use) but a throwaway BBX_DATA_DIR.
Also re-sources ~/.bashrc and /etc/bashrc inside the session (very common user habit)."""
import os, re, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ptydrv
from ptydrv import *
from t02_signals import summary

PRE = re.compile(rb"\x1b\[0m\$ ")
e = Env(real_home=os.path.expanduser("~"))
s = Sess(e, "real rc", cwd=e.work)
s.expect(PRE, 15)
def run(l):
    s.send(l + "\n"); return s.expect(PRE, 15)
run("echo one"); run("false"); run("echo two")
out = run(". ~/.bashrc")
run("echo after-resource"); run("echo after2")
run("PROMPT_COMMAND=\"$PROMPT_COMMAND\"; echo three")
s.send("exit\n"); print("rc", s.wait(10))
print(summary(e))
leak = b"6973" in s.log or b"__bbx" in s.log
print("marker/hook text visible on screen:", leak)
