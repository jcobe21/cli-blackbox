#!/usr/bin/env python3
"""50 MB of output through bbx: throughput, bbx VmRSS, output.raw size, report time/memory."""
import os, sys, time, re, subprocess
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ptydrv import *

e = Env(); s = Sess(e, "big"); s.wait_prompt()
s.buf = b""
t0 = time.time()
s.send("head -c 52428800 /dev/zero | tr '\\0' 'a' | fold -w 80; echo ENDMARK\n")
tail = b""; total = 0; peak = 0
while True:
    r, _, _ = select.select([s.fd], [], [], 5)
    if not r:
        print("stalled; tail", tail[-80:]); break
    d = os.read(s.fd, 1 << 20); total += len(d)
    tail = (tail + d)[-200:]
    if b"\nENDMARK\r\n" in tail and tail.endswith(PROMPT.encode()):
        break
    if total % 7 == 0:
        pass
    try:
        peak = max(peak, int(re.search(r"VmRSS:\s+(\d+)", open(f"/proc/{s.pid}/status").read()).group(1)))
    except Exception:
        pass
el = time.time() - t0
print(f"screen bytes={total} elapsed={el:.1f}s ({total/el/1e6:.1f} MB/s) bbx peak VmRSS={peak} kB")
s.buf = b""
s.close()
d = e.sessions()[0]
print("output.raw", os.path.getsize(d + "/output.raw"))
t = time.time()
p = subprocess.run(["/usr/bin/time", "-v", BBX, "report", "last"], env=e.vars(), capture_output=True, text=True)
print("report", round(time.time() - t, 2), "s", [l.strip() for l in p.stderr.splitlines() if "Maximum resident" in l])
print("report.md bytes", os.path.getsize(d + "/report.md"))
print(open(d + "/report.md").read()[900:2200])
e.cleanup()
