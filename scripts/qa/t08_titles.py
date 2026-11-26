#!/usr/bin/env python3
"""Odd titles, report from inside a running session, --track-files smoke, same-second sessions."""
import os, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ptydrv import *

for title in ["", "   ", "🚀🚀🚀", "日本語", "a" * 300, "-rf", "--track-files", ".", "..", "x\ny", "con\tfig", "CON", "a/b\\c", "~", "$(touch pwn)"]:
    e = Env()
    s = Sess(e, title)
    try:
        s.wait_prompt(5)
        rc = s.close()
        names = [os.path.basename(x) for x in e.sessions()]
        r, rep = e.report()
        first = rep.splitlines()[0][:60] if rep else None
        print(f"{title[:20]!r:24} rc={rc} dirs={[n[:50] for n in names]} report_rc={r.returncode} h1={first!r}")
    except Exception as ex:
        print(f"{title[:20]!r:24} EXC {str(ex)[:160]!r} log={s.log[:200]!r}")
        s.hard_cleanup()
    e.cleanup()

# report while recording
e = Env(); s = Sess(e, "live"); s.wait_prompt(); s.run("echo hi")
out = s.run(BBX + " report last").decode(errors="replace")
print("report inside session:", out[-250:].replace("\r\n", " | "))
out = s.run(BBX + " list").decode(errors="replace")
print("list inside session:", out[-250:].replace("\r\n", " | "))
s.close()

# track-files smoke
e = Env(); s = Sess(e, "tf", args=["--track-files"]); s.wait_prompt()
s.run("echo hello > a.txt"); s.run("echo more >> a.txt"); s.run("rm a.txt"); s.run("echo SECRET=1 > .env"); s.run("cp .env b.env"); s.run("printf '\\0\\1' > bin.dat")
s.run("echo x > 'sp ace.txt'"); s.run("mkdir d; touch d/f"); s.run("ln -s /etc/shadow sl; cat sl 2>/dev/null; echo y > sl")
s.close()
for ev in e.events():
    if ev["type"] == "command" and ev.get("files"):
        print(ev["cmd"][:30], [(f["change"], os.path.basename(f["path"]), f["skipped"], f["diff"]) for f in ev["files"]])
d = e.sessions()[0]
print("diffs:", sorted(os.listdir(d + "/diffs")) if os.path.isdir(d + "/diffs") else None)
os.system(f"grep -rl SECRET {d} | head")
r, rep = e.report()
i = rep.find("## Files changed"); print(rep[i:i + 900])
