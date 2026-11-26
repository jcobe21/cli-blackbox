#!/usr/bin/env python3
"""Close the PTY master abruptly while a command runs; capture bbx's stderr to a file."""
import os, sys, time, pty
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ptydrv import *

e = Env()
pid, fd = pty.fork()
if pid == 0:
    os.chdir(e.work)
    os.dup2(os.open(e.tmp + "/err.txt", os.O_WRONLY | os.O_CREAT), 2)
    os.execve(BBX, [BBX, "start", "cm"], e.vars())
s = Sess.__new__(Sess); s.env = e; s.buf = b""; s.log = b""; s.status = None; s.pid = pid; s.fd = fd
s.wait_prompt(); s.send("sleep 61\n"); time.sleep(.5)
os.close(fd); time.sleep(2)
print("wait:", os.waitpid(pid, os.WNOHANG))
print("stderr:", open(e.tmp + "/err.txt").read())
print("leftover:", os.popen("pgrep -x -a sleep").read())
print("events tail:", open(e.sessions()[0] + "/events.jsonl").read()[-300:])
os.system("pkill -x -f 'sleep 61'")
