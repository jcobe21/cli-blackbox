#!/usr/bin/env python3
"""Misc: exit codes, Ctrl-D, escaping, secrets typed at hidden prompt, same-title parallel, long session."""
import os, sys, time, re
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ptydrv import *
from t02_signals import summary

# exit codes
for how in ["exit 3", "exit", "false; exit", "\x04"]:
    e = Env(); s = Sess(e); s.wait_prompt()
    if how == "\x04":
        s.run("false"); s.send(how)
    else:
        s.send(how + "\n")
    print(repr(how), "bbx rc", s.wait(10), "|", summary(e)[-70:])
    e.cleanup()

# escaping / odd command text
e = Env(); s = Sess(e); s.wait_prompt()
for l in ["echo $'a;b\\x01c'", "echo 'back\\\\slash \\x41'", "echo one \\\n two", "echo one &&\\\n echo two", "history -c; echo hc",
          "echo $'\\e]0;title\\a'", "echo 'semi;colon'; echo \"q'uote\"", "!!", "echo x # comment", "{ echo grouped; }", "for i in 1 2; do echo $i; done", "if true; then echo T; fi"]:
    s.run(l)
s.close()
cm = [(ev["cmd"], ev["exit_code"]) for ev in e.events() if ev["type"] == "command"]
for c in cm: print("  ", c)
r, rep = e.report(); print("report rc", r.returncode)
e.cleanup()

# hidden prompt secret
e = Env(); s = Sess(e); s.wait_prompt()
s.send("read -s -p 'pw: ' PW; echo\n"); time.sleep(.3); s.send("hunter2-SECRET\n"); s.wait_prompt()
s.send("cat\n"); time.sleep(.3); s.send("typed-into-cat\n"); s.send("\x04"); s.wait_prompt()
s.close()
raw = open(e.sessions()[0] + "/output.raw", "rb").read()
print("hidden secret in output.raw:", b"hunter2" in raw, "| stdin of cat echoed in raw:", raw.count(b"typed-into-cat"))
e.cleanup()

# same title same second
e = Env(); a = [Sess(e, "same") for _ in range(4)]
for x in a: x.wait_prompt()
for x in a: x.close()
print("same-title dirs:", [os.path.basename(p) for p in e.sessions()])
e.cleanup()

# long session
e = Env(); s = Sess(e, "long"); s.wait_prompt()
rss = lambda: int(re.search(r"VmRSS:\s+(\d+)", open(f"/proc/{s.pid}/status").read()).group(1))
r0 = rss(); t = time.time()
for i in range(1500): s.run(f"echo cmd{i}")
print(f"1500 cmds in {time.time()-t:.1f}s; bbx RSS {r0} -> {rss()} kB")
s.close()
t = time.time(); r, rep = e.report(); print("report 1500 cmds:", round(time.time() - t, 2), "s", len(rep), "bytes rc", r.returncode)
t = time.time(); e.bbx("list"); print("list", round(time.time() - t, 3))
e.cleanup()

# startup time
e = Env(); t = time.time(); s = Sess(e); s.wait_prompt(); print(f"startup to prompt: {time.time()-t:.3f}s"); s.close(); e.cleanup()
