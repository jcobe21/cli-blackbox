#!/usr/bin/env python3
"""After a resize storm, is the first typed character lost? Compare plain `bash -i` with `bbx start`.
Prints, per mode and per resize count, how many of N tries typed `stty size` and got it back intact."""
import os, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ptydrv
from ptydrv import Env, Sess

N = 10
for mode in ("plain bash", "bbx"):
    for storm in (0, 1, 300):
        ok = 0; seen = set()
        for _ in range(N):
            e = Env()
            s = Sess(e, "rs") if mode == "bbx" else None
            if s is None:
                ptydrv.BBX = "/bin/bash"; s = Sess(e, bbx_args=["-i"]); 
            s.wait_prompt()
            for i in range(storm):
                s.resize(10 + i % 40, 40 + i % 100)
            if storm: s.resize(33, 77)
            time.sleep(0.2); s.drain()
            s.send("stty size\n"); time.sleep(0.5); s.drain(0.3)
            echoed = [l for l in s.buf.decode(errors="replace").splitlines() if "size" in l]
            line = echoed[-1].strip() if echoed else ""
            seen.add(line[-24:])
            ok += "stty size" in line
            s.hard_cleanup(); e.cleanup()
            ptydrv.BBX = os.path.join(ptydrv.ROOT, "target/release/bbx")
        print(f"{mode:11} storm={storm:3} intact {ok}/{N}  echoes seen: {sorted(seen)}", flush=True)
