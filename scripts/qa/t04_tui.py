#!/usr/bin/env python3
"""TUI programs, progress bars, prompt-hook overwrites. Prints events + report excerpt."""
import os, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ptydrv import *
from t02_signals import summary

e = Env()
s = Sess(e, "tui")
s.wait_prompt()
w = e.work
open(f"{w}/big.txt", "w").write("".join(f"line {i}\n" for i in range(500)))
open(f"{w}/src.bin", "wb").write(os.urandom(2_000_000))

# less: scroll, resize in it, quit
s.send("less big.txt\n"); time.sleep(0.5); s.send(" "); s.send("G"); s.resize(20, 60); time.sleep(0.3); s.send("q"); s.wait_prompt()
# vi
s.send("vi -u NONE x.txt\n"); time.sleep(0.5); s.send("ihello vi\x1b:wq\n"); s.wait_prompt()
s.run("cat x.txt")
s.run("top -b -n1 | head -5")
s.send("top -n1\n"); s.wait_prompt(20)
if os.system("command -v nano >/dev/null") == 0:
    s.send("nano n.txt\n"); time.sleep(0.7); s.send("\x18"); s.wait_prompt()
s.send("watch -n0.2 date\n"); time.sleep(1); s.send("\x03"); s.wait_prompt()
s.run("dd if=src.bin of=dst.bin bs=4k status=progress")
s.run("curl -# -o out.bin file://%s/src.bin" % w)
s.run("for i in 1 2 3; do printf '\\r%d%%' $((i*33)); done; echo")
s.run("clear")
print("exit", s.close())
for ev in e.events():
    if ev["type"] in ("command", "marker_error", "session_end"):
        print(ev["type"], ev.get("cmd", "")[:40], ev.get("exit_code"), ev.get("output", ""), ev.get("detail", ""))
r, rep = e.report()
print(r.returncode, r.stderr)
print(rep)
print("DATA", e.tmp)
